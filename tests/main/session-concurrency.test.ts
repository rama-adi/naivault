import { beforeEach, describe, expect, it, vi } from 'vitest'
import { PlaceholderVaultBackend, type VaultBackend } from '../../src/main/naivault/backend'
import { NaiVaultSessionService } from '../../src/main/naivault/session'
import type {
  OpenVaultRequest,
  StartVaultServerRequest,
  VaultServerInfo,
  VaultSession
} from '../../src/shared'

// A failed engine shutdown is logged; keep test output quiet and observable.
let warn = vi.spyOn(console, 'warn')

beforeEach(() => {
  warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
})

interface Deferred {
  promise: Promise<void>
  resolve: () => void
}

function deferred(): Deferred {
  let resolve = (): void => undefined
  const promise = new Promise<void>((settle) => {
    resolve = settle
  })
  return { promise, resolve }
}

const runningServer: VaultServerInfo = {
  state: 'running',
  port: 40_001,
  localAddress: 'http://127.0.0.1:40001',
  networkAddresses: [],
  lanEnabled: true,
  requiresPassword: true,
  defaultAccess: 'read',
  itemRules: [],
  protocolVersion: 1
}

/**
 * A scriptable in-memory backend for one vault. `maintenance` stands in for a
 * running compression: while it is pending the server reports stopped, and
 * closing waits for it, exactly like NativeVaultBackend.
 */
class FakeVaultBackend extends PlaceholderVaultBackend {
  static created: FakeVaultBackend[] = []
  readonly calls: string[] = []
  maintenance: Promise<void> | null = null
  /** Held open by tests to simulate a slow status probe (e.g. of another vault's port). */
  statusGate: Promise<void> | null = null
  closeError: Error | null = null
  lanEnabled = true
  password = 'pw'

  constructor() {
    super()
    FakeVaultBackend.created.push(this)
  }

  override async openVault(request: OpenVaultRequest): Promise<VaultSession> {
    this.calls.push('openVault')
    return {
      id: `session-${FakeVaultBackend.created.length}`,
      vaultPath: request.vaultPath,
      lockMode: 'password',
      openedAt: '2026-10-01T00:00:00.000Z'
    }
  }

  override async closeVault(): Promise<void> {
    await this.whenIdle()
    this.calls.push('closeVault')
    if (this.closeError) throw this.closeError
  }

  async whenIdle(): Promise<void> {
    await this.maintenance
  }

  /** Starts a maintenance run; the returned function finishes it. */
  beginMaintenance(): () => void {
    const run = deferred()
    this.maintenance = run.promise.then(() => {
      this.maintenance = null
    })
    return run.resolve
  }

  override async loadCategories(): Promise<[]> {
    return []
  }

  async getVaultServer(): Promise<VaultServerInfo> {
    await this.statusGate
    if (this.maintenance) return { ...runningServer, state: 'stopped', lanEnabled: false }
    return { ...runningServer, lanEnabled: this.lanEnabled }
  }

  async startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo> {
    this.calls.push(`startVaultServer:${request.preferredPort ?? 'any'}`)
    this.lanEnabled = true
    return runningServer
  }

  async stopVaultServer(): Promise<VaultServerInfo> {
    this.calls.push('stopVaultServer')
    this.lanEnabled = false
    return { ...runningServer, lanEnabled: false }
  }

  async validateHostedVaultPassword(password?: string): Promise<boolean> {
    return password === this.password
  }
}

function createService(): NaiVaultSessionService {
  FakeVaultBackend.created = []
  return new NaiVaultSessionService((): VaultBackend => new FakeVaultBackend())
}

function backendAt(index: number): FakeVaultBackend {
  const backend = FakeVaultBackend.created[index]
  if (!backend) throw new Error(`No backend #${index}`)
  return backend
}

/** Lets queued promise callbacks run. */
async function flush(): Promise<void> {
  for (let turn = 0; turn < 10; turn += 1) await Promise.resolve()
}

describe('session service concurrency', () => {
  it('closing a vault mid-maintenance does not stall other vaults; only its reopen waits', async () => {
    const service = createService()
    const a = await service.openVault({ vaultPath: '/tmp/busy.naivl', password: 'pw' })
    const compression = backendAt(0).beginMaintenance()

    // The close returns at once: the vault is gone, its engine winds down later.
    await expect(service.closeVault({ sessionId: a.id })).resolves.toEqual({ closed: true })
    expect(service.listOpenVaults().sessions).toEqual([])
    await expect(service.loadCategories(a.id)).rejects.toMatchObject({ code: 'closed_session' })

    // Other vaults open, lock and unlock while that shutdown waits.
    const b = await service.openVault({ vaultPath: '/tmp/other.naivl', password: 'pw' })
    await service.lockVaultServer({ sessionId: b.id })
    await expect(service.unlockVaultServer({ password: 'pw' })).resolves.toMatchObject({
      id: b.id
    })

    // Reopening the busy file waits for its release: never two handles on one file.
    let reopened = false
    const reopen = service
      .openVault({ vaultPath: '/tmp/busy.naivl', password: 'pw' })
      .then((session) => {
        reopened = true
        return session
      })
    let allClosed = false
    await flush()
    expect(reopened).toBe(false)
    expect(backendAt(0).calls).not.toContain('closeVault')

    compression()
    const session = await reopen
    expect(session.id).not.toBe(a.id)
    expect(backendAt(0).calls).toContain('closeVault')
    expect(FakeVaultBackend.created).toHaveLength(3)

    // closeAllVaults resolves only once every engine has shut down.
    const lateCompression = backendAt(2).beginMaintenance()
    const closeAll = service.closeAllVaults().then(() => {
      allClosed = true
    })
    await flush()
    expect(service.listOpenVaults().sessions).toEqual([])
    expect(allClosed).toBe(false)
    lateCompression()
    await closeAll
    expect(backendAt(2).calls).toContain('closeVault')
  })

  it('a close whose engine shutdown fails still resolves; the vault is gone', async () => {
    const service = createService()
    const a = await service.openVault({ vaultPath: '/tmp/flaky.naivl', password: 'pw' })
    backendAt(0).closeError = new Error('disk vanished')

    await expect(service.closeVault({ sessionId: a.id })).resolves.toEqual({ closed: true })
    await expect(service.closeAllVaults()).resolves.toEqual({ closed: true })
    expect(service.listOpenVaults().sessions).toEqual([])
    expect(warn).toHaveBeenCalled()
  })

  it('a lock queued behind a LAN start runs after it, so the start cannot re-share a locked vault', async () => {
    const service = createService()
    const a = await service.openVault({ vaultPath: '/tmp/host-a.naivl', password: 'pw' })
    await service.openVault({ vaultPath: '/tmp/host-b.naivl', password: 'pw', activate: false })
    // The start's port check probes the other vault's server; hold it there.
    const probe = deferred()
    backendAt(1).statusGate = probe.promise

    const start = service.startVaultServer({ sessionId: a.id, preferredPort: 47_474 })
    const lock = service.lockVaultServer({ sessionId: a.id })
    await flush()
    expect(backendAt(0).calls).not.toContain('stopVaultServer')

    probe.resolve()
    await start
    await lock
    expect(backendAt(0).calls.filter((call) => call !== 'openVault')).toEqual([
      'startVaultServer:47474',
      'stopVaultServer'
    ])
    expect(service.listOpenVaults().sessions[0]).toMatchObject({ id: a.id, locked: true })
  })

  it('server changes queued behind a lock are refused once the vault is locked', async () => {
    const service = createService()
    const a = await service.openVault({ vaultPath: '/tmp/host.naivl', password: 'pw' })
    const compression = backendAt(0).beginMaintenance()

    const lock = service.lockVaultServer({ sessionId: a.id })
    const start = service.startVaultServer({ sessionId: a.id })
    const access = service.updateVaultServerAccess({
      sessionId: a.id,
      defaultAccess: 'write',
      itemRules: []
    })
    compression()
    await lock
    await expect(start).rejects.toMatchObject({ code: 'closed_session' })
    await expect(access).rejects.toMatchObject({ code: 'closed_session' })
    expect(backendAt(0).calls).not.toContain('startVaultServer:any')
  })

  it("a lock during the vault's maintenance waits for it without blocking other vaults", async () => {
    const service = createService()
    const a = await service.openVault({ vaultPath: '/tmp/compressing.naivl', password: 'pw' })
    const compression = backendAt(0).beginMaintenance()

    let locked = false
    const lock = service.lockVaultServer({ sessionId: a.id }).then(() => {
      locked = true
    })
    // Another vault opens and closes meanwhile.
    const b = await service.openVault({ vaultPath: '/tmp/free.naivl', password: 'pw' })
    await service.closeVault({ sessionId: b.id })
    expect(locked).toBe(false)

    compression()
    await lock
    expect(service.listOpenVaults().sessions).toEqual([
      expect.objectContaining({ id: a.id, locked: true })
    ])
  })

  it('reopening a locked password vault asks for the password and honours activate', async () => {
    const service = createService()
    const hosted = await service.openVault({ vaultPath: '/tmp/locked.naivl', password: 'pw' })
    await service.lockVaultServer({ sessionId: hosted.id })
    const other = await service.openVault({ vaultPath: '/tmp/active.naivl', password: 'pw' })

    await expect(service.openVault({ vaultPath: '/tmp/locked.naivl' })).rejects.toMatchObject({
      code: 'missing_password'
    })
    await expect(service.unlockVaultServer({ sessionId: hosted.id })).rejects.toMatchObject({
      code: 'missing_password'
    })
    await expect(
      service.openVault({ vaultPath: '/tmp/locked.naivl', password: 'nope' })
    ).rejects.toMatchObject({ code: 'wrong_password' })

    await expect(
      service.openVault({ vaultPath: '/tmp/locked.naivl', password: 'pw', activate: false })
    ).resolves.toMatchObject({ id: hosted.id })
    expect(service.listOpenVaults()).toEqual({
      sessions: [
        expect.not.objectContaining({ locked: true }),
        expect.objectContaining({ id: other.id })
      ],
      activeSessionId: other.id
    })
    // The LAN server that was on before the lock comes back.
    expect(backendAt(0).calls.at(-1)).toBe(`startVaultServer:${runningServer.port}`)
  })
})
