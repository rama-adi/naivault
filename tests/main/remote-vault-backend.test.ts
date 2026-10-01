import { createServer, type Server } from 'node:net'
import { zstdCompressSync } from 'node:zlib'
import { decode, encode } from 'cbor-x'
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { RemoteVaultBackend } from '../../src/main/naivault/backend/remote-vault-backend'
import {
  attachNovelAiMetadataToPng,
  extractNovelAiMetadataJson,
  parsePng
} from '../../src/main/naivault/import-support'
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

/** What the fake servers answer with: the plain CBOR data model. */
type WireValue =
  | string
  | number
  | boolean
  | null
  | Uint8Array
  | WireValue[]
  | { [key: string]: WireValue }

function cborResponse(value: WireValue, init: ResponseInit = {}): Response {
  return new Response(new Uint8Array(encode(value)), {
    ...init,
    headers: { 'content-type': 'application/cbor', ...init.headers }
  })
}

/** A valid 1x1 RGBA PNG without any text chunks. */
const onePixelPng = new Uint8Array(
  Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
    'base64'
  )
)

const readInfo = { protocolVersion: 2, authRequired: false, mode: 'read', computerName: 'host' }
const writeInfo = { ...readInfo, mode: 'write' }

/** A fake server answering by path; `/v1/info` and `/v1/auth` are pre-wired. */
function stubServer(
  route: (url: URL, init: RequestInit | undefined) => Response | Promise<Response>,
  info: typeof readInfo = writeInfo
): ReturnType<typeof vi.fn<typeof fetch>> {
  const fetchMock = vi.fn<typeof fetch>(async (input, init) => {
    const url = new URL(String(input))
    if (url.pathname === '/v1/info') return cborResponse(info)
    if (url.pathname === '/v1/auth') return cborResponse({ token: 'token' })
    return route(url, init)
  })
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}

function requestUrls(fetchMock: ReturnType<typeof vi.fn<typeof fetch>>): string[] {
  return fetchMock.mock.calls.map(([input]) => String(input))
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
      .mockResolvedValueOnce(cborResponse(readInfo))
      .mockResolvedValueOnce(cborResponse({ token: 'test-token' }))
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test', { retryDelayMs: 0 })
    await expect(backend.connect()).resolves.toMatchObject({ source: 'remote' })
    expect(fetchMock).toHaveBeenCalledTimes(3)
  })

  it('retries retryable HTTP responses and honors Retry-After', async () => {
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(new Response('busy', { status: 503, headers: { 'retry-after': '0' } }))
      .mockResolvedValueOnce(cborResponse(readInfo))
      .mockResolvedValueOnce(cborResponse({ token: 'test-token' }))
    vi.stubGlobal('fetch', fetchMock)

    const backend = new RemoteVaultBackend('http://vault.test')
    await expect(backend.connect()).resolves.toMatchObject({ remoteHost: 'http://vault.test' })
    expect(fetchMock).toHaveBeenCalledTimes(3)
  })

  it('does not retry a write whose response is lost', async () => {
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(cborResponse(writeInfo))
      .mockResolvedValueOnce(cborResponse({ token: 'test-token' }))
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
    finishInfo?.(cborResponse(readInfo))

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

describe('RemoteVaultBackend wire format', () => {
  afterEach(() => vi.unstubAllGlobals())

  it.each(['http://127.0.0.1:47474', 'http://localhost:47474', 'http://[::1]:47474'])(
    'never asks the loopback endpoint %s for zstd',
    async (endpoint) => {
      const fetchMock = stubServer(() => cborResponse([]))
      const backend = new RemoteVaultBackend(endpoint)
      await backend.connect()
      await backend.loadCategories()

      for (const [, init] of fetchMock.mock.calls) {
        expect(new Headers(init?.headers).has('x-accept-zstd')).toBe(false)
      }
    }
  )

  it('asks a network endpoint for zstd on every request', async () => {
    const fetchMock = stubServer(() => cborResponse([]))
    const backend = new RemoteVaultBackend('http://192.168.1.10:47474')
    await backend.connect()
    await backend.loadCategories()

    expect(fetchMock).toHaveBeenCalledTimes(3)
    for (const [, init] of fetchMock.mock.calls) {
      expect(new Headers(init?.headers).get('x-accept-zstd')).toBe('1')
    }
  })

  it('inflates x-zstd responses before decoding them', async () => {
    stubServer(
      () =>
        new Response(
          zstdCompressSync(encode([{ id: 'c1', title: 'landscapes', image_count: 3 }])),
          {
            headers: { 'content-type': 'application/cbor', 'x-zstd': '1' }
          }
        )
    )
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await expect(backend.loadCategories()).resolves.toEqual([
      { id: 'c1', title: 'landscapes', imageCount: 3 }
    ])
  })

  it('sends CBOR bodies with an explicit length and leaves out unset fields', async () => {
    const fetchMock = stubServer(() => cborResponse({ token: 'token' }))
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    const [, authInit] = fetchMock.mock.calls[1] ?? []
    const headers = new Headers(authInit?.headers)
    expect(headers.get('content-type')).toBe('application/cbor')
    // SAFETY: the client always sends request bodies as byte arrays.
    const body = authInit?.body as Uint8Array
    expect(headers.get('content-length')).toBe(String(body.byteLength))
    expect(decode(body)).toEqual({})
  })

  it('inserts images as raw CBOR byte strings', async () => {
    let sent: WireValue | undefined
    const fetchMock = stubServer((_url, init) => {
      // SAFETY: the client always sends request bodies as byte arrays.
      sent = decode(init?.body as Uint8Array)
      return cborResponse({ imageId: 'new-image' })
    })
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await expect(
      backend.insertImage({
        sessionId: 'session',
        metadataCommentJson: '{}',
        imageType: 'image/png',
        image: new Uint8Array([1, 2, 3]),
        thumbnail: new Uint8Array([4, 5])
      })
    ).resolves.toEqual({ imageId: 'new-image' })

    expect(requestUrls(fetchMock)[2]).toBe('http://vault.test/v1/images')
    expect(sent).toEqual({
      metadataCommentJson: '{}',
      imageType: 'image/png',
      image: Buffer.from([1, 2, 3]),
      thumbnail: Buffer.from([4, 5])
    })
  })

  it('strips the NovelAI comment from PNG uploads; the vault keeps it as metadata', async () => {
    let sent: { metadataCommentJson: string; image: Uint8Array; thumbnail: Uint8Array } | undefined
    stubServer((_url, init) => {
      // SAFETY: the client always sends request bodies as CBOR insert payloads.
      sent = decode(init?.body as Uint8Array)
      return cborResponse({ imageId: 'png' })
    })
    const metadataJson = JSON.stringify({ prompt: 'on the wire once' })
    const png = attachNovelAiMetadataToPng(onePixelPng, metadataJson)
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await backend.insertImage({
      sessionId: 'session',
      metadataCommentJson: metadataJson,
      imageType: 'image/png',
      image: png,
      thumbnail: png
    })

    expect(sent?.metadataCommentJson).toBe(metadataJson)
    for (const bytes of [sent?.image, sent?.thumbnail]) {
      expect(bytes?.byteLength).toBeLessThan(png.byteLength)
      expect(extractNovelAiMetadataJson(parsePng(bytes ?? new Uint8Array()).text)).toBeNull()
    }
  })

  it('adopts a held token without the info and auth handshake', async () => {
    const fetchMock = stubServer(() => cborResponse([]))
    const backend = new RemoteVaultBackend('http://127.0.0.1:47474')
    backend.connectWithToken('owner-token')

    await backend.loadCategories()

    expect(requestUrls(fetchMock)).toEqual(['http://127.0.0.1:47474/v1/categories'])
    const [, init] = fetchMock.mock.calls[0] ?? []
    expect(new Headers(init?.headers).get('authorization')).toBe('Bearer owner-token')
  })

  it('assigns a category by id in a CBOR body', async () => {
    let sent: WireValue | undefined
    const fetchMock = stubServer((_url, init) => {
      // SAFETY: the client always sends request bodies as byte arrays.
      sent = decode(init?.body as Uint8Array)
      return cborResponse({ assigned: true })
    })
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await backend.assignCategory({ sessionId: 'session', imageId: 'a b', categoryId: 'c1' })

    expect(requestUrls(fetchMock)[2]).toBe('http://vault.test/v1/images/a%20b/categories')
    expect(sent).toEqual({ categoryId: 'c1' })
  })

  it('derives changed from the cursor the change feed reports', async () => {
    let cursor = 3
    const fetchMock = stubServer(() => cborResponse({ cursor }))
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await expect(backend.waitForChanges()).resolves.toEqual({ changed: false, cursor: 3 })
    await expect(backend.waitForChanges(3, 10)).resolves.toEqual({ changed: false, cursor: 3 })
    cursor = 5
    await expect(backend.waitForChanges(3, 10)).resolves.toEqual({ changed: true, cursor: 5 })
    expect(requestUrls(fetchMock)[3]).toContain('/v1/changes?timeoutMs=10&since=3')
  })

  it('rejects a server speaking another protocol version', async () => {
    stubServer(() => cborResponse([]), { ...readInfo, protocolVersion: 1 })
    const backend = new RemoteVaultBackend('http://vault.test')

    await expect(backend.connect()).rejects.toMatchObject({ code: 'invalid_vault' })
  })

  it('fetches a full image and its metadata in parallel', async () => {
    let finishFull: ((response: Response) => void) | undefined
    const fetchMock = stubServer((url) => {
      if (url.pathname.endsWith('/full')) {
        return new Promise<Response>((resolve) => {
          finishFull = resolve
        })
      }
      return cborResponse('{"prompt":"a cat"}')
    })
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    const loading = backend.loadFullImage({
      sessionId: 'session',
      imageId: 'image-1',
      includeMetadata: true
    })
    await vi.waitFor(() =>
      expect(requestUrls(fetchMock).some((url) => url.endsWith('/metadata'))).toBe(true)
    )
    expect(finishFull).toBeDefined()
    finishFull?.(new Response(new Uint8Array([9]), { headers: { 'content-type': 'image/webp' } }))

    await expect(loading).resolves.toMatchObject({
      mimeType: 'image/webp',
      data: new Uint8Array([9])
    })
  })
})

describe('RemoteVaultBackend filtered summaries', () => {
  afterEach(() => vi.unstubAllGlobals())

  const summaryPage = {
    items: [{ id: 'page-item', created_at: 10, search_text: '', categories: [] }],
    total: 20,
    next_offset: 6
  }

  it('pages date-sorted filters on the server', async () => {
    const fetchMock = stubServer(() => cborResponse(summaryPage))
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
    const filteredUrl = requestUrls(fetchMock)[2]
    expect(filteredUrl).toContain('/v1/filtered-summaries?')
    expect(filteredUrl).toContain('limit=5')
    expect(filteredUrl).toContain('offset=1')
    expect(filteredUrl).not.toContain('caption')
  })

  it('passes an exact caption match to the server', async () => {
    const fetchMock = stubServer(() => cborResponse(summaryPage))
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      includeThumbnailBytes: false,
      filters: { captionType: 'generic', captionText: 'blue sky' }
    })

    const url = new URL(requestUrls(fetchMock)[2] ?? '')
    expect(url.pathname).toBe('/v1/filtered-summaries')
    expect(url.searchParams.get('captionType')).toBe('generic')
    expect(url.searchParams.get('captionText')).toBe('blue sky')
  })

  it.each([
    { search: 'cat' },
    { sort: 'caption_asc' as const },
    { captionText: 'blue sky' },
    { captionType: 'generic' }
  ])('filters %o on the client', async (filters) => {
    const fetchMock = stubServer(() => cborResponse({ items: [], total: 0 }))
    const backend = new RemoteVaultBackend('http://vault.test')
    await backend.connect()

    await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      includeThumbnailBytes: false,
      filters
    })

    expect(requestUrls(fetchMock)[2]).toContain('/v1/summaries?')
  })
})
