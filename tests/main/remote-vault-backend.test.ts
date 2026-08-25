import { createServer, type Server } from 'node:net'
import { beforeAll, describe, expect, it } from 'vitest'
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
})
