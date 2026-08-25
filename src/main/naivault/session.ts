import { createNaiVaultError } from '../../shared/errors'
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

  constructor(private readonly localBackend: VaultBackend) {
    this.backend = localBackend
  }

  async createVault(request: CreateVaultRequest): Promise<VaultSession> {
    await this.useLocalBackend()
    const session = await this.backend.createVault(request)
    this.activeSession = session
    this.uiLocked = false
    return session
  }

  async openVault(request: OpenVaultRequest): Promise<VaultSession> {
    await this.useLocalBackend()
    const session = await this.backend.openVault(request)
    this.activeSession = session
    this.uiLocked = false
    return session
  }

  async closeVault(request: CloseVaultRequest = {}): Promise<CloseVaultResponse> {
    const session = this.requireActiveSession(request.sessionId)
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

  async connectRemoteVault(request: ConnectRemoteVaultRequest): Promise<VaultSession> {
    if (this.activeSession) await this.backend.closeVault(this.activeSession)
    const endpoint = normalizeRemoteEndpoint(request.host)
    const remote = new RemoteVaultBackend(endpoint)
    const session = await remote.connect(request.password)
    this.backend = remote
    this.activeSession = session
    this.uiLocked = false
    return session
  }

  async getVaultServer(): Promise<VaultServerInfo> {
    if (!this.backend.getVaultServer) return stoppedServerInfo()
    return this.backend.getVaultServer()
  }

  async startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo> {
    this.requireActiveSession(request.sessionId)
    if (!this.backend.startVaultServer) throw createNaiVaultError('not_implemented')
    return this.backend.startVaultServer(request)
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
    return this.backend.scanRemoteVaults(request ?? {})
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

  private requireActiveSession(sessionId?: string): VaultSession {
    if (!this.activeSession) throw createNaiVaultError('closed_session')
    if (sessionId && sessionId !== this.activeSession.id)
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
