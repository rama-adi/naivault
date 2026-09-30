import { createNaiVaultError } from '../../shared/errors'
import { orderByReachability, rankLanAddresses } from './lan-addresses'
import type { WebContents } from 'electron'
import { naivaultIpcChannels } from '../../shared/types'
import type { SessionLostEvent, VaultChangedEvent } from '../../shared/types'
import type {
  Caption,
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
  RebuildTagsRequest,
  RebuildTagsResponse,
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
  DiscoveredRemoteVault
} from '../../shared/types'
import type { VaultBackend } from './backend'
import { RemoteVaultBackend, normalizeRemoteEndpoint } from './backend/remote-vault-backend'
import { previewImportFile, readImportImageForInsert } from './import-support'

export class NaiVaultSessionService {
  private activeSession: VaultSession | null = null
  private uiLocked = false
  /** LAN mode to restore when a locked hosted vault is unlocked again. */
  private hostedLanBeforeLock = false
  private backend: VaultBackend
  /** Renderers that asked to hear about vault mutations. */
  private changeTargets = new Set<WebContents>()
  private changePump: { sessionId: string; stopped: boolean } | null = null
  /**
   * Tail of the session lifecycle queue. Create/open/close/connect all swap the
   * one active vault on a single native worker, so overlapping calls (a double
   * click, a recent-vault click racing the open dialog) must not interleave.
   */
  private lifecycleTail: Promise<void> = Promise.resolve()

  constructor(private readonly localBackend: VaultBackend) {
    this.backend = localBackend
    localBackend.onSessionLost?.((reason) => this.handleLocalSessionLost(reason))
  }

  /**
   * The local vault died without a lock (engine crash). Forget the session so
   * getSession stops reporting it, and tell renderers to return to the splash
   * instead of failing every later action with "session ended".
   */
  private handleLocalSessionLost(reason: string): void {
    const session = this.activeSession
    if (!session || this.backend !== this.localBackend) return
    this.activeSession = null
    if (this.changePump) this.changePump.stopped = true
    const event: SessionLostEvent = { sessionId: session.id, reason }
    for (const target of this.changeTargets) {
      if (target.isDestroyed()) continue
      target.send(naivaultIpcChannels.sessionLost, event)
    }
  }

  /**
   * Registers a renderer for `vaultChanged` pushes. The pump only runs while
   * at least one target is subscribed, so idle apps hold no connections.
   */
  watchVaultChanges(target: WebContents): void {
    this.changeTargets.add(target)
    target.once('destroyed', () => {
      this.changeTargets.delete(target)
    })
    this.ensureChangePump()
  }

  unwatchVaultChanges(target: WebContents): void {
    this.changeTargets.delete(target)
  }

  private broadcastChange(sessionId: string): void {
    const event: VaultChangedEvent = { sessionId }
    for (const target of this.changeTargets) {
      if (target.isDestroyed()) continue
      target.send(naivaultIpcChannels.vaultChanged, event)
    }
  }

  /**
   * Keeps one long-poll loop alive against the active session's vault. Both
   * directions flow through it: remote-client writes bump the hosted server's
   * cursor (seen via the loopback reader), and host-local writes are reported
   * to that same server by the native layer. Remote sessions poll their host
   * directly.
   */
  private ensureChangePump(): void {
    if (this.changePump || !this.activeSession) return
    if (!this.changeTargets.size) return
    const session = this.activeSession
    const backend = this.backend
    if (!backend.waitForChanges) return
    const pump = { sessionId: session.id, stopped: false }
    this.changePump = pump
    void (async () => {
      let cursor: number | undefined
      while (!pump.stopped && this.activeSession?.id === session.id && this.backend === backend) {
        try {
          // First iteration establishes the baseline cursor without firing;
          // later iterations block server-side until something mutates.
          const update = await backend.waitForChanges?.(cursor)
          if (!update || pump.stopped) break
          cursor = update.cursor
          if (update.changed && !pump.stopped) this.broadcastChange(session.id)
        } catch {
          // Server closed or session switched; stop quietly.
          break
        }
      }
      if (this.changePump === pump) this.changePump = null
    })()
  }

  private runLifecycle<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.lifecycleTail.then(operation)
    this.lifecycleTail = result.then(
      () => undefined,
      () => undefined
    )
    return result
  }

  createVault(request: CreateVaultRequest): Promise<VaultSession> {
    return this.runLifecycle(() => this.performCreateVault(request))
  }

  private async performCreateVault(request: CreateVaultRequest): Promise<VaultSession> {
    await this.useLocalBackend()
    const session = await this.backend.createVault(request)
    this.activeSession = session
    this.uiLocked = false
    this.ensureChangePump()
    return session
  }

  openVault(request: OpenVaultRequest): Promise<VaultSession> {
    return this.runLifecycle(() => this.performOpenVault(request))
  }

  private async performOpenVault(request: OpenVaultRequest): Promise<VaultSession> {
    await this.useLocalBackend()
    const session = await this.backend.openVault(request)
    this.activeSession = session
    this.uiLocked = false
    this.ensureChangePump()
    return session
  }

  closeVault(request: CloseVaultRequest = {}): Promise<CloseVaultResponse> {
    return this.runLifecycle(() => this.performCloseVault(request))
  }

  private async performCloseVault(request: CloseVaultRequest): Promise<CloseVaultResponse> {
    // Closing is the one request that may omit its session: "close whatever is open".
    const session = this.requireActiveSession(request.sessionId ?? this.activeSession?.id)
    await this.backend.closeVault(session)
    this.backend = this.localBackend
    this.activeSession = null
    this.uiLocked = false
    return { closed: true }
  }

  async migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse> {
    const session = this.requireActiveSession(request.sessionId)
    const response = await this.backend.migrateVaultSchema(request, onProgress)
    this.activeSession = {
      ...session,
      schemaVersion: response.schemaVersion,
      backcompatTarget: response.backcompatTarget,
      needsMigration: false
    }
    return response
  }

  async getVaultCompression(request: GetVaultCompressionRequest): Promise<VaultCompressionConfig> {
    this.requireActiveSession(request.sessionId)
    return this.backend.getVaultCompression(request)
  }

  async compressVault(
    request: CompressVaultRequest,
    onProgress?: (event: CompressionProgressEvent) => void
  ): Promise<CompressVaultResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.compressVault(request, onProgress)
  }

  async rebuildTags(
    request: RebuildTagsRequest,
    onProgress?: (event: TagRebuildProgressEvent) => void
  ): Promise<RebuildTagsResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.rebuildTags(request, onProgress)
  }

  getSession(): VaultSession | null {
    return this.uiLocked ? null : this.activeSession
  }

  connectRemoteVault(request: ConnectRemoteVaultRequest): Promise<VaultSession> {
    return this.runLifecycle(() => this.performConnectRemoteVault(request))
  }

  private async performConnectRemoteVault(
    request: ConnectRemoteVaultRequest
  ): Promise<VaultSession> {
    if (this.activeSession) await this.backend.closeVault(this.activeSession)
    const endpoint = normalizeRemoteEndpoint(request.host)
    const remote = new RemoteVaultBackend(endpoint)
    const session = await remote.connect(request.password)
    this.backend = remote
    this.activeSession = session
    this.uiLocked = false
    this.ensureChangePump()
    return session
  }

  async getVaultServer(): Promise<VaultServerInfo> {
    if (!this.backend.getVaultServer) return stoppedServerInfo()
    return this.backend.getVaultServer()
  }

  async startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo> {
    this.requireActiveSession(request.sessionId)
    if (!this.backend.startVaultServer) throw createNaiVaultError('not_implemented')
    const info = await this.backend.startVaultServer(request)
    this.ensureChangePump()
    return info
  }

  async stopVaultServer(request: StopVaultServerRequest): Promise<VaultServerInfo> {
    this.requireActiveSession(request.sessionId)
    if (!this.backend.stopVaultServer) throw createNaiVaultError('not_implemented')
    return this.backend.stopVaultServer()
  }

  async updateVaultServerAccess(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo> {
    this.requireActiveSession(request.sessionId)
    if (!this.backend.updateVaultServerAccess) throw createNaiVaultError('not_implemented')
    return this.backend.updateVaultServerAccess(request)
  }

  async lockVaultServer(request: LockVaultServerRequest): Promise<void> {
    this.requireActiveSession(request.sessionId)
    const server = await this.getVaultServer()
    if (server.state !== 'running') throw createNaiVaultError('closed_session')
    // Locking must cut other devices off: drop the LAN listener (and with it
    // the discovery announcement) while keeping the loopback reader this app
    // itself uses. Unlocking restores the previous LAN mode.
    this.hostedLanBeforeLock = server.lanEnabled
    if (this.backend.stopVaultServer) await this.backend.stopVaultServer()
    this.uiLocked = true
  }

  async unlockVaultServer(request: UnlockVaultServerRequest): Promise<VaultSession> {
    if (!this.activeSession || !this.uiLocked) throw createNaiVaultError('closed_session')
    const valid = this.backend.validateHostedVaultPassword
      ? await this.backend.validateHostedVaultPassword(request.password)
      : false
    if (!valid) throw createNaiVaultError('wrong_password')
    const restoreLan = this.hostedLanBeforeLock
    this.hostedLanBeforeLock = false
    this.uiLocked = false
    // The loopback server survives locks; restart the pump in case it died.
    this.ensureChangePump()
    if (restoreLan && this.backend.startVaultServer) {
      try {
        await this.backend.startVaultServer({ sessionId: this.activeSession.id })
      } catch {
        // The vault stays unlocked locally even if re-sharing fails; LAN
        // access can be re-enabled from settings.
      }
    }
    return this.activeSession
  }

  /** LAN discovery needs no active session; it only listens for mDNS announcements. */
  async scanRemoteVaults(request?: ScanRemoteVaultsRequest): Promise<DiscoveredRemoteVault[]> {
    if (!this.backend.scanRemoteVaults) throw createNaiVaultError('not_implemented')
    const vaults = await this.backend.scanRemoteVaults(request ?? {})
    // Hosts announce VM-bridge and VPN addresses too; put the one this device can
    // actually reach first, since clients connect to addresses[0].
    return Promise.all(
      vaults.map(async (vault) => ({
        ...vault,
        addresses: await orderByReachability(rankLanAddresses(vault.addresses))
      }))
    )
  }

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    this.requireActiveSession(request.sessionId)
    return this.backend.loadThumbnailPage(request)
  }

  async loadCaptions(sessionId: string): Promise<Caption[]> {
    this.requireActiveSession(sessionId)
    return this.backend.loadCaptions(sessionId)
  }

  async loadTagSummaries(sessionId: string): Promise<TagSummary[]> {
    this.requireActiveSession(sessionId)
    return this.backend.loadTagSummaries(sessionId)
  }

  async loadCategories(sessionId: string): Promise<Category[]> {
    this.requireActiveSession(sessionId)
    return this.backend.loadCategories(sessionId)
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    this.requireActiveSession(request.sessionId)
    return this.backend.loadFullImage(request)
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    this.requireActiveSession(request.sessionId)
    return this.backend.loadImageMetadata(request)
  }

  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.insertImage(request)
  }

  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.deleteImage(request)
  }

  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.addCategory(request)
  }

  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.deleteCategory(request)
  }

  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    this.requireActiveSession(request.sessionId)
    return this.backend.assignCategory(request)
  }

  async previewImport(request: ImportPreviewRequest): Promise<ImportPreview> {
    if (request.sessionId) this.requireActiveSession(request.sessionId)
    return previewImportFile(request.filePath)
  }

  async importImageFile(request: ImportImageFileRequest): Promise<ImportImageFileResponse> {
    this.requireActiveSession(request.sessionId)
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
   * Session-scoped requests must name the active session exactly. A missing or
   * stale id is rejected rather than applied to whatever vault is open now.
   */
  private requireActiveSession(sessionId: string | undefined): VaultSession {
    if (!this.activeSession || sessionId !== this.activeSession.id)
      throw createNaiVaultError('closed_session')
    return this.activeSession
  }

  private async useLocalBackend(): Promise<void> {
    if (this.backend === this.localBackend) return
    if (this.activeSession) await this.backend.closeVault(this.activeSession)
    this.backend = this.localBackend
    this.activeSession = null
  }
}

function stoppedServerInfo(): VaultServerInfo {
  return {
    state: 'stopped',
    networkAddresses: [],
    lanEnabled: false,
    requiresPassword: false,
    defaultAccess: 'read',
    itemRules: [],
    protocolVersion: 1
  }
}
