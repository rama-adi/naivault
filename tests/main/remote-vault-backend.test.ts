import { createServer, type Server } from 'node:net'
import { encode } from 'cbor-x'
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { RemoteVaultBackend } from '../../src/main/naivault/backend/remote-vault-backend'
import { naivaultErrorMessages } from '../../src/shared/errors'

/**
 * A TCP port that is currently closed. Grabbing a port from the OS and
 * releasing it is the only reliable way to get an address where connect()
 * fails fast with ECONNREFUSED instead of hanging.
 */
async function grabAndReleasePort(): Promise<number> {
  const server: Server = createServer()
  await new Promise<void>((resolve) => {
    server.listen(0, '127.0.0.1', resolve)
  })
  // SAFETY: a listening TCP server always reports an AddressInfo with a port.
  const { port } = server.address() as { port: number }
  await new Promise<void>((resolve) => {
    server.close(() => resolve())
  })
  return port
}

describe('RemoteVaultBackend transport failures', () => {
  let closedPort: number

  beforeAll(async () => {
    closedPort = await grabAndReleasePort()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it('reports unreachable_host with guidance when the address never answers', async () => {
    const backend = new RemoteVaultBackend(`http://127.0.0.1:${closedPort}`)

    await expect(backend.connect()).rejects.toMatchObject({
      code: 'unreachable_host',
      message: naivaultErrorMessages.unreachable_host
    })
  })

  it('keeps the errno as diagnostic cause', async () => {
    const backend = new RemoteVaultBackend(`http://127.0.0.1:${closedPort}`)

    const error = await backend
      .connect()
      .catch((caught: { code: string; cause?: string }) => caught)
    expect(error.code).toBe('unreachable_host')
    // The endpoint is always included so logs identify which address failed.
    expect(error.cause).toContain(`127.0.0.1:${closedPort}`)
  })

  it('still reports wrong_password when the server itself rejects auth', async () => {
    // A real listener answering 401 must NOT be classified as unreachable.
    const http = await import('node:http')
    const server = http.createServer((_request, response) => {
      response.statusCode = 401
      response.end('denied')
    })
    await new Promise<void>((resolve) => {
      server.listen(0, '127.0.0.1', resolve)
    })
    // SAFETY: a listening TCP server always reports an AddressInfo with a port.
    const { port } = server.address() as { port: number }

    try {
      const backend = new RemoteVaultBackend(`http://127.0.0.1:${port}`)
      await expect(backend.connect()).rejects.toMatchObject({ code: 'wrong_password' })
    } finally {
      await new Promise<void>((resolve) => {
        server.close(() => resolve())
      })
    }
  })

  it('retries a safe read after a transient network failure', async () => {
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockRejectedValueOnce(Object.assign(new Error('socket reset'), { code: 'ECONNRESET' }))
      .mockResolvedValueOnce(
        Response.json({ protocolVersion: 1, authRequired: false, mode: 'read' })
      )
      .mockResolvedValueOnce(Response.json({ token: 'test-token' }))
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test', { retryDelayMs: 0 })
    await expect(backend.connect()).resolves.toMatchObject({ source: 'remote' })
    expect(fetchMock).toHaveBeenCalledTimes(3)
  })

  it('retries retryable HTTP responses and honors Retry-After', async () => {
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(new Response('busy', { status: 503, headers: { 'retry-after': '0' } }))
      .mockResolvedValueOnce(
        Response.json({ protocolVersion: 1, authRequired: false, mode: 'read' })
      )
      .mockResolvedValueOnce(Response.json({ token: 'test-token' }))
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test')
    await expect(backend.connect()).resolves.toMatchObject({ remoteHost: 'http://vault.test' })
    expect(fetchMock).toHaveBeenCalledTimes(3)
  })

  it('does not retry a write whose response is lost', async () => {
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(
        Response.json({ protocolVersion: 1, authRequired: false, mode: 'write' })
      )
      .mockResolvedValueOnce(Response.json({ token: 'test-token' }))
      .mockRejectedValueOnce(new Error('connection closed after upload'))
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test', { retryDelayMs: 0 })
    await backend.connect()
    await expect(backend.addCategory({ title: 'landscapes' })).rejects.toMatchObject({
      code: 'unreachable_host'
    })
    expect(fetchMock).toHaveBeenCalledTimes(3)
  })

  it('aborts an unresponsive request at its deadline', async () => {
    const fetchMock = vi.fn<typeof fetch>((_input, init) => {
      return new Promise((_resolve, reject) => {
        init?.signal?.addEventListener('abort', () => reject(init.signal?.reason), { once: true })
      })
    })
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test', {
      requestTimeoutMs: 10,
      readAttempts: 1
    })
    const error = await backend
      .connect()
      .catch((caught: { code: string; cause?: string }) => caught)
    expect(error).toMatchObject({ code: 'unreachable_host' })
    expect(error.cause).toContain('vault.test')
    expect(error.cause).toContain('timed out after 10ms')
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('keeps the deadline active while the response body is stalled', async () => {
    const fetchMock = vi.fn<typeof fetch>((_input, init) => {
      const body = new ReadableStream({
        start(controller) {
          init?.signal?.addEventListener('abort', () => controller.error(init.signal?.reason), {
            once: true
          })
        }
      })
      return Promise.resolve(new Response(body, { status: 200 }))
    })
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test', {
      requestTimeoutMs: 10,
      readAttempts: 1
    })
    await expect(backend.connect()).rejects.toMatchObject({ code: 'unreachable_host' })
  })

  it('closing during connect prevents a late response from reviving the session', async () => {
    let finishInfo: ((response: Response) => void) | undefined
    const fetchMock = vi.fn<typeof fetch>(
      () =>
        new Promise<Response>((resolve) => {
          finishInfo = resolve
        })
    )
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test')
    const connecting = backend.connect()
    await backend.closeVault()
    finishInfo?.(Response.json({ protocolVersion: 1, authRequired: false, mode: 'read' }))

    await expect(connecting).rejects.toMatchObject({ code: 'closed_session' })
    await expect(backend.loadCategories()).rejects.toMatchObject({ code: 'closed_session' })
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('closing during retry backoff prevents another connection attempt', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockRejectedValue(new Error('temporary disconnect'))
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test', { retryDelayMs: 50 })
    const connecting = backend.connect()
    await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(1))
    await backend.closeVault()

    await expect(connecting).rejects.toMatchObject({ code: 'closed_session' })
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })
})

describe('RemoteVaultBackend filtered summaries', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('pages eligible filters on a capable server', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((input) => {
      const url = String(input)
      if (url.endsWith('/v1/info'))
        return Promise.resolve(
          Response.json({
            protocolVersion: 1,
            authRequired: false,
            mode: 'read',
            filteredSummaries: true
          })
        )
      if (url.endsWith('/v1/auth')) return Promise.resolve(Response.json({ token: 'token' }))
      return Promise.resolve(
        new Response(
          encode({
            items: [
              {
                id: 'page-item',
                created_at: 10,
                search_text: '',
                categories: []
              }
            ],
            total: 20,
            next_offset: 6
          })
        )
      )
    })
    vi.stubGlobal('fetch', fetchMock)
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    const page = await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      offset: 1,
      includeThumbnailBytes: false,
      filters: { sort: 'oldest', categoryMode: 'categorized', createdWithin: '7d' }
    })

    expect(page).toMatchObject({ total: 20, nextOffset: 6 })
    const filteredUrl = String(fetchMock.mock.calls[2]?.[0])
    expect(filteredUrl).toContain('/v1/filtered-summaries?')
    expect(filteredUrl).toContain('limit=5')
    expect(filteredUrl).toContain('offset=1')
  })

  it('falls back to client filtering for older peers', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((input) => {
      const url = String(input)
      if (url.endsWith('/v1/info'))
        return Promise.resolve(Response.json({ protocolVersion: 1, authRequired: false }))
      if (url.endsWith('/v1/auth')) return Promise.resolve(Response.json({ token: 'token' }))
      return Promise.resolve(new Response(encode({ items: [], total: 0 })))
    })
    vi.stubGlobal('fetch', fetchMock)
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      includeThumbnailBytes: false,
      filters: { categoryMode: 'categorized' }
    })

    expect(String(fetchMock.mock.calls[2]?.[0])).toContain('/v1/summaries?')
  })

  it('falls back when a running server tightens its access policy', async () => {
    const fetchMock = vi.fn<typeof fetch>().mockImplementation((input) => {
      const url = String(input)
      if (url.endsWith('/v1/info'))
        return Promise.resolve(
          Response.json({
            protocolVersion: 1,
            authRequired: false,
            filteredSummaries: true
          })
        )
      if (url.endsWith('/v1/auth')) return Promise.resolve(Response.json({ token: 'token' }))
      if (url.includes('/v1/filtered-summaries?'))
        return Promise.resolve(new Response(encode({ unsupported: true })))
      return Promise.resolve(new Response(encode({ items: [], total: 0 })))
    })
    vi.stubGlobal('fetch', fetchMock)
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      includeThumbnailBytes: false,
      filters: { categoryMode: 'categorized' }
    })

    expect(String(fetchMock.mock.calls[2]?.[0])).toContain('/v1/filtered-summaries?')
    expect(String(fetchMock.mock.calls[3]?.[0])).toContain('/v1/summaries?')
  })
})
