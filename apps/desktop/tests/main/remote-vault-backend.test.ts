import { createCipheriv, createDecipheriv, randomBytes } from 'node:crypto'
import { mkdtemp, rm } from 'node:fs/promises'
import type { IncomingHttpHeaders } from 'node:http'
import { createServer, type Server, type Socket } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { zstdCompressSync } from 'node:zlib'
import { Encoder } from 'cbor-x'
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import {
  RemoteVaultBackend,
  type RemoteHttpResponse,
  type RemoteHttpTransport,
  type RemoteVaultBackendOptions
} from '../../src/main/naivault/backend/remote-vault-backend'
import {
  createMemoryDeviceCredentialStore,
  type DeviceCredentialStore
} from '../../src/main/naivault/device-credentials'
import {
  attachNovelAiMetadataToPng,
  extractNovelAiMetadataJson,
  parsePng
} from '../../src/main/naivault/import-support'
import { loadNativeModule } from '../../src/main/naivault/native-module'
import { naivaultErrorMessages } from '../../src/shared/errors'
import type * as NativeAddon from '../../addon'

const addon = loadNativeModule<typeof NativeAddon>()
/** CBOR exactly as the Rust server's serde reads and writes it. */
const cbor = new Encoder({ useRecords: false, tagUint8Array: false, variableMapSize: true })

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
  string | number | boolean | null | Uint8Array | WireValue[] | { [key: string]: WireValue }

function cborReply(
  value: WireValue,
  status = 200,
  headers: IncomingHttpHeaders = {}
): RemoteHttpResponse {
  return {
    status,
    headers: { 'content-type': 'application/cbor', ...headers },
    body: new Uint8Array(cbor.encode(value))
  }
}

type FakeHttp = ReturnType<typeof vi.fn<RemoteHttpTransport>>

/** A backend whose every request goes to `fake` instead of the network. */
function fakeBackend(
  fake: FakeHttp,
  options: RemoteVaultBackendOptions = {},
  endpoint = 'http://vault.test'
): RemoteVaultBackend {
  return new RemoteVaultBackend(endpoint, { ...options, http: () => fake })
}

/** A raw TCP server, for transport failures only a real socket shows. */
async function rawServer(
  onConnection: (socket: Socket) => void
): Promise<{ address: string; connections: () => number; close: () => Promise<void> }> {
  const sockets = new Set<Socket>()
  let connections = 0
  const server = createServer((socket) => {
    connections += 1
    sockets.add(socket)
    socket.on('close', () => sockets.delete(socket))
    socket.on('error', () => undefined)
    onConnection(socket)
  })
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  // SAFETY: a listening TCP server always reports an AddressInfo with a port.
  const { port } = server.address() as { port: number }
  return {
    address: `http://127.0.0.1:${port}`,
    connections: () => connections,
    close: async () => {
      for (const socket of sockets) socket.destroy()
      await new Promise<void>((resolve) => server.close(() => resolve()))
    }
  }
}

/** A valid 1x1 RGBA PNG without any text chunks. */
const onePixelPng = new Uint8Array(
  Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
    'base64'
  )
)

/** A host's `/v1/info` listing one vault, mounted as `instance`. */
function hostInfo(authMode: 'password' | 'open'): Record<string, unknown> {
  return {
    protocolVersion: 5,
    instanceId: 'host-instance',
    computerName: 'host',
    vaults: [
      {
        id: 'instance',
        vaultId: 'vault',
        authRequired: authMode === 'password',
        authMode,
        mode: 'read'
      }
    ]
  }
}
const passwordInfo = hostInfo('password')
const openInfo = hostInfo('open')

// ---------------------------------------------------------------------------
// The real server: a vault opened by the addon in this process.
// ---------------------------------------------------------------------------

interface HostedVault {
  store: NativeAddon.NativeVaultStore
  address: string
  port: number
  vaultId: string
  /** The host's own client, on the owner session the first start returned. */
  owner: RemoteVaultBackend
  /** Unmounts the vault and mounts it again on the same port: a new mount id, no sessions. */
  restart: () => NativeAddon.NativeServerInfo
}

const hosted: HostedVault[] = []
const tempDirs: string[] = []

afterEach(async () => {
  while (hosted.length > 0) {
    const vault = hosted.pop()
    await vault?.owner.closeVault()
    vault?.store.close()
  }
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) await rm(dir, { recursive: true, force: true })
  }
})

async function tempDir(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-remote-'))
  tempDirs.push(dir)
  return dir
}

async function hostVault(
  options: { password?: string; pairing?: boolean; access?: 'read' | 'write' } = {}
): Promise<HostedVault> {
  const dir = await tempDir()
  const store = addon.NativeVaultStore.createVault(
    join(dir, 'remote.naivl'),
    options.password ? 'password' : 'open',
    options.password
  )
  if (options.pairing) store.setPairingRequired(true)
  const config = {
    password: options.password,
    defaultAccess: options.access ?? 'read',
    vaultFileName: 'remote.naivl'
  }
  const info = store.startServer(config)
  if (!info.localAddress || !info.port || !info.mountId || !info.ownerSessionId || !info.ownerKey) {
    throw new Error('Expected a running server with owner credentials')
  }
  const port = info.port
  const owner = new RemoteVaultBackend(info.localAddress)
  owner.connectWithOwnerSession(info.mountId, info.ownerSessionId, info.ownerKey)
  const plainInfo = await fetch(`${info.localAddress}/v1/info`)
  // SAFETY: /v1/info always answers the CBOR info map.
  const listed = cbor.decode(new Uint8Array(await plainInfo.arrayBuffer())) as {
    vaults: Array<{ id: string; vaultId: string }>
  }
  const vaultId = listed.vaults.find((vault) => vault.id === info.mountId)?.vaultId ?? ''
  const vault: HostedVault = {
    store,
    address: info.localAddress,
    port,
    vaultId,
    owner,
    restart: () => {
      store.stopServer()
      return store.startServer({ ...config, port })
    }
  }
  hosted.push(vault)
  return vault
}

interface WatchedCall {
  path: string
  body?: Uint8Array
  responseBytes?: number
}

/**
 * Records every request a client sends, through the transport seam;
 * `intercept` may delay or act before a request goes out.
 */
function watch(intercept?: (url: URL, body: Uint8Array | undefined) => Promise<void> | void): {
  calls: WatchedCall[]
  http: RemoteVaultBackendOptions['http']
} {
  const calls: WatchedCall[] = []
  return {
    calls,
    http: (base) => async (request) => {
      await intercept?.(request.url, request.body)
      const call: WatchedCall = { path: request.url.pathname, body: request.body }
      calls.push(call)
      const response = await base(request)
      call.responseBytes = response.body.byteLength
      return response
    }
  }
}

function paths(calls: Array<{ path: string }>, path: string): number {
  return calls.filter((call) => call.path === path).length
}

/** Any other 6-digit code. */
function otherCode(code: string): string {
  return String((Number(code) + 1) % 1_000_000).padStart(6, '0')
}

async function seedImages(owner: RemoteVaultBackend, count: number): Promise<string[]> {
  const ids: string[] = []
  for (let index = 0; index < count; index += 1) {
    const words = Array.from({ length: 40 }, (_, word) => `tag_${(index * 7 + word) % 90}_word`)
    const { imageId } = await owner.insertImage({
      sessionId: 'host',
      imageId: `image-${index}`,
      metadataCommentJson: JSON.stringify({ prompt: words.join(', ') }),
      imageType: 'image/webp',
      image: new Uint8Array(2048).fill(index),
      thumbnail: new Uint8Array(512).fill(index),
      createdAt: 1_700_000_000 + index
    })
    ids.push(imageId)
  }
  return ids
}

describe('RemoteVaultBackend against the real server', () => {
  it('logs in to an open vault and reads and writes through the envelope', async () => {
    const vault = await hostVault({ access: 'write' })
    const client = new RemoteVaultBackend(vault.address)

    // An open vault takes no password; one given anyway is ignored.
    await expect(client.connect({ password: 'ignored' })).resolves.toMatchObject({
      source: 'remote',
      lockMode: 'open',
      remoteAccess: 'write',
      displayName: 'remote.naivl'
    })
    const { categoryId } = await client.addCategory({
      sessionId: 'remote',
      title: 'over the envelope'
    })
    const thumbnail = randomBytes(300)
    await client.insertImage({
      sessionId: 'remote',
      imageId: 'sealed',
      metadataCommentJson: '{"prompt":"a cat"}',
      imageType: 'image/webp',
      image: new Uint8Array(randomBytes(70_000)),
      thumbnail: new Uint8Array(thumbnail),
      createdAt: 10
    })
    await client.assignCategory({ sessionId: 'remote', imageId: 'sealed', categoryId })

    await expect(client.loadCategories()).resolves.toEqual([
      { id: categoryId, title: 'over the envelope', imageCount: 1 }
    ])
    await expect(
      client.loadThumbnail({ sessionId: 'remote', imageId: 'sealed' })
    ).resolves.toMatchObject({ data: new Uint8Array(thumbnail) })
    await expect(client.loadThumbnail({ sessionId: 'remote', imageId: 'missing' })).rejects.toEqual(
      expect.objectContaining({ code: 'invalid_vault' })
    )
    // The plaintext data routes are gone; only the envelope serves data.
    expect((await fetch(`${vault.address}/v1/categories`)).status).toBe(404)
    await client.closeVault()
  })

  it('logs in with the vault password without ever sending it', async () => {
    const password = 'correct horse battery'
    const vault = await hostVault({ password })
    const { calls, http } = watch()
    const client = new RemoteVaultBackend(vault.address, { http })

    await expect(client.connect({ password })).resolves.toMatchObject({ lockMode: 'password' })
    await expect(client.loadCategories()).resolves.toEqual([])

    const secret = Buffer.from(password)
    for (const call of calls) expect(Buffer.from(call.body ?? []).includes(secret)).toBe(false)
    expect(calls.map((call) => call.path)).toEqual([
      '/v1/info',
      '/v1/handshake',
      '/v1/handshake/confirm',
      '/v1/x'
    ])
    await client.closeVault()
  })

  it('refuses a missing or wrong password, and rate limits repeated wrong ones', async () => {
    const vault = await hostVault({ password: 'pw' })
    const { calls, http } = watch()
    const client = new RemoteVaultBackend(vault.address, { http })

    await expect(client.connect()).rejects.toMatchObject({ code: 'missing_password' })
    expect(paths(calls, '/v1/handshake')).toBe(0)
    // Five failed handshakes are free; then the server answers 429.
    for (let attempt = 0; attempt < 5; attempt += 1) {
      await expect(client.connect({ password: 'nope' })).rejects.toMatchObject({
        code: 'wrong_password'
      })
    }
    await expect(client.connect({ password: 'nope' })).rejects.toMatchObject({
      code: 'rate_limited',
      cause: 'Retry after 1s'
    })
    // A wrong secret never gets as far as confirming.
    expect(paths(calls, '/v1/handshake/confirm')).toBe(0)
  })

  it('verifies and then drops the session', async () => {
    const vault = await hostVault({ password: 'pw' })
    const client = new RemoteVaultBackend(vault.address)

    await expect(client.verify({ password: 'pw' })).resolves.toEqual({
      endpoint: vault.address,
      vaultId: vault.vaultId,
      authRequired: true,
      authMode: 'password',
      mode: 'read',
      fileName: 'remote.naivl',
      computerName: expect.any(String)
    })
    await expect(client.loadCategories()).rejects.toMatchObject({ code: 'closed_session' })
  })

  it('pairs with a code, stores the device key, and logs in with it from then on', async () => {
    const vault = await hostVault({ pairing: true })
    const credentials = createMemoryDeviceCredentialStore()
    const options: RemoteVaultBackendOptions = { credentials, deviceName: 'Test laptop' }
    const code = vault.store.pairingStatus().code
    if (!code) throw new Error('Expected a pairing code')

    await expect(new RemoteVaultBackend(vault.address, options).connect()).rejects.toMatchObject({
      code: 'pairing_required'
    })
    await expect(
      new RemoteVaultBackend(vault.address, options).connect({ pairingCode: otherCode(code) })
    ).rejects.toMatchObject({ code: 'wrong_code' })
    await expect(
      new RemoteVaultBackend(vault.address, options).verify({ pairingCode: code })
    ).resolves.toMatchObject({ authMode: 'pairing', authRequired: false })

    const stored = await credentials.get(vault.vaultId)
    expect(stored?.deviceKey.byteLength).toBe(32)
    expect(vault.store.listPairedDevices()).toEqual([
      expect.objectContaining({ id: stored?.deviceId, name: 'Test laptop' })
    ])

    // No code needed any more: the stored device key logs in.
    const { calls, http } = watch()
    const client = new RemoteVaultBackend(vault.address, { ...options, http })
    await expect(client.connect()).resolves.toMatchObject({ lockMode: 'open' })
    await expect(client.loadCategories()).resolves.toEqual([])
    const handshake = calls.find((call) => call.path === '/v1/handshake')
    expect(cbor.decode(handshake?.body ?? new Uint8Array())).toMatchObject({
      mode: 'device',
      deviceId: stored?.deviceId
    })
    expect(vault.store.listPairedDevices()[0].lastSeen).toBeGreaterThan(0)
    // Codes are single use.
    await expect(
      new RemoteVaultBackend(vault.address, {
        credentials: createMemoryDeviceCredentialStore()
      }).connect({ pairingCode: code })
    ).rejects.toMatchObject({ code: 'wrong_code' })
    await client.closeVault()
  })

  it('forgets a device key the host removed and asks for a code again', async () => {
    const vault = await hostVault({ pairing: true })
    const credentials = createMemoryDeviceCredentialStore()
    const client = new RemoteVaultBackend(vault.address, { credentials })
    await client.connect({ pairingCode: vault.store.pairingStatus().code })
    const stored = await credentials.get(vault.vaultId)
    if (!stored) throw new Error('Expected stored device credentials')

    expect(vault.store.removePairedDevice(stored.deviceId)).toBe(true)

    // The session ended with the device; logging in again fails at the key.
    await expect(client.loadCategories()).rejects.toMatchObject({ code: 'pairing_required' })
    await expect(credentials.get(vault.vaultId)).resolves.toBeUndefined()
    await client.closeVault()
  })

  it('logs in again with the mode the server switched to mid-login', async () => {
    const vault = await hostVault({ pairing: true })
    let switched = false
    const { calls, http } = watch((url) => {
      if (url.pathname === '/v1/handshake' && !switched) {
        switched = true
        vault.store.setPairingRequired(false)
      }
    })
    const client = new RemoteVaultBackend(vault.address, { http })

    await expect(
      client.connect({ pairingCode: vault.store.pairingStatus().code })
    ).resolves.toMatchObject({ lockMode: 'open' })
    expect(paths(calls, '/v1/info')).toBe(2)
    expect(paths(calls, '/v1/handshake')).toBe(2)
    await client.closeVault()
  })

  it('re-handshakes once, transparently, after the server restarts', async () => {
    const vault = await hostVault({ password: 'pw' })
    const { calls, http } = watch()
    const client = new RemoteVaultBackend(vault.address, { retryDelayMs: 0, http })
    await client.connect({ password: 'pw' })
    await expect(client.loadCategories()).resolves.toEqual([])
    calls.length = 0

    vault.restart()

    // Eight reads hit the lost session together and share one handshake.
    const reads = await Promise.all(Array.from({ length: 8 }, () => client.loadCategories()))
    expect(reads).toEqual(Array.from({ length: 8 }, () => []))
    expect(paths(calls, '/v1/handshake')).toBe(1)
    await client.closeVault()
  })

  it('re-handshakes with the device key after a restart: the code was single use', async () => {
    const vault = await hostVault({ pairing: true })
    const client = new RemoteVaultBackend(vault.address, { retryDelayMs: 0 })
    await client.connect({ pairingCode: vault.store.pairingStatus().code })

    vault.restart()

    await expect(client.loadCategories()).resolves.toEqual([])
    await client.closeVault()
  })

  it('ends an owner session the restarted server no longer knows', async () => {
    const vault = await hostVault()
    await expect(vault.owner.loadCategories()).resolves.toEqual([])

    const restarted = vault.restart()

    // The owner key goes only to the start that made the server.
    expect(restarted.ownerSessionId).toBeTruthy()
    expect(vault.store.serverStatus().ownerSessionId).toBeUndefined()
    await expect(vault.owner.loadCategories()).rejects.toMatchObject({ code: 'closed_session' })
  })

  it('keeps 8 requests in flight with envelopes arriving out of order', async () => {
    const vault = await hostVault()
    const ids = await seedImages(vault.owner, 48)
    const counters: number[] = []
    const { http } = watch(async (url, body) => {
      if (url.pathname !== '/v1/x' || !body) return
      const counter = Number(Buffer.from(body).readBigUInt64BE(0))
      // Odd counters leave late, so higher counters reach the server first.
      if (counter % 2 === 1) await new Promise((resolve) => setTimeout(resolve, 15))
      counters.push(counter)
    })
    const client = new RemoteVaultBackend(vault.address, { maxConcurrentRequests: 8, http })
    await client.connect()

    const tiles = await Promise.all(
      ids.map((imageId) => client.loadThumbnail({ sessionId: 'remote', imageId }))
    )

    tiles.forEach((tile, index) => expect(tile.data).toEqual(new Uint8Array(512).fill(index)))
    expect(counters).not.toEqual([...counters].sort((left, right) => left - right))
    expect(new Set(counters).size).toBe(counters.length)
    await client.closeVault()
  })

  it('long-polls the change feed through the envelope', async () => {
    const vault = await hostVault()
    const watcher = new RemoteVaultBackend(vault.address)
    await watcher.connect()
    const { cursor } = await watcher.waitForChanges()

    const parked = watcher.waitForChanges(cursor, 5_000)
    await new Promise((resolve) => setTimeout(resolve, 20))
    const started = Date.now()
    await vault.owner.addCategory({ sessionId: 'host', title: 'wakes the watcher' })

    await expect(parked).resolves.toMatchObject({ changed: true })
    expect(Date.now() - started).toBeLessThan(2_000)
    await watcher.closeVault()
  })

  it('asks for zstd only when compressing, and gets the same data either way', async () => {
    const vault = await hostVault()
    const ids = await seedImages(vault.owner, 30)
    const results: Array<{ zstd: boolean; bytes: number; tags: unknown; tile: unknown }> = []

    for (const compress of [false, true]) {
      const { calls, http } = watch()
      const client = new RemoteVaultBackend(vault.address, { compress, http })
      await client.connect()
      const before = calls.length
      const tags = await client.loadTagSummaries()
      const tagReply = calls[before]
      const tile = await client.loadThumbnail({ sessionId: 'remote', imageId: ids[3] })
      const handshake = calls.find((call) => call.path === '/v1/handshake')
      // SAFETY: the handshake body is the client's CBOR handshake request.
      const { zstd } = cbor.decode(handshake?.body ?? new Uint8Array()) as { zstd: boolean }
      results.push({ zstd, bytes: tagReply.responseBytes ?? 0, tags, tile })
      await client.closeVault()
    }

    const [plain, compressed] = results
    expect(plain.zstd).toBe(false)
    expect(compressed.zstd).toBe(true)
    expect(compressed.bytes).toBeLessThan(plain.bytes / 2)
    expect(compressed.tags).toEqual(plain.tags)
    expect(compressed.tile).toEqual(plain.tile)
  })
})

describe('NativeVaultBackend host on the owner session', () => {
  it('serves the host, pairs a device and removes it again', async () => {
    const dir = await tempDir()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({
      vaultPath: join(dir, 'host.naivl'),
      lockMode: 'open'
    })
    const sessionId = session.id
    try {
      await backend.addCategory({ sessionId, title: 'host data' })
      await expect(backend.getPairingStatus()).resolves.toEqual({
        required: false,
        available: true
      })
      const status = await backend.setPairingRequired(true)
      expect(status).toMatchObject({ required: true, available: true })
      expect(status.code).toMatch(/^\d{6}$/)
      expect(status.expiresInMs).toBeGreaterThan(0)
      const server = await backend.getVaultServer()
      expect(server).toMatchObject({ authMode: 'pairing', protocolVersion: 5 })

      const credentials = createMemoryDeviceCredentialStore()
      const remote = new RemoteVaultBackend(String(server.localAddress), {
        credentials,
        deviceName: 'Living room PC'
      })
      await remote.connect({ pairingCode: status.code })
      await expect(remote.loadCategories()).resolves.toMatchObject([{ title: 'host data' }])

      const [device] = await backend.listPairedDevices()
      expect(device).toMatchObject({ name: 'Living room PC' })
      expect(new Date(device.pairedAt).getTime()).toBeGreaterThan(Date.now() - 60_000)
      // The owner session survives pairing being switched on.
      await expect(backend.loadCategories(sessionId)).resolves.toMatchObject([
        { title: 'host data' }
      ])

      await expect(backend.removePairedDevice(device.id)).resolves.toBe(true)
      await expect(backend.removePairedDevice(device.id)).resolves.toBe(false)
      await expect(backend.listPairedDevices()).resolves.toEqual([])
      await expect(remote.loadCategories()).rejects.toMatchObject({ code: 'pairing_required' })
      await remote.closeVault()
    } finally {
      await backend.dispose()
    }
  })

  it('reports password vaults as not pairable', async () => {
    const dir = await tempDir()
    const backend = new NativeVaultBackend()
    await backend.createVault({
      vaultPath: join(dir, 'locked.naivl'),
      lockMode: 'password',
      password: 'pw'
    })
    try {
      await expect(backend.getPairingStatus()).resolves.toMatchObject({ available: false })
      await expect(backend.getVaultServer()).resolves.toMatchObject({
        authMode: 'password',
        requiresPassword: true
      })
    } finally {
      await backend.dispose()
    }
  })
})

// ---------------------------------------------------------------------------
// A fake server on an owner session: it opens and seals real envelopes, so
// the client's request building and reply mapping run unchanged.
// ---------------------------------------------------------------------------

interface InnerRequest {
  method: string
  url: URL
  /** The decoded CBOR request body. */
  body?: WireValue
}

interface InnerReply {
  status?: number
  type?: string
  /** CBOR-encoded unless `raw`. */
  body: WireValue
  raw?: boolean
  zstd?: boolean
}

const OWNER_SESSION = 'owner-session'

function envelopeNonce(prefix: number, counter: Buffer): Buffer {
  const nonce = Buffer.alloc(12)
  nonce.writeUInt32BE(prefix, 0)
  counter.copy(nonce, 4)
  return nonce
}

function ownerStub(
  route: (request: InnerRequest, signal: AbortSignal) => InnerReply | Promise<InnerReply>,
  options: RemoteVaultBackendOptions = {}
): {
  backend: RemoteVaultBackend
  httpMock: FakeHttp
  requests: InnerRequest[]
} {
  const ownerKey = randomBytes(32)
  const keys = addon.ownerSessionKeys(ownerKey, OWNER_SESSION)
  const aad = Buffer.from(OWNER_SESSION)
  const requests: InnerRequest[] = []
  const httpMock = vi.fn<RemoteHttpTransport>(async ({ url, body, signal }) => {
    if (url.pathname !== '/v1/x' || !body) return cborReply({ error: 'not_found' }, 404)
    const wire = Buffer.from(body)
    const counter = wire.subarray(0, 8)
    const decipher = createDecipheriv('aes-256-gcm', keys.c2s, envelopeNonce(1, counter))
    decipher.setAAD(aad)
    decipher.setAuthTag(wire.subarray(wire.length - 16))
    const plain = Buffer.concat([
      decipher.update(wire.subarray(8, wire.length - 16)),
      decipher.final()
    ])
    // Protocol v5 binary request: method(1B) || path_len(2B BE) || path || body.
    const methodNames = ['GET', 'POST', 'DELETE']
    const m = methodNames[plain[0]] ?? 'UNKNOWN'
    const pathLen = plain.readUInt16BE(1)
    const p = plain.subarray(3, 3 + pathLen).toString('utf8')
    const b = plain.byteLength > 3 + pathLen ? plain.subarray(3 + pathLen) : undefined
    const request: InnerRequest = {
      method: m,
      url: new URL(p, 'http://vault.test'),
      body: b ? cbor.decode(b) : undefined
    }
    requests.push(request)
    const reply = await new Promise<InnerReply>((resolve, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), { once: true })
      Promise.resolve(route(request, signal)).then(resolve, reject)
    })
    let inner: Uint8Array = reply.raw
      ? // SAFETY: raw replies carry their bytes as a Uint8Array.
        (reply.body as Uint8Array)
      : cbor.encode(reply.body)
    if (reply.zstd) inner = zstdCompressSync(inner)
    const ctCodes: Record<string, number> = {
      'application/cbor': 0,
      'image/png': 1,
      'image/jpeg': 2,
      'image/webp': 3,
      'application/octet-stream': 4
    }
    const replyHead = Buffer.allocUnsafe(4)
    replyHead.writeUInt16BE(reply.status ?? 200, 0)
    replyHead[2] = reply.zstd ? 1 : 0
    replyHead[3] = ctCodes[reply.type ?? 'application/cbor'] ?? 4
    const sealedPlain = Buffer.concat([replyHead, Buffer.from(inner)])
    const cipher = createCipheriv('aes-256-gcm', keys.s2c, envelopeNonce(2, counter))
    cipher.setAAD(aad)
    const sealed = Buffer.concat([cipher.update(sealedPlain), cipher.final(), cipher.getAuthTag()])
    return {
      status: 200,
      headers: { 'content-type': 'application/octet-stream' },
      body: new Uint8Array(sealed)
    }
  })
  const backend = fakeBackend(httpMock, options)
  backend.connectWithOwnerSession('instance', OWNER_SESSION, ownerKey)
  return { backend, httpMock, requests }
}

function innerPaths(requests: InnerRequest[]): string[] {
  return requests.map((request) => `${request.url.pathname}${request.url.search}`)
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
    expect(error.cause).toBe(`http://127.0.0.1:${closedPort}: ECONNREFUSED`)
  })

  it('reports invalid_vault when something other than a vault server answers', async () => {
    // A real listener refusing the request must NOT be classified as unreachable.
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
      await expect(backend.connect()).rejects.toMatchObject({ code: 'invalid_vault' })
      await backend.closeVault()
    } finally {
      await new Promise<void>((resolve) => {
        server.close(() => resolve())
      })
    }
  })

  it('retries a reset connection for a read and keeps the errno', async () => {
    const server = await rawServer((socket) => socket.resetAndDestroy())
    try {
      const backend = new RemoteVaultBackend(server.address, { readAttempts: 2, retryDelayMs: 0 })
      // Whether the write or the read notices the reset first is a race.
      await expect(backend.connect()).rejects.toMatchObject({
        code: 'unreachable_host',
        cause: expect.stringMatching(new RegExp(`^${server.address}: (ECONNRESET|EPIPE)$`))
      })
      expect(server.connections()).toBe(2)
    } finally {
      await server.close()
    }
  })

  it('aborts an unresponsive request at its deadline', async () => {
    const server = await rawServer(() => undefined)
    try {
      const backend = new RemoteVaultBackend(server.address, {
        requestTimeoutMs: 50,
        readAttempts: 1
      })
      await expect(backend.connect()).rejects.toMatchObject({
        code: 'unreachable_host',
        cause: `${server.address}: Request timed out after 50ms`
      })
      expect(server.connections()).toBe(1)
    } finally {
      await server.close()
    }
  })

  it('keeps the deadline active while the response body is stalled', async () => {
    const server = await rawServer((socket) => {
      socket.once('data', () => {
        // The head promises 100 bytes; only 10 ever arrive.
        socket.write(
          'HTTP/1.1 200 OK\r\ncontent-type: application/cbor\r\ncontent-length: 100\r\n\r\n'
        )
        socket.write(Buffer.alloc(10))
      })
    })
    try {
      const backend = new RemoteVaultBackend(server.address, {
        requestTimeoutMs: 50,
        readAttempts: 1
      })
      await expect(backend.connect()).rejects.toMatchObject({
        code: 'unreachable_host',
        cause: `${server.address}: Request timed out after 50ms`
      })
    } finally {
      await server.close()
    }
  })

  it('rejects a server speaking another protocol version', async () => {
    const fake = vi.fn<RemoteHttpTransport>(async () =>
      cborReply({ ...openInfo, protocolVersion: 2 })
    )
    await expect(fakeBackend(fake).connect()).rejects.toMatchObject({
      code: 'invalid_vault',
      cause: 'Protocol mismatch'
    })
  })

  it('retries the info read after a transient network failure', async () => {
    const fake = vi
      .fn<RemoteHttpTransport>()
      .mockRejectedValueOnce(Object.assign(new Error('socket reset'), { code: 'ECONNRESET' }))
      .mockResolvedValueOnce(cborReply(passwordInfo))

    await expect(fakeBackend(fake, { retryDelayMs: 0 }).connect()).rejects.toMatchObject({
      code: 'missing_password'
    })
    expect(fake).toHaveBeenCalledTimes(2)
  })

  it('retries retryable HTTP responses and honors Retry-After', async () => {
    const fake = vi
      .fn<RemoteHttpTransport>()
      .mockResolvedValueOnce(cborReply('busy', 503, { 'retry-after': '0' }))
      .mockResolvedValueOnce(cborReply(passwordInfo))

    await expect(fakeBackend(fake).connect()).rejects.toMatchObject({ code: 'missing_password' })
    expect(fake).toHaveBeenCalledTimes(2)
  })

  it('surfaces a refused handshake as rate_limited without retrying it', async () => {
    const fake = vi.fn<RemoteHttpTransport>(async ({ url }) =>
      url.pathname === '/v1/info'
        ? cborReply(openInfo)
        : cborReply({ error: 'rate_limited' }, 429, { 'retry-after': '4' })
    )

    await expect(fakeBackend(fake, { retryDelayMs: 0 }).connect()).rejects.toMatchObject({
      code: 'rate_limited',
      cause: 'Retry after 4s'
    })
    expect(fake).toHaveBeenCalledTimes(2)
  })

  it('does not retry a write whose response is lost', async () => {
    const { backend, httpMock } = ownerStub(() => ({ body: [] }), { retryDelayMs: 0 })
    httpMock.mockRejectedValueOnce(new Error('connection closed after upload'))

    await expect(
      backend.addCategory({ sessionId: 'session', title: 'landscapes' })
    ).rejects.toMatchObject({
      code: 'unreachable_host'
    })
    expect(httpMock).toHaveBeenCalledTimes(1)
  })

  it('retries a read in a new envelope with a new counter', async () => {
    const { backend, httpMock, requests } = ownerStub(() => ({ body: [] }), { retryDelayMs: 0 })
    httpMock.mockRejectedValueOnce(new Error('socket reset'))

    await expect(backend.loadCategories()).resolves.toEqual([])
    const counters = httpMock.mock.calls.map(([request]) =>
      Buffer.from(request.body ?? new Uint8Array(8)).readBigUInt64BE(0)
    )
    expect(counters).toEqual([1n, 2n])
    expect(requests).toHaveLength(1)
  })

  it('closing during connect prevents a late response from reviving the session', async () => {
    let finishInfo: ((response: RemoteHttpResponse) => void) | undefined
    const fake = vi.fn<RemoteHttpTransport>(
      () =>
        new Promise<RemoteHttpResponse>((resolve) => {
          finishInfo = resolve
        })
    )

    const backend = fakeBackend(fake)
    const connecting = backend.connect()
    await backend.closeVault()
    finishInfo?.(cborReply(openInfo))

    await expect(connecting).rejects.toMatchObject({ code: 'closed_session' })
    await expect(backend.loadCategories()).rejects.toMatchObject({ code: 'closed_session' })
    expect(fake).toHaveBeenCalledTimes(1)
  })

  it('closing during retry backoff prevents another connection attempt', async () => {
    const fake = vi.fn<RemoteHttpTransport>().mockRejectedValue(new Error('temporary disconnect'))

    const backend = fakeBackend(fake, { retryDelayMs: 50 })
    const connecting = backend.connect()
    await vi.waitFor(() => expect(fake).toHaveBeenCalledTimes(1))
    await backend.closeVault()

    await expect(connecting).rejects.toMatchObject({ code: 'closed_session' })
    expect(fake).toHaveBeenCalledTimes(1)
  })

  it('aborts a request in flight when the vault closes', async () => {
    const server = await rawServer(() => undefined)
    try {
      const backend = new RemoteVaultBackend(server.address)
      const connecting = backend.connect()
      await vi.waitFor(() => expect(server.connections()).toBe(1))
      await backend.closeVault()
      await expect(connecting).rejects.toMatchObject({ code: 'closed_session' })
    } finally {
      await server.close()
    }
  })
})

describe('RemoteVaultBackend wire format', () => {
  it.each([
    ['http://127.0.0.1:47474', false],
    ['http://localhost:47474', false],
    ['http://[::1]:47474', false],
    ['http://192.168.1.10:47474', true]
  ])('asks %s for zstd in the handshake: %s', async (endpoint, zstd) => {
    let handshake: WireValue | undefined
    const fake = vi.fn<RemoteHttpTransport>(async ({ url, body }) => {
      if (url.pathname === '/v1/info') return cborReply(openInfo)
      handshake = cbor.decode(body ?? new Uint8Array())
      return cborReply({ error: 'bad_request' }, 400)
    })

    await expect(fakeBackend(fake, {}, endpoint).connect()).rejects.toMatchObject({
      code: 'invalid_vault'
    })
    expect(handshake).toMatchObject({ mode: 'open', zstd })
  })

  it('seals every request as POST /v1/x with the session header and no other plaintext', async () => {
    const { backend, httpMock, requests } = ownerStub(() => ({ body: [] }))

    await backend.loadTagImageIds({ sessionId: 'session', type: 'generic', text: 'secret tag' })

    const [request] = httpMock.mock.calls[0]
    expect(request).toMatchObject({ method: 'POST', url: new URL('http://vault.test/v1/x') })
    expect(request.headers).toMatchObject({
      'x-session': OWNER_SESSION,
      'content-type': 'application/octet-stream'
    })
    const wire = Buffer.from(request.body ?? new Uint8Array())
    expect(request.headers['content-length']).toBe(String(wire.byteLength))
    expect(wire.includes(Buffer.from('secret'))).toBe(false)
    expect(innerPaths(requests)).toEqual(['/v1/tags/images?type=generic&text=secret+tag'])
  })

  it('inflates zstd replies before decoding them', async () => {
    const { backend } = ownerStub(() => ({
      body: [{ id: 'c1', title: 'landscapes', image_count: 3 }],
      zstd: true
    }))

    await expect(backend.loadCategories()).resolves.toEqual([
      { id: 'c1', title: 'landscapes', imageCount: 3 }
    ])
  })

  it('maps the inner status of refused requests', async () => {
    const replies: Record<string, InnerReply> = {
      '/v1/categories': { status: 403, body: { error: 'forbidden' } },
      '/v1/tags': { status: 409, body: { error: 'read_only_vault' } },
      '/v1/images/x/captions': { status: 404, body: { error: 'not_found' } },
      '/v1/images/x/metadata': { status: 500, body: { error: 'server_error' } }
    }
    const { backend } = ownerStub((request) => replies[request.url.pathname])

    await expect(backend.loadCategories()).rejects.toMatchObject({ code: 'access_denied' })
    await expect(backend.loadTagSummaries()).rejects.toMatchObject({ code: 'read_only_vault' })
    await expect(backend.loadImageCaptions({ sessionId: 's', imageId: 'x' })).rejects.toMatchObject(
      { code: 'invalid_vault' }
    )
    await expect(backend.loadImageMetadata({ sessionId: 's', imageId: 'x' })).rejects.toMatchObject(
      { code: 'native_failure', cause: 'Remote server returned 500 server_error' }
    )
  })

  it('rejects a reply that fails authentication', async () => {
    const { backend, httpMock } = ownerStub(() => ({ body: [] }))
    httpMock.mockResolvedValueOnce({
      status: 200,
      headers: {},
      body: new Uint8Array(randomBytes(64))
    })

    await expect(backend.loadCategories()).rejects.toMatchObject({
      code: 'native_failure',
      cause: 'A reply failed authentication'
    })
  })

  it('ends an owner session the server answers 401 to, without a handshake', async () => {
    const { backend, httpMock } = ownerStub(() => ({ body: [] }))
    httpMock.mockResolvedValueOnce(cborReply({ error: 'session' }, 401))

    await expect(backend.loadCategories()).rejects.toMatchObject({ code: 'closed_session' })
    expect(httpMock).toHaveBeenCalledTimes(1)
  })

  it('inserts images as raw CBOR byte strings', async () => {
    const { backend, requests } = ownerStub(() => ({ body: { imageId: 'new-image' } }))

    await expect(
      backend.insertImage({
        sessionId: 'session',
        metadataCommentJson: '{}',
        imageType: 'image/png',
        image: new Uint8Array([1, 2, 3]),
        thumbnail: new Uint8Array([4, 5])
      })
    ).resolves.toEqual({ imageId: 'new-image' })

    expect(requests[0]).toMatchObject({
      method: 'POST',
      url: new URL('http://vault.test/v1/images')
    })
    expect(requests[0].body).toEqual({
      metadataCommentJson: '{}',
      imageType: 'image/png',
      image: Buffer.from([1, 2, 3]),
      thumbnail: Buffer.from([4, 5])
    })
  })

  it('strips the NovelAI comment from PNG uploads; the vault keeps it as metadata', async () => {
    const { backend, requests } = ownerStub(() => ({ body: { imageId: 'png' } }))
    const metadataJson = JSON.stringify({ prompt: 'on the wire once' })
    const png = attachNovelAiMetadataToPng(onePixelPng, metadataJson)

    await backend.insertImage({
      sessionId: 'session',
      metadataCommentJson: metadataJson,
      imageType: 'image/png',
      image: png,
      thumbnail: png
    })

    // SAFETY: the insert body is the CBOR insert payload.
    const sent = requests[0].body as {
      metadataCommentJson: string
      image: Uint8Array
      thumbnail: Uint8Array
    }
    expect(sent.metadataCommentJson).toBe(metadataJson)
    for (const bytes of [sent.image, sent.thumbnail]) {
      expect(bytes.byteLength).toBeLessThan(png.byteLength)
      expect(extractNovelAiMetadataJson(parsePng(bytes).text)).toBeNull()
    }
  })

  it('assigns a category by id in a CBOR body', async () => {
    const { backend, requests } = ownerStub(() => ({ body: { assigned: true } }))

    await backend.assignCategory({ sessionId: 'session', imageId: 'a b', categoryId: 'c1' })

    expect(innerPaths(requests)).toEqual(['/v1/images/a%20b/categories'])
    expect(requests[0]).toMatchObject({ method: 'POST', body: { categoryId: 'c1' } })
  })

  it('derives changed from the cursor the change feed reports', async () => {
    let cursor = 3
    const { backend, requests } = ownerStub(() => ({ body: { cursor } }))

    await expect(backend.waitForChanges()).resolves.toEqual({ changed: false, cursor: 3 })
    await expect(backend.waitForChanges(3, 10)).resolves.toEqual({ changed: false, cursor: 3 })
    cursor = 5
    await expect(backend.waitForChanges(3, 10)).resolves.toEqual({ changed: true, cursor: 5 })
    expect(innerPaths(requests)[1]).toBe('/v1/changes?timeoutMs=10&since=3')
  })

  it('requests full images with metadata in a single round trip via ?withMetadata=1', async () => {
    const { backend, requests } = ownerStub(() => ({
      type: 'image/webp',
      body: new Uint8Array([9]),
      raw: true
    }))

    await expect(
      backend.loadFullImage({
        sessionId: 'session',
        imageId: 'image-1',
        includeMetadata: true
      })
    ).resolves.toMatchObject({
      mimeType: 'image/webp',
      data: new Uint8Array([9])
    })
    expect(innerPaths(requests)).toEqual(['/v1/images/image-1/full?withMetadata=1'])
  })

  it('loads one raw thumbnail typed by the server, without CBOR or zstd', async () => {
    const { backend, requests } = ownerStub(() => ({
      type: 'image/png',
      body: new Uint8Array([7, 8]),
      raw: true
    }))

    await expect(backend.loadThumbnail({ sessionId: 'session', imageId: 'a b' })).resolves.toEqual({
      mimeType: 'image/png',
      data: new Uint8Array([7, 8])
    })
    expect(innerPaths(requests)).toEqual(['/v1/images/a%20b/thumbnail'])
  })
})

describe('RemoteVaultBackend request cap', () => {
  /** A fake server that holds every thumbnail reply until released. */
  function heldTiles(options: RemoteVaultBackendOptions): {
    backend: RemoteVaultBackend
    requests: InnerRequest[]
    inFlight: () => number
    peak: () => number
    releaseAll: () => void
  } {
    const held: Array<() => void> = []
    let inFlight = 0
    let peak = 0
    const { backend, requests } = ownerStub((request, signal) => {
      if (request.url.pathname === '/v1/changes') return new Promise<InnerReply>(() => undefined)
      inFlight += 1
      peak = Math.max(peak, inFlight)
      return new Promise<InnerReply>((resolve, reject) => {
        const settle = (): void => {
          inFlight -= 1
          held.splice(held.indexOf(reply), 1)
        }
        const reply = (): void => {
          settle()
          resolve({ type: 'image/png', body: new Uint8Array([1]), raw: true })
        }
        held.push(reply)
        signal.addEventListener('abort', () => {
          settle()
          reject(signal.reason)
        })
      })
    }, options)
    return {
      backend,
      requests,
      inFlight: () => inFlight,
      peak: () => peak,
      releaseAll: () => {
        for (const release of [...held]) release()
      }
    }
  }

  it('keeps at most the configured number of requests in flight, first come first served', async () => {
    const server = heldTiles({ maxConcurrentRequests: 3 })

    const loads = Array.from({ length: 7 }, (_, index) =>
      server.backend.loadThumbnail({ sessionId: 'session', imageId: `t${index}` })
    )
    await vi.waitFor(() => expect(server.inFlight()).toBe(3))
    while (server.inFlight() > 0) {
      server.releaseAll()
      await new Promise((resolve) => setTimeout(resolve, 0))
    }
    await Promise.all(loads)

    expect(server.peak()).toBe(3)
    const order = server.requests.map((request) => request.url.pathname.split('/')[3])
    expect(order).toEqual(['t0', 't1', 't2', 't3', 't4', 't5', 't6'])
  })

  it('never makes a parked change long poll wait for, or hold, a slot', async () => {
    const server = heldTiles({ maxConcurrentRequests: 1 })

    void server.backend.waitForChanges(1, 60_000).catch(() => undefined)
    void server.backend.waitForChanges(1, 60_000).catch(() => undefined)
    const tile = server.backend.loadThumbnail({ sessionId: 'session', imageId: 't' })
    await vi.waitFor(() => expect(server.inFlight()).toBe(1))
    server.releaseAll()

    await expect(tile).resolves.toMatchObject({ mimeType: 'image/png' })
    await server.backend.closeVault()
  })

  it('fails queued requests as closed once the vault closes', async () => {
    const server = heldTiles({ maxConcurrentRequests: 1 })

    const first = server.backend.loadThumbnail({ sessionId: 'session', imageId: 'a' })
    const queued = server.backend.loadThumbnail({ sessionId: 'session', imageId: 'b' })
    await vi.waitFor(() => expect(server.inFlight()).toBe(1))
    await server.backend.closeVault()

    await expect(first).rejects.toMatchObject({ code: 'closed_session' })
    await expect(queued).rejects.toMatchObject({ code: 'closed_session' })
    expect(innerPaths(server.requests).some((path) => path.endsWith('/b/thumbnail'))).toBe(false)
  })
})

describe('RemoteVaultBackend item pages', () => {
  const itemPage = {
    items: [['page-item', 10, 'Blue Sky ', 'alpha girl\nblue sky \ncat\nfavorites', [0]]],
    total: 20,
    next_offset: 6,
    categories: [['c1', 'Favorites']]
  }

  it('expands tuple rows, sharing category titles sent once per page', async () => {
    const { backend } = ownerStub(() => ({ body: itemPage }))

    const page = await backend.loadThumbnailPage({ sessionId: 'session', limit: 5 })

    expect(page).toMatchObject({ total: 20, nextOffset: 6, offset: 0, limit: 5 })
    expect(page.items).toEqual([
      {
        imageId: 'page-item',
        createdAt: new Date(10_000).toISOString(),
        primaryCaption: 'Blue Sky ',
        searchText: 'alpha girl\nblue sky \ncat\nfavorites',
        categories: [{ id: 'c1', title: 'Favorites' }]
      }
    ])
  })

  it('leaves the title out of an uncaptioned row', async () => {
    const { backend } = ownerStub(() => ({
      body: { items: [['x', 1, null, '', []]], total: 1, categories: [] }
    }))

    const [item] = (await backend.loadThumbnailPage({ sessionId: 'session', limit: 5 })).items
    expect(item.primaryCaption).toBeUndefined()
    expect(item).toMatchObject({ searchText: '', categories: [] })
  })

  it('loads one image’s captions on demand, expanding the type runs', async () => {
    const { backend, requests } = ownerStub(() => ({
      body: [
        ['chara', ['Alpha Girl']],
        ['generic', ['Blue Sky ', 'cat']]
      ]
    }))

    await expect(
      backend.loadImageCaptions({ sessionId: 'session', imageId: 'a b' })
    ).resolves.toEqual([
      { type: 'chara', text: 'Alpha Girl' },
      { type: 'generic', text: 'Blue Sky ' },
      { type: 'generic', text: 'cat' }
    ])
    expect(innerPaths(requests)).toEqual(['/v1/images/a%20b/captions'])
  })

  it('decodes compact tag tuples and loads a tag’s images by type and text', async () => {
    const { backend, requests } = ownerStub((request) =>
      request.url.pathname === '/v1/tags'
        ? { body: [['Blue Sky ', 'generic', 2]] }
        : { body: ['new', 'old'] }
    )

    await expect(backend.loadTagSummaries()).resolves.toEqual([
      { text: 'Blue Sky ', normalizedText: 'blue sky', type: 'generic', imageCount: 2 }
    ])
    await expect(
      backend.loadTagImageIds({ sessionId: 'session', type: 'generic', text: 'a&b c' })
    ).resolves.toEqual(['new', 'old'])
    const { url } = requests[1]
    expect(url.pathname).toBe('/v1/tags/images')
    expect(url.searchParams.get('type')).toBe('generic')
    expect(url.searchParams.get('text')).toBe('a&b c')
  })

  it('pages date-sorted filters on the server', async () => {
    const { backend, requests } = ownerStub(() => ({ body: itemPage }))

    const page = await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      offset: 1,
      filters: { sort: 'oldest', categoryMode: 'categorized', createdWithin: '7d' }
    })

    expect(page).toMatchObject({ total: 20, nextOffset: 6 })
    const { url } = requests[0]
    expect(url.pathname).toBe('/v1/items')
    expect(url.searchParams.get('limit')).toBe('5')
    expect(url.searchParams.get('offset')).toBe('1')
    expect(url.searchParams.get('sort')).toBe('oldest')
    expect(url.searchParams.get('categoryMode')).toBe('categorized')
    expect(Number(url.searchParams.get('minCreatedAt'))).toBeGreaterThan(0)
    expect(url.search).not.toContain('caption')
  })

  it('passes search, caption sorts and caption matches to the server', async () => {
    const { backend, requests } = ownerStub(() => ({ body: itemPage }))

    await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 5,
      filters: {
        captionType: 'generic',
        captionText: ' blue sky ',
        search: ' Cat ',
        sort: 'caption_desc'
      }
    })

    const { url } = requests[0]
    expect(url.pathname).toBe('/v1/items')
    expect(url.searchParams.get('captionType')).toBe('generic')
    expect(url.searchParams.get('captionText')).toBe('blue sky')
    expect(url.searchParams.get('search')).toBe('Cat')
    expect(url.searchParams.get('sort')).toBe('caption_desc')
  })

  it('pages through image ids itself, sending only the current page in bounded chunks', async () => {
    const ids = Array.from({ length: 1500 }, (_, index) => `nai_${String(index).padStart(64, '0')}`)
    const { backend, requests } = ownerStub((request) => {
      const asked = request.url.searchParams.get('ids')?.split(',') ?? []
      return {
        body: {
          items: asked.map((id) => [id, 1, null, '', []]),
          total: asked.length,
          categories: []
        }
      }
    })

    const page = await backend.loadThumbnailPage({
      sessionId: 'session',
      limit: 1000,
      offset: 400,
      imageIds: ids
    })

    expect(page.items.map((item) => item.imageId)).toEqual(ids.slice(400, 1400))
    expect(page).toMatchObject({ total: 1500, nextOffset: 1400 })
    const asked = requests.map((request) => request.url.searchParams.get('ids')?.split(',').length)
    expect(asked).toEqual([400, 400, 200])
    for (const path of innerPaths(requests)) expect(path.length).toBeLessThan(32 * 1024)
  })
})

describe('RemoteVaultBackend device credentials', () => {
  it('keeps a stored key when the store fails to write, for this connection', async () => {
    const vault = await hostVault({ pairing: true })
    const failing: DeviceCredentialStore = {
      get: async () => undefined,
      set: async () => {
        throw new Error('disk full')
      },
      delete: async () => undefined
    }
    const client = new RemoteVaultBackend(vault.address, { credentials: failing, retryDelayMs: 0 })

    await client.connect({ pairingCode: vault.store.pairingStatus().code })
    vault.restart()

    // The re-handshake uses the in-memory device key.
    await expect(client.loadCategories()).resolves.toEqual([])
    await client.closeVault()
  })
})
