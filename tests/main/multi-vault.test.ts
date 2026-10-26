import { mkdtemp, rm, symlink } from 'node:fs/promises'
import { createServer, type Server } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import { NativeStoreWorkerClient } from '../../src/main/naivault/backend/native-store-worker-client'
import { NaiVaultSessionService, type SessionBroadcast } from '../../src/main/naivault/session'
import {
  naivaultIpcChannels,
  type OpenVaultsState,
  type RemoteHost,
  type SessionLostEvent
} from '../../src/shared'

const tempDirs: string[] = []
const services: NaiVaultSessionService[] = []

async function tempDir(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-multi-'))
  tempDirs.push(dir)
  return dir
}

afterEach(async () => {
  while (services.length > 0) await services.pop()?.closeAllVaults()
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) await rm(dir, { recursive: true, force: true })
  }
})

interface Harness {
  service: NaiVaultSessionService
  /** Every backend the service asked for, in creation order. */
  backends: NativeVaultBackend[]
  /** Worker clients, keyed by the backend that created them. */
  workers: Map<NativeVaultBackend, NativeStoreWorkerClient>
  broadcasts: Array<{ channel: string; payload: OpenVaultsState | SessionLostEvent }>
  openStates: () => OpenVaultsState[]
}

/** A service over real native backends, one per vault, via the production DI seam. */
function createHarness(): Harness {
  const backends: NativeVaultBackend[] = []
  const workers = new Map<NativeVaultBackend, NativeStoreWorkerClient>()
  const broadcasts: Harness['broadcasts'] = []
  const broadcast: SessionBroadcast = (channel, payload) => broadcasts.push({ channel, payload })
  const service = new NaiVaultSessionService(
    () => {
      const backend: NativeVaultBackend = new NativeVaultBackend({
        createWorkerClient: (onFailure) => {
          const worker = new NativeStoreWorkerClient(onFailure)
          workers.set(backend, worker)
          return worker
        }
      })
      backends.push(backend)
      return backend
    },
    { broadcast }
  )
  services.push(service)
  const openStates = (): OpenVaultsState[] =>
    broadcasts.flatMap((entry) =>
      // SAFETY: the service only sends OpenVaultsState on this channel.
      entry.channel === naivaultIpcChannels.openVaultsChanged
        ? [entry.payload as OpenVaultsState]
        : []
    )
  return { service, backends, workers, broadcasts, openStates }
}

/** The vault id a hosted vault is listed under on its host, as the connect dialog finds it. */
async function hostedVaultId(
  service: { listRemoteVaults(request: { host: string }): Promise<RemoteHost> },
  host: string,
  fileName: string
): Promise<string> {
  const listed = await service.listRemoteVaults({ host })
  const vault = listed.vaults.find((candidate) => candidate.fileName === fileName)
  if (!vault) throw new Error(`${fileName} is not listed at ${host}`)
  return vault.vaultId
}

async function closedPort(): Promise<number> {
  const server: Server = createServer()
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve))
  // SAFETY: a listening TCP server always reports an AddressInfo with a port.
  const { port } = server.address() as { port: number }
  await new Promise<void>((resolve) => server.close(() => resolve()))
  return port
}

describe('several vaults open at once', () => {
  it('keeps two local vaults open with independent data and engines', async () => {
    const dir = await tempDir()
    const { service, backends } = createHarness()
    const first = await service.createVault({
      vaultPath: join(dir, 'first.naivl'),
      lockMode: 'open'
    })
    const second = await service.createVault({
      vaultPath: join(dir, 'second.naivl'),
      lockMode: 'password',
      password: 'pw'
    })

    expect(backends).toHaveLength(2)
    expect(first.displayName).toBe('first.naivl')
    expect(second.displayName).toBe('second.naivl')
    expect(service.getSession()?.id).toBe(second.id)

    await service.addCategory({ sessionId: first.id, title: 'only in first' })
    await service.insertImage({
      sessionId: second.id,
      imageId: 'second-image',
      metadataCommentJson: JSON.stringify({ prompt: 'second' }),
      imageType: 'image/png',
      image: new Uint8Array([1, 2, 3]),
      thumbnail: new Uint8Array([1])
    })

    // The background vault still answers; each sees only its own rows.
    await expect(service.loadCategories(first.id)).resolves.toMatchObject([
      { title: 'only in first' }
    ])
    await expect(service.loadCategories(second.id)).resolves.toEqual([])
    await expect(
      service.loadThumbnailPage({ sessionId: first.id, limit: 10 })
    ).resolves.toMatchObject({ total: 0 })
    await expect(
      service.loadThumbnailPage({ sessionId: second.id, limit: 10 })
    ).resolves.toMatchObject({ total: 1 })
  })

  it('switches the active vault and hands it to the most recent one when it closes', async () => {
    const dir = await tempDir()
    const { service, openStates } = createHarness()
    const a = await service.createVault({ vaultPath: join(dir, 'a.naivl'), lockMode: 'open' })
    const b = await service.createVault({ vaultPath: join(dir, 'b.naivl'), lockMode: 'open' })
    const c = await service.createVault({
      vaultPath: join(dir, 'c.naivl'),
      lockMode: 'open',
      activate: false
    })
    // Opened in the background: listed, usable, but not active.
    expect(service.getSession()?.id).toBe(b.id)
    await expect(service.loadCategories(c.id)).resolves.toEqual([])

    await expect(service.setActiveVault({ sessionId: a.id })).resolves.toMatchObject({
      activeSessionId: a.id,
      sessions: [{ id: a.id }, { id: b.id }, { id: c.id }]
    })
    expect(openStates().at(-1)?.activeSessionId).toBe(a.id)

    // Closing the active vault activates the one used most recently before it.
    await service.closeVault()
    expect(service.getSession()?.id).toBe(b.id)
    expect(openStates().at(-1)).toMatchObject({
      activeSessionId: b.id,
      sessions: [{ id: b.id }, { id: c.id }]
    })
    await expect(service.loadCategories(a.id)).rejects.toMatchObject({ code: 'closed_session' })

    // Closing a background vault leaves the active one alone.
    await service.closeVault({ sessionId: c.id })
    expect(service.listOpenVaults()).toEqual({
      sessions: [expect.objectContaining({ id: b.id })],
      activeSessionId: b.id
    })

    await service.closeVault({ sessionId: b.id })
    expect(service.listOpenVaults()).toEqual({ sessions: [], activeSessionId: null })
    expect(service.getSession()).toBeNull()
    await expect(service.setActiveVault({ sessionId: b.id })).rejects.toMatchObject({
      code: 'closed_session'
    })
  })

  it('returns the existing session instead of opening the same file twice', async () => {
    const dir = await tempDir()
    const { service, backends } = createHarness()
    const vaultPath = join(dir, 'same.naivl')
    const created = await service.createVault({ vaultPath, lockMode: 'open' })
    const other = await service.createVault({
      vaultPath: join(dir, 'other.naivl'),
      lockMode: 'open'
    })
    await symlink(vaultPath, join(dir, 'alias.naivl'))

    const again = await service.openVault({ vaultPath, activate: false })
    expect(again.id).toBe(created.id)
    expect(service.getSession()?.id).toBe(other.id)
    const viaAlias = await service.openVault({ vaultPath: join(dir, 'alias.naivl') })
    expect(viaAlias.id).toBe(created.id)
    expect(service.getSession()?.id).toBe(created.id)
    // Concurrent opens of one file still produce a single handle.
    const [left, right] = await Promise.all([
      service.openVault({ vaultPath }),
      service.openVault({ vaultPath })
    ])
    expect(left.id).toBe(created.id)
    expect(right.id).toBe(created.id)
    expect(backends).toHaveLength(2)
    expect(service.listOpenVaults().sessions).toHaveLength(2)
    await expect(service.createVault({ vaultPath, lockMode: 'open' })).rejects.toMatchObject({
      code: 'invalid_vault'
    })
  })

  it('creating over a closed vault replaces it with a fresh one, never an open one', async () => {
    const dir = await tempDir()
    const { service } = createHarness()
    const vaultPath = join(dir, 'replaced.naivl')
    const old = await service.createVault({ vaultPath, lockMode: 'open' })
    await service.addCategory({ sessionId: old.id, title: 'old category' })
    await service.insertImage({
      sessionId: old.id,
      imageId: 'old-image',
      metadataCommentJson: JSON.stringify({ prompt: 'old' }),
      imageType: 'image/png',
      image: new Uint8Array([1, 2, 3]),
      thumbnail: new Uint8Array([1])
    })

    // While it is open, the guard refuses and the vault keeps its data.
    await expect(
      service.createVault({ vaultPath, lockMode: 'password', password: 'new' })
    ).rejects.toMatchObject({ code: 'invalid_vault' })
    await expect(
      service.loadThumbnailPage({ sessionId: old.id, limit: 10 })
    ).resolves.toMatchObject({ total: 1 })

    // Closed, the save dialog's "Replace" yields an empty vault in its place.
    await service.closeVault({ sessionId: old.id })
    const fresh = await service.createVault({ vaultPath, lockMode: 'password', password: 'new' })
    expect(fresh).toMatchObject({ lockMode: 'password', schemaVersion: 3 })
    await expect(
      service.loadThumbnailPage({ sessionId: fresh.id, limit: 10 })
    ).resolves.toMatchObject({ total: 0 })
    await expect(service.loadCategories(fresh.id)).resolves.toEqual([])
    await service.closeAllVaults()

    await expect(service.openVault({ vaultPath })).rejects.toMatchObject({
      code: 'missing_password'
    })
    const reopened = await service.openVault({ vaultPath, password: 'new' })
    expect(reopened).toMatchObject({ needsMigration: false })
    await expect(
      service.loadThumbnailPage({ sessionId: reopened.id, limit: 10 })
    ).resolves.toMatchObject({ total: 0 })
  })

  it('a failed remote connect leaves the open vaults and the active one untouched', async () => {
    const dir = await tempDir()
    const { service } = createHarness()
    const local = await service.createVault({
      vaultPath: join(dir, 'local.naivl'),
      lockMode: 'open'
    })
    await service.addCategory({ sessionId: local.id, title: 'still here' })
    const before = service.listOpenVaults()

    await expect(
      service.connectRemoteVault({ host: `127.0.0.1:${await closedPort()}`, vaultId: 'gone' })
    ).rejects.toMatchObject({ code: 'unreachable_host' })

    expect(service.listOpenVaults()).toEqual(before)
    await expect(service.loadCategories(local.id)).resolves.toMatchObject([{ title: 'still here' }])
  })

  it('connects to a hosted vault alongside local ones, labelled from its /v1/info', async () => {
    const dir = await tempDir()
    const { service } = createHarness()
    const host = await service.createVault({
      vaultPath: join(dir, 'hosted.naivl'),
      lockMode: 'password',
      password: 'pw'
    })
    await service.addCategory({ sessionId: host.id, title: 'shared' })
    const server = await service.getVaultServer({ sessionId: host.id })
    if (!server.localAddress) throw new Error('Expected a loopback server')

    const vaultId = await hostedVaultId(service, server.localAddress, 'hosted.naivl')
    const remote = await service.connectRemoteVault({
      host: server.localAddress,
      vaultId,
      password: 'pw',
      displayName: 'scan label',
      activate: false
    })
    expect(remote).toMatchObject({
      source: 'remote',
      displayName: 'hosted.naivl',
      remoteComputerName: expect.any(String)
    })
    expect(service.getSession()?.id).toBe(host.id)
    await expect(service.loadCategories(remote.id)).resolves.toMatchObject([{ title: 'shared' }])
    // The same endpoint, spelled differently, is the same session.
    const again = await service.connectRemoteVault({
      host: `${server.localAddress}/`,
      vaultId,
      password: 'pw'
    })
    expect(again.id).toBe(remote.id)
    expect(service.getSession()?.id).toBe(remote.id)
  })

  it('verifies a remote password without opening a session', async () => {
    const dir = await tempDir()
    const { service } = createHarness()
    const host = await service.createVault({
      vaultPath: join(dir, 'verify.naivl'),
      lockMode: 'password',
      password: 'secret'
    })
    const { localAddress } = await service.getVaultServer({ sessionId: host.id })
    if (!localAddress) throw new Error('Expected a loopback server')
    const before = service.listOpenVaults()
    const vaultId = await hostedVaultId(service, localAddress, 'verify.naivl')

    await expect(
      service.verifyRemoteVault({ host: localAddress, vaultId, password: 'secret' })
    ).resolves.toMatchObject({
      endpoint: localAddress,
      vaultId,
      authRequired: true,
      authMode: 'password',
      mode: 'read',
      fileName: 'verify.naivl',
      computerName: expect.any(String)
    })
    await expect(
      service.verifyRemoteVault({ host: localAddress, vaultId, password: 'wrong' })
    ).rejects.toMatchObject({ code: 'wrong_password' })
    await expect(
      service.verifyRemoteVault({ host: `127.0.0.1:${await closedPort()}`, vaultId })
    ).rejects.toMatchObject({ code: 'unreachable_host' })
    expect(service.listOpenVaults()).toEqual(before)
  })

  it('pairs a device with the host code once, then logs it in by device key until removed', async () => {
    const dir = await tempDir()
    const { service } = createHarness()
    const host = await service.createVault({
      vaultPath: join(dir, 'paired.naivl'),
      lockMode: 'open'
    })
    const { localAddress } = await service.getVaultServer({ sessionId: host.id })
    if (!localAddress) throw new Error('Expected a loopback server')
    await expect(service.getPairingStatus({ sessionId: host.id })).resolves.toMatchObject({
      required: false,
      available: true
    })

    const status = await service.setPairingRequired({ sessionId: host.id, required: true })
    expect(status).toMatchObject({ required: true, available: true })
    const code = status.code ?? (await service.getPairingStatus()).code
    if (!code) throw new Error('Expected a pairing code while the server runs')
    expect(code).toMatch(/^\d{6}$/)
    const vaultId = await hostedVaultId(service, localAddress, 'paired.naivl')

    await expect(service.verifyRemoteVault({ host: localAddress, vaultId })).rejects.toMatchObject({
      code: 'pairing_required'
    })
    await expect(
      service.verifyRemoteVault({
        host: localAddress,
        vaultId,
        pairingCode: code === '000000' ? '111111' : '000000'
      })
    ).rejects.toMatchObject({ code: 'wrong_code' })
    // Five wrong tries rotate the code; one does not.
    await expect(
      service.verifyRemoteVault({ host: localAddress, vaultId, pairingCode: code })
    ).resolves.toMatchObject({ authMode: 'pairing', authRequired: false })
    // Codes are single use: the host shows a new one now.
    expect((await service.getPairingStatus({ sessionId: host.id })).code).not.toBe(code)
    const devices = await service.listPairedDevices({ sessionId: host.id })
    expect(devices).toEqual([
      expect.objectContaining({ id: expect.any(String), name: expect.any(String) })
    ])

    // The device key from pairing stands in for the code from now on.
    const remote = await service.connectRemoteVault({
      host: localAddress,
      vaultId,
      activate: false
    })
    expect(remote.source).toBe('remote')
    await expect(service.loadCategories(remote.id)).resolves.toEqual([])
    // Pairing is the host's business: a remote session cannot manage it.
    await expect(service.getPairingStatus({ sessionId: remote.id })).rejects.toMatchObject({
      code: 'not_implemented'
    })

    await expect(
      service.removePairedDevice({ sessionId: host.id, deviceId: devices[0].id })
    ).resolves.toEqual({ removed: true })
    await expect(service.listPairedDevices({ sessionId: host.id })).resolves.toEqual([])
    await service.closeVault({ sessionId: remote.id })
    await expect(
      service.connectRemoteVault({ host: localAddress, vaultId, activate: false })
    ).rejects.toMatchObject({ code: 'pairing_required' })
    await expect(
      service.setPairingRequired({ sessionId: host.id, required: false })
    ).resolves.toMatchObject({ required: false })
  })

  it('an engine crash loses only its own vault', async () => {
    const dir = await tempDir()
    const { service, backends, workers, broadcasts } = createHarness()
    const doomed = await service.createVault({
      vaultPath: join(dir, 'doomed.naivl'),
      lockMode: 'open'
    })
    const survivor = await service.createVault({
      vaultPath: join(dir, 'survivor.naivl'),
      lockMode: 'open',
      activate: false
    })
    await service.addCategory({ sessionId: survivor.id, title: 'survives' })

    await workers.get(backends[0])?.terminate()

    await vi.waitFor(() =>
      expect(broadcasts).toContainEqual({
        channel: naivaultIpcChannels.sessionLost,
        payload: { sessionId: doomed.id, reason: expect.any(String) }
      })
    )
    expect(service.listOpenVaults()).toEqual({
      sessions: [expect.objectContaining({ id: survivor.id })],
      activeSessionId: survivor.id
    })
    await expect(service.loadCategories(survivor.id)).resolves.toMatchObject([
      { title: 'survives' }
    ])
    await expect(service.loadCategories(doomed.id)).rejects.toMatchObject({
      code: 'closed_session'
    })
    // The lost vault reopens on a fresh engine.
    const reopened = await service.openVault({ vaultPath: join(dir, 'doomed.naivl') })
    expect(reopened.id).not.toBe(doomed.id)
    expect(backends).toHaveLength(3)
  })

  it('locks and unlocks hosted vaults one at a time', async () => {
    const dir = await tempDir()
    const { service } = createHarness()
    const a = await service.createVault({
      vaultPath: join(dir, 'lock-a.naivl'),
      lockMode: 'password',
      password: 'a-pw'
    })
    const b = await service.createVault({
      vaultPath: join(dir, 'lock-b.naivl'),
      lockMode: 'password',
      password: 'b-pw'
    })

    await service.lockVaultServer({ sessionId: b.id })
    expect(service.getSession()?.id).toBe(a.id)
    expect(service.listOpenVaults().sessions).toEqual([
      expect.not.objectContaining({ locked: true }),
      expect.objectContaining({ id: b.id, locked: true })
    ])
    await expect(service.loadCategories(b.id)).rejects.toMatchObject({ code: 'closed_session' })
    await expect(service.setActiveVault({ sessionId: b.id })).rejects.toMatchObject({
      code: 'closed_session'
    })
    // The locked vault still serves: its status stays reachable by id.
    await expect(service.getVaultServer({ sessionId: b.id })).resolves.toMatchObject({
      state: 'running'
    })
    await expect(service.loadCategories(a.id)).resolves.toEqual([])

    await service.lockVaultServer({ sessionId: a.id })
    expect(service.getSession()).toBeNull()
    expect(service.listOpenVaults().activeSessionId).toBeNull()
    await expect(service.unlockVaultServer({ password: 'a-pw' })).rejects.toMatchObject({
      code: 'closed_session'
    })
    await expect(
      service.unlockVaultServer({ sessionId: a.id, password: 'b-pw' })
    ).rejects.toMatchObject({ code: 'wrong_password' })

    await expect(
      service.unlockVaultServer({ sessionId: a.id, password: 'a-pw' })
    ).resolves.toMatchObject({ id: a.id })
    expect(service.getSession()?.id).toBe(a.id)
    // With one locked vault left, the password alone is enough, and reopening
    // its file unlocks it rather than opening a second handle.
    await expect(
      service.openVault({ vaultPath: join(dir, 'lock-b.naivl'), password: 'b-pw' })
    ).resolves.toMatchObject({ id: b.id })
    expect(service.getSession()?.id).toBe(b.id)
    expect(service.listOpenVaults().sessions.some((session) => session.locked)).toBe(false)
  })

  it('announces every change to the set of open vaults', async () => {
    const dir = await tempDir()
    const { service, openStates } = createHarness()
    const a = await service.createVault({
      vaultPath: join(dir, 'events-a.naivl'),
      lockMode: 'open'
    })
    const b = await service.createVault({
      vaultPath: join(dir, 'events-b.naivl'),
      lockMode: 'open'
    })
    await service.setActiveVault({ sessionId: a.id })
    await service.closeVault({ sessionId: a.id })
    await service.closeAllVaults()

    expect(openStates().map((state) => [state.activeSessionId, state.sessions.length])).toEqual([
      [a.id, 1],
      [b.id, 2],
      [a.id, 2],
      [b.id, 1],
      [null, 0]
    ])
  })
})
