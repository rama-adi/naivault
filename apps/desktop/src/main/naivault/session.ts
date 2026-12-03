import { realpath } from 'node:fs/promises'
import { basename, dirname, join, resolve } from 'node:path'
import {
  createNaiVaultError,
  normalizeNaiVaultError,
  type NaiVaultErrorCode,
  type NaiVaultSerializedError
} from '../../shared/errors'
import { orderByReachability, rankLanAddresses } from './lan-addresses'
import type { WebContents } from 'electron'
import { naivaultIpcChannels } from '../../shared/types/ipc'
import type {
  OpenVaultsChangedEvent,
  SessionLostEvent,
  VaultChangedEvent
} from '../../shared/types'
import type {
  ImageCaptionsRequest,
  TagImageIdsRequest,
  ThumbnailCaption,
  Category,
  CloseVaultRequest,
  CloseVaultResponse,
  CompressVaultRequest,
  CompressVaultResponse,
  CompressionProgressEvent,
  CreateVaultRequest,
  FullImage,
  FullImageRequest,
  GetVaultCompressionRequest,
  GetVaultServerRequest,
  ImageMetadataRequest,
  InsertImageRequest,
  InsertImageResponse,
  ImportPreview,
  ImportPreviewRequest,
  ImportImageFileRequest,
  ImportImageFileResponse,
  MigrateVaultSchemaRequest,
  MigrateVaultSchemaResponse,
  MigrationProgressEvent,
  NovelAIMetadata,
  OpenVaultRequest,
  OpenVaultsState,
  RebuildTagsRequest,
  RebuildTagsResponse,
  SetActiveVaultRequest,
  TagRebuildProgressEvent,
  TagSummary,
  AddCategoryRequest,
  AddCategoryResponse,
  DeleteCategoryRequest,
  DeleteCategoryResponse,
  DeleteImageRequest,
  DeleteImageResponse,
  AssignCategoryRequest,
  AssignCategoryResponse,
  ThumbnailPage,
  ThumbnailPageRequest,
  ThumbnailImage,
  ThumbnailRequest,
  VaultCompressionConfig,
  VaultSession,
  LockVaultServerRequest,
  StartVaultServerRequest,
  StopVaultServerRequest,
  UnlockVaultServerRequest,
  UpdateVaultServerAccessRequest,
  VaultServerInfo,
  ConnectRemoteVaultRequest,
  ScanRemoteVaultsRequest,
  ListRemoteVaultsRequest,
  RemoteHost,
  GetPairingStatusRequest,
  ListPairedDevicesRequest,
  PairedDevice,
  PairingStatus,
  RemovePairedDeviceRequest,
  RemovePairedDeviceResponse,
  SetPairingRequiredRequest,
  VerifyRemoteVaultRequest,
  VerifyRemoteVaultResponse
} from '../../shared/types'
import type { VaultBackend } from './backend'
import {
  RemoteVaultBackend,
  normalizeRemoteEndpoint,
  type RemoteHostInfo,
  type RemoteLogin,
  type RemoteVaultTransportOptions
} from './backend/remote-vault-backend'
import { createMemoryDeviceCredentialStore, type DeviceCredentialStore } from './device-credentials'
import { previewImportFile, readImportImageForInsert } from './import-support'
import { isString, parseLabel } from './untrusted'

/** The part of a remote backend the service drives beyond the shared VaultBackend surface. */
export interface RemoteSessionBackend extends VaultBackend {
  connect(login?: RemoteLogin): Promise<VaultSession>
  verify(login?: RemoteLogin): Promise<VerifyRemoteVaultResponse>
  /** The vaults the host shares, without logging in to any. */
  describeHost(): Promise<RemoteHostInfo>
}

/** A client of the vault `vaultId` at `endpoint`; without an id, for listing the host's vaults. */
export type RemoteBackendFactory = (
  endpoint: string,
  transport?: RemoteVaultTransportOptions,
  vaultId?: string
) => RemoteSessionBackend

export type SessionBroadcast = (
  channel: string,
  payload: OpenVaultsChangedEvent | SessionLostEvent
) => void

export interface NaiVaultSessionServiceOptions {
  /** Builds the backend for each remote session and password check; tests swap in fakes. */
  createRemoteBackend?: RemoteBackendFactory
  /**
   * Delivers `openVaultsChanged` and `sessionLost` to every window. Without it
   * they reach only the renderers watching vault changes.
   */
  broadcast?: SessionBroadcast
  /**
   * Device keys this app received by pairing with remote vaults, keyed by
   * vault. Main-process only: the renderer never sees them. Production passes
   * a safeStorage-backed file store; without one, keys last until quit.
   * Ignored when `createRemoteBackend` is given.
   */
  deviceCredentials?: DeviceCredentialStore
}

/** A password check must answer quickly; the connect dialog waits on it. */
const VERIFY_TRANSPORT: RemoteVaultTransportOptions = { requestTimeoutMs: 8_000, readAttempts: 1 }

/** Change-feed failures that retrying cannot fix (no feed, revoked access). */
const PERMANENT_FEED_ERRORS = new Set<NaiVaultErrorCode>([
  'invalid_vault',
  'not_implemented',
  'wrong_password',
  'access_denied',
  // The host turned pairing on, or removed this device: only a new code helps.
  'pairing_required',
  'wrong_code'
])

/** Pairing codes are six digits; anything else cannot match, so it never reaches the host. */
const PAIRING_CODE = /^\d{6}$/

function liveRemoteBackendFactory(credentials: DeviceCredentialStore): RemoteBackendFactory {
  return (endpoint, transport, vaultId) =>
    new RemoteVaultBackend(endpoint, { ...transport, vaultId, credentials })
}

interface ChangePump {
  stopped: boolean
}

/** Tail of a serial queue; see {@link enqueue}. */
interface OperationQueue {
  tail: Promise<void>
}

/** An open of a path that is already open: either its session, or it is locked and needs unlocking. */
type OpenOutcome =
  { kind: 'opened'; session: VaultSession } | { kind: 'unlock'; entry: SessionEntry }

/** A close of the same vault started while an open waited for the queue; wait again. */
const RELEASE_PENDING = Symbol('release pending')

/** One open vault: its own backend (worker thread + loopback server, or remote client). */
interface SessionEntry {
  session: VaultSession
  backend: VaultBackend
  /** Resolved vault path or normalized endpoint; opening the same one again reuses this entry. */
  identity: string
  /** "Lock this app" on a hosted vault: still open and serving, but unusable from this UI. */
  locked: boolean
  /** LAN server settings to restore when a locked hosted vault is unlocked again. */
  lanBeforeLock: Pick<VaultServerInfo, 'defaultAccess' | 'itemRules'> | null
  pump: ChangePump | null
  /** Activation order; the most recently active unlocked vault takes over when the active one goes. */
  lastActiveAt: number
  detachSessionLost: (() => void) | undefined
  /** Serializes this vault's server changes, lock and unlock. Other vaults never wait on it. */
  operations: OperationQueue
}

/**
 * Every vault open in this process. Each vault gets its own backend, so data
 * calls for different vaults never share a worker, a loopback server or a
 * queue, and an engine crash only takes down the vault it belonged to.
 * Exactly one unlocked vault (or none) is active: the one the UI shows and
 * NovelAI captures import into.
 */
export class NaiVaultSessionService {
  private readonly entries = new Map<string, SessionEntry>()
  private activeSessionId: string | null = null
  private activationClock = 0
  private readonly createRemoteBackend: RemoteBackendFactory
  private readonly broadcast: SessionBroadcast
  /** Lazily created native backend that only runs LAN scans; it never opens a vault. */
  private scanner: VaultBackend | null = null
  /** Renderers that asked to hear about vault mutations. */
  private changeTargets = new Set<WebContents>()
  /**
   * The session lifecycle queue. Opens, creates, connects and closes are
   * serialized so overlapping calls (a double click, a recent-vault click
   * racing the open dialog) cannot both register the same vault or race a
   * close. Only registry changes run in it: engine shutdowns, maintenance
   * waits and lock/unlock happen outside, so one vault's slow work never
   * stalls another's open. Data calls never go through it.
   */
  private readonly lifecycle: OperationQueue = { tail: Promise.resolve() }
  /** Backends of closed vaults still shutting down, by vault identity. */
  private readonly pendingReleases = new Map<string, Promise<void>>()

  constructor(
    private readonly createLocalBackend: () => VaultBackend,
    options: NaiVaultSessionServiceOptions = {}
  ) {
    this.createRemoteBackend =
      options.createRemoteBackend ??
      liveRemoteBackendFactory(options.deviceCredentials ?? createMemoryDeviceCredentialStore())
    this.broadcast =
      options.broadcast ?? ((channel, payload) => this.sendToWatchers(channel, payload))
  }

  /**
   * A vault died without being closed (engine crash). Forget only that
   * session, tell renderers so they leave it instead of failing every later
   * action with "session ended", and hand the active slot to another vault.
   */
  private handleSessionLost(entry: SessionEntry, reason: string): void {
    if (this.entries.get(entry.session.id) !== entry) return
    this.forget(entry)
    this.trackRelease(entry)
    const event: SessionLostEvent = { sessionId: entry.session.id, reason }
    this.broadcast(naivaultIpcChannels.sessionLost, event)
    this.emitOpenVaults()
  }

  /**
   * Registers a renderer for `vaultChanged` pushes. Pumps only run while at
   * least one target is subscribed, so idle apps hold no connections.
   */
  watchVaultChanges(target: WebContents): void {
    this.changeTargets.add(target)
    target.once('destroyed', () => {
      this.changeTargets.delete(target)
    })
    for (const entry of this.entries.values()) this.ensureChangePump(entry)
  }

  unwatchVaultChanges(target: WebContents): void {
    this.changeTargets.delete(target)
  }

  private sendToWatchers(
    channel: string,
    payload: VaultChangedEvent | SessionLostEvent | OpenVaultsChangedEvent
  ): void {
    for (const target of this.changeTargets) {
      if (target.isDestroyed()) continue
      target.send(channel, payload)
    }
  }

  private broadcastChange(sessionId: string): void {
    const event: VaultChangedEvent = { sessionId }
    this.sendToWatchers(naivaultIpcChannels.vaultChanged, event)
  }

  /**
   * Keeps one long-poll loop per open, unlocked vault. Both directions flow
   * through it: the host app and remote clients all write over the hosted
   * server's HTTP routes, and every committed write bumps its cursor (seen
   * via the host's loopback client). Remote sessions poll their host directly.
   * Each vault has its own server, so the loops never contend.
   */
  private ensureChangePump(entry: SessionEntry): void {
    if (entry.pump || entry.locked || !this.changeTargets.size) return
    const backend = entry.backend
    if (!backend.waitForChanges) return
    const pump: ChangePump = { stopped: false }
    entry.pump = pump
    const sessionId = entry.session.id
    const live = (): boolean =>
      !pump.stopped && this.entries.get(sessionId) === entry && !entry.locked
    void (async () => {
      let cursor: number | undefined
      let failures = 0
      while (live()) {
        try {
          // First iteration establishes the baseline cursor without firing;
          // later iterations block server-side until something mutates.
          const update = await backend.waitForChanges?.(cursor)
          if (!update || !live()) break
          // After an outage (server restarted for LAN, host blipped) the new
          // baseline cannot tell what was missed, so report a change.
          const recovered = cursor === undefined && failures > 0
          failures = 0
          cursor = update.cursor
          if (update.changed || recovered) this.broadcastChange(sessionId)
        } catch (error) {
          // The server restarts when LAN sharing toggles, and remote hosts
          // blip; retry with backoff for as long as the session stays open.
          // A server that refuses the feed outright will not start serving it.
          // SAFETY: backends reject with NaiVault envelopes or Errors.
          const { code } = normalizeNaiVaultError(error as NaiVaultSerializedError | Error)
          if (PERMANENT_FEED_ERRORS.has(code)) break
          failures += 1
          cursor = undefined
          await delay(Math.min(5_000, 250 * 2 ** Math.min(failures, 5)))
        }
      }
      if (entry.pump === pump) entry.pump = null
    })()
  }

  private stopChangePump(entry: SessionEntry): void {
    if (entry.pump) entry.pump.stopped = true
    entry.pump = null
  }

  private runLifecycle<T>(operation: () => Promise<T>): Promise<T> {
    return enqueue(this.lifecycle, operation)
  }

  createVault(request: CreateVaultRequest): Promise<VaultSession> {
    return this.runForIdentity(
      () => localIdentity(requireVaultPath(request?.vaultPath)),
      (identity) => this.performCreateVault(request, identity)
    )
  }

  private async performCreateVault(
    request: CreateVaultRequest,
    identity: string
  ): Promise<VaultSession> {
    // Creating over a vault that is open here would replace a live vault file.
    if (this.findByIdentity(identity)) {
      throw createNaiVaultError('invalid_vault', 'That vault is already open in NaiVault.')
    }
    const backend = this.createLocalBackend()
    const session = await this.openWith(backend, () => backend.createVault(request))
    return this.register(
      { ...session, displayName: session.displayName ?? basename(session.vaultPath) },
      backend,
      identity,
      request.activate !== false
    )
  }

  async openVault(request: OpenVaultRequest): Promise<VaultSession> {
    const outcome = await this.runForIdentity(
      () => localIdentity(requireVaultPath(request?.vaultPath)),
      (identity) => this.performOpenVault(request, identity, request.activate !== false)
    )
    if (outcome.kind === 'opened') return outcome.session
    // Reopening a locked hosted vault unlocks it. That runs on the vault's own
    // queue, after the lifecycle slot is released, since it can wait behind
    // that vault's maintenance.
    const { entry } = outcome
    return this.runOnEntry(entry, () =>
      this.performUnlock(entry, request.password, request.activate !== false)
    )
  }

  private async performOpenVault(
    request: OpenVaultRequest,
    identity: string,
    activate: boolean
  ): Promise<OpenOutcome> {
    const existing = this.findByIdentity(identity)
    // One file, one vault handle: reopening an open vault returns its session.
    if (existing) {
      if (existing.locked) return { kind: 'unlock', entry: existing }
      return { kind: 'opened', session: this.reuse(existing, activate) }
    }
    const backend = this.createLocalBackend()
    const session = await this.openWith(backend, () => backend.openVault(request))
    let sessionIdentity = identity
    if (resolve(session.vaultPath) !== resolve(request.vaultPath)) {
      // A legacy .naivl upgraded before opens as its .nvlhd, which is the
      // vault's identity from now on.
      sessionIdentity = await localIdentity(session.vaultPath)
      const upgraded = this.findByIdentity(sessionIdentity)
      if (upgraded) {
        await disposeBackend(backend).catch(() => undefined)
        if (upgraded.locked) return { kind: 'unlock', entry: upgraded }
        return { kind: 'opened', session: this.reuse(upgraded, activate) }
      }
    }
    return {
      kind: 'opened',
      session: this.register(
        { ...session, displayName: session.displayName ?? basename(session.vaultPath) },
        backend,
        sessionIdentity,
        activate
      )
    }
  }

  connectRemoteVault(request: ConnectRemoteVaultRequest): Promise<VaultSession> {
    return this.runForIdentity(
      async () => remoteIdentity(normalizeRemoteEndpoint(request?.host), requireVaultId(request)),
      (identity) => this.performConnectRemoteVault(request, identity)
    )
  }

  private async performConnectRemoteVault(
    request: ConnectRemoteVaultRequest,
    identity: string
  ): Promise<VaultSession> {
    const endpoint = normalizeRemoteEndpoint(request.host)
    const existing = this.findByIdentity(identity)
    if (existing) return this.reuse(existing, request.activate !== false)
    const login = remoteLogin(request)
    // A failed connect leaves every open vault exactly as it was.
    const remote = this.createRemoteBackend(endpoint, undefined, requireVaultId(request))
    const session = await this.openWith(remote, () => remote.connect(login))
    return this.register(
      {
        ...session,
        displayName:
          session.displayName ?? parseLabel(request.displayName) ?? new URL(endpoint).host,
        remoteComputerName: session.remoteComputerName ?? parseLabel(request.computerName)
      },
      remote,
      identity,
      request.activate !== false
    )
  }

  /**
   * Checks a remote vault's password without opening a session or touching
   * open ones. With a pairing code it also pairs this device, so a later
   * connect logs in with the stored device key and needs no code.
   */
  async verifyRemoteVault(request: VerifyRemoteVaultRequest): Promise<VerifyRemoteVaultResponse> {
    const endpoint = normalizeRemoteEndpoint(request?.host)
    const login = remoteLogin(request)
    return this.createRemoteBackend(endpoint, VERIFY_TRANSPORT, requireVaultId(request)).verify(
      login
    )
  }

  /** The vaults the host at an address shares, without logging in to any. */
  async listRemoteVaults(request: ListRemoteVaultsRequest): Promise<RemoteHost> {
    const endpoint = normalizeRemoteEndpoint(request?.host)
    const host = await this.createRemoteBackend(endpoint, VERIFY_TRANSPORT).describeHost()
    return remoteHost([endpoint], host)
  }

  /**
   * Closes one vault; omitted means the active one. It is gone from the
   * registry (and every data call on it rejects) as soon as this resolves;
   * its engine shuts down in the background, after any maintenance it is
   * running, so the close never stalls other vaults' lifecycle calls.
   * Locked hosted vaults can be closed by id, which also stops their LAN server.
   */
  closeVault(request: CloseVaultRequest = {}): Promise<CloseVaultResponse> {
    return this.runLifecycle(async () => {
      const sessionId = request?.sessionId ?? this.activeSessionId ?? undefined
      const entry = sessionId === undefined ? undefined : this.entries.get(sessionId)
      if (!entry) throw createNaiVaultError('closed_session')
      this.closeEntry(entry)
      return { closed: true as const }
    })
  }

  /**
   * Closes every open vault, including locked hosted ones, and resolves once
   * all their engines (and any earlier closes still shutting down) have
   * released their files and ports. Used on quit.
   */
  async closeAllVaults(): Promise<CloseVaultResponse> {
    await this.runLifecycle(async () => {
      // Deleting the current key while iterating a Map is safe.
      for (const entry of this.entries.values()) this.closeEntry(entry)
    })
    await Promise.all(this.pendingReleases.values())
    return { closed: true }
  }

  private closeEntry(entry: SessionEntry): void {
    if (this.entries.get(entry.session.id) !== entry) return
    this.forget(entry)
    this.emitOpenVaults()
    this.trackRelease(entry)
  }

  /**
   * Shuts a forgotten vault's backend down in the background. A reopen of the
   * same file or endpoint waits for it (never two handles on one vault file);
   * nothing else does.
   */
  private trackRelease(entry: SessionEntry): void {
    const { identity } = entry
    const previous = this.pendingReleases.get(identity)
    const release = Promise.all([
      previous,
      this.releaseBackend(entry).catch((error: Error) => {
        // The vault is already gone from the app; a failed shutdown only
        // matters for diagnostics, and process exit reclaims the rest.
        console.warn(`NaiVault: closing ${identity} did not finish cleanly`, error)
      })
    ]).then(() => undefined)
    this.pendingReleases.set(identity, release)
    void release.then(() => {
      if (this.pendingReleases.get(identity) === release) this.pendingReleases.delete(identity)
    })
  }

  /**
   * Runs an open/create/connect in the lifecycle queue, in call order. If a
   * close of the same vault is still shutting down, it leaves the queue,
   * waits for that release outside it (so other vaults' opens go ahead), and
   * queues again.
   */
  private async runForIdentity<T>(
    resolveIdentity: () => Promise<string>,
    operation: (identity: string) => Promise<T>
  ): Promise<T> {
    for (;;) {
      let identity = ''
      const outcome = await this.runLifecycle(async () => {
        identity = await resolveIdentity()
        return this.pendingReleases.has(identity) ? RELEASE_PENDING : operation(identity)
      })
      if (outcome !== RELEASE_PENDING) return outcome
      await this.pendingReleases.get(identity)
    }
  }

  private runOnEntry<T>(entry: SessionEntry, operation: () => Promise<T>): Promise<T> {
    return enqueue(entry.operations, operation)
  }

  /** Re-checked right before touching the backend: the vault may have closed or locked while queued. */
  private assertUsable(entry: SessionEntry): void {
    if (this.entries.get(entry.session.id) !== entry || entry.locked) {
      throw createNaiVaultError('closed_session')
    }
  }

  /** The active vault, or null when no unlocked vault is open. */
  getSession(): VaultSession | null {
    const entry = this.activeSessionId ? this.entries.get(this.activeSessionId) : undefined
    return entry ? { ...entry.session } : null
  }

  /** Any open, unlocked vault by id, active or not. */
  getOpenSession(sessionId: string | undefined): VaultSession | null {
    const entry = sessionId === undefined ? undefined : this.entries.get(sessionId)
    return entry && !entry.locked ? { ...entry.session } : null
  }

  /** Like getOpenSession, but rejects with `closed_session` for unknown or locked vaults. */
  requireOpenSession(sessionId: string | undefined): VaultSession {
    return { ...this.requireSession(sessionId).session }
  }

  listOpenVaults(): OpenVaultsState {
    return {
      sessions: [...this.entries.values()].map((entry) =>
        entry.locked ? { ...entry.session, locked: true } : { ...entry.session }
      ),
      activeSessionId: this.activeSessionId
    }
  }

  async setActiveVault(request: SetActiveVaultRequest): Promise<OpenVaultsState> {
    const entry = this.requireSession(request?.sessionId)
    if (this.activeSessionId !== entry.session.id) {
      this.activate(entry)
      this.emitOpenVaults()
    } else {
      entry.lastActiveAt = ++this.activationClock
    }
    return this.listOpenVaults()
  }

  async migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse> {
    const entry = this.requireSession(request?.sessionId)
    const response = await entry.backend.migrateVaultSchema(request, onProgress)
    entry.session = {
      ...entry.session,
      schemaVersion: response.schemaVersion,
      backcompatTarget: response.backcompatTarget,
      needsMigration: false,
      upgradeTargetPath: undefined
    }
    if (response.vaultPath && response.vaultPath !== entry.session.vaultPath) {
      // A legacy .naivl was upgraded: the session continues on the .nvlhd.
      entry.session = {
        ...entry.session,
        vaultPath: response.vaultPath,
        displayName: basename(response.vaultPath)
      }
      entry.identity = await localIdentity(response.vaultPath)
    }
    if (this.entries.get(entry.session.id) === entry) this.emitOpenVaults()
    return response
  }

  async getVaultCompression(request: GetVaultCompressionRequest): Promise<VaultCompressionConfig> {
    return this.requireSession(request?.sessionId).backend.getVaultCompression(request)
  }

  async compressVault(
    request: CompressVaultRequest,
    onProgress?: (event: CompressionProgressEvent) => void
  ): Promise<CompressVaultResponse> {
    return this.requireSession(request?.sessionId).backend.compressVault(request, onProgress)
  }

  async rebuildTags(
    request: RebuildTagsRequest,
    onProgress?: (event: TagRebuildProgressEvent) => void
  ): Promise<RebuildTagsResponse> {
    return this.requireSession(request?.sessionId).backend.rebuildTags(request, onProgress)
  }

  /**
   * Server status for one vault; defaults to the active one. With no active
   * vault and exactly one locked hosted vault, reports that one, which is how
   * the splash knows to offer "Unlock Hosted Vault".
   */
  async getVaultServer(request?: GetVaultServerRequest): Promise<VaultServerInfo> {
    const entry = this.serverEntry(request?.sessionId)
    if (!entry?.backend.getVaultServer) return stoppedServerInfo()
    return entry.backend.getVaultServer()
  }

  private serverEntry(sessionId: string | undefined): SessionEntry | undefined {
    if (sessionId !== undefined) return this.entries.get(sessionId)
    if (this.activeSessionId) return this.entries.get(this.activeSessionId)
    const locked = [...this.entries.values()].filter((entry) => entry.locked)
    return locked.length === 1 ? locked[0] : undefined
  }

  /**
   * Server changes for one vault run on that vault's queue, together with
   * lock and unlock, so a lock can never be followed by a LAN re-bind that
   * was already on its way.
   */
  async startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo> {
    const entry = this.requireSession(request?.sessionId)
    return this.runOnEntry(entry, async () => {
      this.assertUsable(entry)
      const backend = entry.backend
      if (!backend.startVaultServer) throw createNaiVaultError('not_implemented')
      // Every hosted vault shares the app's one port; sharing is per vault.
      const info = await backend.startVaultServer(request)
      this.ensureChangePump(entry)
      return info
    })
  }

  async stopVaultServer(request: StopVaultServerRequest): Promise<VaultServerInfo> {
    const entry = this.requireSession(request?.sessionId)
    return this.runOnEntry(entry, async () => {
      this.assertUsable(entry)
      if (!entry.backend.stopVaultServer) throw createNaiVaultError('not_implemented')
      const info = await entry.backend.stopVaultServer()
      this.ensureChangePump(entry)
      return info
    })
  }

  async updateVaultServerAccess(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo> {
    const entry = this.requireSession(request?.sessionId)
    return this.runOnEntry(entry, async () => {
      this.assertUsable(entry)
      if (!entry.backend.updateVaultServerAccess) throw createNaiVaultError('not_implemented')
      return entry.backend.updateVaultServerAccess(request)
    })
  }

  /**
   * The "Require pairing code" switch of a hosted vault (default: the active
   * one) and, while it is on, the code new devices enter. The settings card
   * polls this about once a second, so it does not wait on the vault's queue.
   */
  async getPairingStatus(request?: GetPairingStatusRequest): Promise<PairingStatus> {
    const { backend } = this.pairingEntry(request?.sessionId)
    if (!backend.getPairingStatus) throw createNaiVaultError('not_implemented')
    return backend.getPairingStatus()
  }

  /** Turning pairing on ends every client session on the vault's server; paired devices log back in. */
  async setPairingRequired(request: SetPairingRequiredRequest): Promise<PairingStatus> {
    const entry = this.pairingEntry(request?.sessionId)
    const required = request?.required
    // A missing or mistyped flag must not switch pairing off by accident.
    if (required !== true && required !== false) throw createNaiVaultError('invalid_request')
    return this.runOnEntry(entry, async () => {
      this.assertUsable(entry)
      if (!entry.backend.setPairingRequired) throw createNaiVaultError('not_implemented')
      return entry.backend.setPairingRequired(required)
    })
  }

  async listPairedDevices(request?: ListPairedDevicesRequest): Promise<PairedDevice[]> {
    const { backend } = this.pairingEntry(request?.sessionId)
    if (!backend.listPairedDevices) throw createNaiVaultError('not_implemented')
    return backend.listPairedDevices()
  }

  /** Forgets a paired device; its sessions on the running server end at once. */
  async removePairedDevice(
    request: RemovePairedDeviceRequest
  ): Promise<RemovePairedDeviceResponse> {
    const entry = this.pairingEntry(request?.sessionId)
    const deviceId = request?.deviceId
    if (!isString(deviceId) || !deviceId.trim()) throw createNaiVaultError('invalid_request')
    return this.runOnEntry(entry, async () => {
      this.assertUsable(entry)
      if (!entry.backend.removePairedDevice) throw createNaiVaultError('not_implemented')
      return { removed: await entry.backend.removePairedDevice(deviceId) }
    })
  }

  /** An open, unlocked hosted vault by id (default: the active one). Remote sessions have no pairing to manage. */
  private pairingEntry(sessionId: string | undefined): SessionEntry {
    const entry = this.requireSession(sessionId ?? this.activeSessionId ?? undefined)
    if (entry.session.source === 'remote') throw createNaiVaultError('not_implemented')
    return entry
  }

  /**
   * "Lock this app" for one hosted vault. The vault stays open, but this UI
   * cannot use it until it is unlocked with its password; other open vaults
   * are unaffected and one of them becomes active. A lock requested during
   * this vault's maintenance (compression, migration, tag rebuild) waits for
   * it to finish, since the server is down while the maintenance worker owns
   * the file; only this vault's queue waits.
   */
  async lockVaultServer(request: LockVaultServerRequest): Promise<void> {
    const entry = this.requireSession(request?.sessionId)
    return this.runOnEntry(entry, async () => {
      this.assertUsable(entry)
      await entry.backend.whenIdle?.()
      this.assertUsable(entry)
      const server = entry.backend.getVaultServer
        ? await entry.backend.getVaultServer()
        : stoppedServerInfo()
      if (server.state !== 'running') throw createNaiVaultError('closed_session')
      // Locking must cut other devices off: take the vault off the LAN while
      // this app keeps its own loopback access. Unlocking restores the
      // previous LAN mode.
      entry.lanBeforeLock = server.lanEnabled
        ? { defaultAccess: server.defaultAccess, itemRules: server.itemRules }
        : null
      if (entry.backend.stopVaultServer) await entry.backend.stopVaultServer()
      if (this.entries.get(entry.session.id) !== entry) return
      entry.locked = true
      this.stopChangePump(entry)
      if (this.activeSessionId === entry.session.id) this.activateNext()
      this.emitOpenVaults()
    })
  }

  /**
   * Unlocks a locked hosted vault and makes it active. Without a session id
   * it unlocks the only locked vault; with several locked, the id is required.
   */
  async unlockVaultServer(request: UnlockVaultServerRequest): Promise<VaultSession> {
    const sessionId = request?.sessionId
    const named = sessionId === undefined ? undefined : this.entries.get(sessionId)
    // Another window may have unlocked it already; there is nothing to check.
    if (named && !named.locked) return this.reuse(named, true)
    const locked = [...this.entries.values()].filter((entry) => entry.locked)
    const entry =
      sessionId !== undefined
        ? locked.find((candidate) => candidate.session.id === sessionId)
        : locked.length === 1
          ? locked[0]
          : undefined
    if (!entry) {
      throw createNaiVaultError(
        'closed_session',
        locked.length > 1 && sessionId === undefined
          ? 'Several hosted vaults are locked; name the one to unlock.'
          : undefined
      )
    }
    return this.runOnEntry(entry, () => this.performUnlock(entry, request?.password, true))
  }

  /** Runs on the vault's own queue. */
  private async performUnlock(
    entry: SessionEntry,
    password: string | undefined,
    activate: boolean
  ): Promise<VaultSession> {
    if (this.entries.get(entry.session.id) !== entry) throw createNaiVaultError('closed_session')
    // Unlocked while this request waited (another window, a reopen).
    if (!entry.locked) return this.reuse(entry, activate)
    // Same answer as opening the file: the renderer shows its password prompt.
    if (entry.session.lockMode === 'password' && !password) {
      throw createNaiVaultError('missing_password')
    }
    const valid = entry.backend.validateHostedVaultPassword
      ? await entry.backend.validateHostedVaultPassword(password)
      : false
    if (!valid) throw createNaiVaultError('wrong_password')
    if (this.entries.get(entry.session.id) !== entry) throw createNaiVaultError('closed_session')
    const restoreLan = entry.lanBeforeLock
    entry.lanBeforeLock = null
    entry.locked = false
    // The active slot is only ever empty when nothing unlocked is open.
    if (activate || !this.activeSessionId) this.activate(entry)
    // The loopback server survives locks; restart the pump for this vault.
    this.ensureChangePump(entry)
    if (restoreLan && entry.backend.startVaultServer) {
      try {
        await entry.backend.startVaultServer({
          sessionId: entry.session.id,
          defaultAccess: restoreLan.defaultAccess,
          itemRules: restoreLan.itemRules
        })
        this.ensureChangePump(entry)
      } catch {
        // The vault stays unlocked locally even if re-sharing fails; LAN
        // access can be re-enabled from settings.
      }
    }
    this.emitOpenVaults()
    return { ...entry.session }
  }

  /**
   * LAN discovery needs no open vault; it only listens for mDNS announcements.
   * It runs on a dedicated backend so it works whatever kind of vault (local,
   * remote, locked or none) is open.
   */
  async scanRemoteVaults(request?: ScanRemoteVaultsRequest): Promise<RemoteHost[]> {
    this.scanner ??= this.createLocalBackend()
    if (!this.scanner.scanRemoteHosts) throw createNaiVaultError('not_implemented')
    const found = await this.scanner.scanRemoteHosts(request ?? {})
    const hosts = await Promise.all(
      found.map(async (host) => {
        // Hosts announce VM-bridge and VPN addresses too; put the one this device can
        // actually reach first, since clients connect to addresses[0].
        const addresses = await orderByReachability(rankLanAddresses(host.addresses))
        // A host that answered the scan but not its `/v1/info` shares nothing reachable.
        const described = await this.describeFirstReachable(addresses)
        return described ? remoteHost(addresses, described) : null
      })
    )
    return hosts.filter((host): host is RemoteHost => host !== null && host.vaults.length > 0)
  }

  private async describeFirstReachable(addresses: string[]): Promise<RemoteHostInfo | null> {
    for (const address of addresses) {
      try {
        return await this.createRemoteBackend(address, VERIFY_TRANSPORT).describeHost()
      } catch {
        // The next address may answer.
      }
    }
    return null
  }

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    return this.requireSession(request?.sessionId).backend.loadThumbnailPage(request)
  }

  async loadThumbnail(request: ThumbnailRequest): Promise<ThumbnailImage> {
    return this.requireSession(request?.sessionId).backend.loadThumbnail(request)
  }

  async loadImageCaptions(request: ImageCaptionsRequest): Promise<ThumbnailCaption[]> {
    return this.requireSession(request?.sessionId).backend.loadImageCaptions(request)
  }

  async loadTagSummaries(sessionId: string): Promise<TagSummary[]> {
    return this.requireSession(sessionId).backend.loadTagSummaries(sessionId)
  }

  async loadTagImageIds(request: TagImageIdsRequest): Promise<string[]> {
    return this.requireSession(request?.sessionId).backend.loadTagImageIds(request)
  }

  async loadCategories(sessionId: string): Promise<Category[]> {
    return this.requireSession(sessionId).backend.loadCategories(sessionId)
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    return this.requireSession(request?.sessionId).backend.loadFullImage(request)
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    return this.requireSession(request?.sessionId).backend.loadImageMetadata(request)
  }

  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    return this.requireSession(request?.sessionId).backend.insertImage(request)
  }

  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    return this.requireSession(request?.sessionId).backend.deleteImage(request)
  }

  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    return this.requireSession(request?.sessionId).backend.addCategory(request)
  }

  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    return this.requireSession(request?.sessionId).backend.deleteCategory(request)
  }

  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    return this.requireSession(request?.sessionId).backend.assignCategory(request)
  }

  async previewImport(request: ImportPreviewRequest): Promise<ImportPreview> {
    if (request.sessionId) this.requireSession(request.sessionId)
    return previewImportFile(request.filePath)
  }

  async importImageFile(request: ImportImageFileRequest): Promise<ImportImageFileResponse> {
    this.requireSession(request?.sessionId)
    const insert = await readImportImageForInsert(request.filePath)
    const response = await this.insertImage({
      sessionId: request.sessionId,
      metadataCommentJson: insert.metadataCommentJson,
      imageType: insert.imageType,
      image: insert.image,
      thumbnail: insert.thumbnail,
      createdAt: insert.createdAt
    })
    return {
      imageId: response.imageId,
      preview: insert.preview
    }
  }

  /**
   * Session-scoped requests must name an open, unlocked vault exactly. A
   * missing or stale id is rejected rather than applied to some other vault.
   */
  private requireSession(sessionId: string | undefined): SessionEntry {
    const entry = sessionId === undefined ? undefined : this.entries.get(sessionId)
    if (!entry || entry.locked) throw createNaiVaultError('closed_session')
    return entry
  }

  private findByIdentity(identity: string): SessionEntry | undefined {
    for (const entry of this.entries.values()) if (entry.identity === identity) return entry
    return undefined
  }

  /** Runs an open/create/connect on a fresh backend, releasing it if that fails. */
  private async openWith(
    backend: VaultBackend,
    open: () => Promise<VaultSession>
  ): Promise<VaultSession> {
    try {
      return await open()
    } catch (error) {
      await disposeBackend(backend).catch(() => undefined)
      throw error
    }
  }

  private register(
    session: VaultSession,
    backend: VaultBackend,
    identity: string,
    activate: boolean
  ): VaultSession {
    const entry: SessionEntry = {
      session,
      backend,
      identity,
      locked: false,
      lanBeforeLock: null,
      pump: null,
      lastActiveAt: 0,
      detachSessionLost: undefined,
      operations: { tail: Promise.resolve() }
    }
    entry.detachSessionLost = backend.onSessionLost?.((reason) =>
      this.handleSessionLost(entry, reason)
    )
    this.entries.set(session.id, entry)
    // The active slot is only ever empty when nothing unlocked is open.
    if (activate || !this.activeSessionId) this.activate(entry)
    this.ensureChangePump(entry)
    this.emitOpenVaults()
    return { ...session }
  }

  private reuse(entry: SessionEntry, activate: boolean): VaultSession {
    if (activate && this.activeSessionId !== entry.session.id) {
      this.activate(entry)
      this.emitOpenVaults()
    }
    return { ...entry.session }
  }

  private activate(entry: SessionEntry): void {
    this.activeSessionId = entry.session.id
    entry.lastActiveAt = ++this.activationClock
  }

  /** Hands the active slot to the most recently active unlocked vault, or empties it. */
  private activateNext(): void {
    let next: SessionEntry | undefined
    for (const entry of this.entries.values()) {
      if (entry.locked) continue
      if (!next || entry.lastActiveAt > next.lastActiveAt) next = entry
    }
    if (next) this.activate(next)
    else this.activeSessionId = null
  }

  /** Drops a vault from the registry; the caller releases its backend. */
  private forget(entry: SessionEntry): void {
    this.entries.delete(entry.session.id)
    this.stopChangePump(entry)
    entry.detachSessionLost?.()
    entry.detachSessionLost = undefined
    if (this.activeSessionId === entry.session.id) this.activateNext()
  }

  private async releaseBackend(entry: SessionEntry): Promise<void> {
    try {
      await entry.backend.closeVault(entry.session)
    } finally {
      await disposeBackend(entry.backend).catch(() => undefined)
    }
  }

  private emitOpenVaults(): void {
    this.broadcast(naivaultIpcChannels.openVaultsChanged, this.listOpenVaults())
  }
}

/** Runs `operation` after everything queued before it has settled, whatever the outcome. */
function enqueue<T>(queue: OperationQueue, operation: () => Promise<T>): Promise<T> {
  const result = queue.tail.then(operation)
  queue.tail = result.then(
    () => undefined,
    () => undefined
  )
  return result
}

async function disposeBackend(backend: VaultBackend): Promise<void> {
  await backend.dispose?.()
}

function requireVaultPath(vaultPath: string | undefined): string {
  // IPC payloads are untrusted; a missing path must not resolve to the cwd.
  if (!isString(vaultPath) || !vaultPath.trim()) throw createNaiVaultError('missing_file')
  return vaultPath
}

/**
 * The key two opens of the same vault file share: its real absolute path, so
 * `./a.nvlhd`, a symlink and the absolute path all dedupe. A file that does
 * not exist yet (create) resolves through its parent directory.
 */
async function localIdentity(vaultPath: string): Promise<string> {
  const absolute = resolve(vaultPath)
  const real = await realpath(absolute).catch(async () =>
    join(await realpath(dirname(absolute)).catch(() => dirname(absolute)), basename(absolute))
  )
  return `local:${real}`
}

/**
 * The credentials a connect or verify request carries. IPC payloads are
 * untrusted: only strings pass, and a pairing code must be six digits.
 */
/** A remote vault is the host's endpoint and which of its vaults. */
function remoteIdentity(endpoint: string, vaultId: string): string {
  return `remote:${endpoint}#${vaultId}`
}

/** IPC payloads are untrusted: a connect names a vault id, or there is nothing to connect to. */
function requireVaultId(request: ConnectRemoteVaultRequest | VerifyRemoteVaultRequest): string {
  const vaultId = request?.vaultId
  if (!isString(vaultId) || !vaultId || vaultId.length > 128) {
    throw createNaiVaultError('invalid_vault', 'Pick a vault to connect to')
  }
  return vaultId
}

function remoteHost(addresses: string[], host: RemoteHostInfo): RemoteHost {
  return {
    addresses,
    instanceId: host.instanceId,
    computerName: host.computerName ?? '',
    vaults: host.vaults.map((vault) => ({
      vaultId: vault.vaultId,
      fileName: vault.fileName,
      authMode: vault.authMode,
      authRequired: vault.authMode === 'password',
      mode: vault.mode
    }))
  }
}

function remoteLogin(request: ConnectRemoteVaultRequest | VerifyRemoteVaultRequest): RemoteLogin {
  const login: RemoteLogin = {}
  if (isString(request?.password) && request.password) login.password = request.password
  const code = request?.pairingCode
  if (isString(code) && code.trim()) {
    const digits = code.replace(/\s/g, '')
    if (!PAIRING_CODE.test(digits)) throw createNaiVaultError('wrong_code')
    login.pairingCode = digits
  }
  return login
}

function delay(ms: number): Promise<void> {
  return new Promise((resolveDelay) => setTimeout(resolveDelay, ms))
}

function stoppedServerInfo(): VaultServerInfo {
  return {
    state: 'stopped',
    networkAddresses: [],
    lanEnabled: false,
    requiresPassword: false,
    authMode: 'open',
    defaultAccess: 'read',
    itemRules: [],
    protocolVersion: 4
  }
}
