import type {
  AddCategoryRequest,
  AddCategoryResponse,
  AssignCategoryRequest,
  AssignCategoryResponse,
  ImageCaptionsRequest,
  TagImageIdsRequest,
  ThumbnailCaption,
  Category,
  CompressVaultRequest,
  CompressVaultResponse,
  CompressionProgressEvent,
  CompressionAlgorithm,
  CreateVaultRequest,
  DeleteCategoryRequest,
  DeleteCategoryResponse,
  DeleteImageRequest,
  DeleteImageResponse,
  FullImage,
  FullImageRequest,
  GetVaultCompressionRequest,
  ImageMetadataRequest,
  ImportPreview,
  ImportPreviewRequest,
  InsertImageRequest,
  InsertImageResponse,
  MigrateVaultSchemaRequest,
  MigrateVaultSchemaResponse,
  MigrationProgressEvent,
  NovelAIMetadata,
  OpenVaultRequest,
  RebuildTagsRequest,
  RebuildTagsResponse,
  TagRebuildProgressEvent,
  TagSummary,
  ThumbnailImage,
  ThumbnailPage,
  ThumbnailPageRequest,
  ThumbnailRequest,
  VaultCompressionConfig,
  VaultSession,
  StartVaultServerRequest,
  UpdateVaultServerAccessRequest,
  ScanRemoteVaultsRequest,
  DiscoveredRemoteVault,
  VaultServerInfo
} from '../../../shared/types'

export interface VaultBackend {
  createVault(request: CreateVaultRequest): Promise<VaultSession>
  openVault(request: OpenVaultRequest): Promise<VaultSession>
  closeVault(session: VaultSession): Promise<void>
  getVaultCompression(request: GetVaultCompressionRequest): Promise<VaultCompressionConfig>
  compressVault(
    request: CompressVaultRequest,
    onProgress?: (event: CompressionProgressEvent) => void
  ): Promise<CompressVaultResponse>
  migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse>
  rebuildTags(
    request: RebuildTagsRequest,
    onProgress?: (event: TagRebuildProgressEvent) => void
  ): Promise<RebuildTagsResponse>
  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage>
  loadThumbnail(request: ThumbnailRequest): Promise<ThumbnailImage>
  loadImageCaptions(request: ImageCaptionsRequest): Promise<ThumbnailCaption[]>
  loadTagSummaries(sessionId: string): Promise<TagSummary[]>
  loadTagImageIds(request: TagImageIdsRequest): Promise<string[]>
  loadCategories(sessionId: string): Promise<Category[]>
  loadFullImage(request: FullImageRequest): Promise<FullImage>
  loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null>
  insertImage(request: InsertImageRequest): Promise<InsertImageResponse>
  deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse>
  addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse>
  deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse>
  assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse>
  previewImport(request: ImportPreviewRequest): Promise<ImportPreview>
  getVaultServer?(): Promise<VaultServerInfo>
  startVaultServer?(request: StartVaultServerRequest): Promise<VaultServerInfo>
  stopVaultServer?(): Promise<VaultServerInfo>
  updateVaultServerAccess?(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo>
  scanRemoteVaults?(request: ScanRemoteVaultsRequest): Promise<DiscoveredRemoteVault[]>
  validateHostedVaultPassword?(password?: string): Promise<boolean>
  /**
   * Long-polls the active session's vault for mutations. Optional because it
   * only exists for backends backed by a live HTTP server (local hosted and
   * remote sessions); callers must tolerate its absence.
   */
  waitForChanges?(since?: number, timeoutMs?: number): Promise<{ changed: boolean; cursor: number }>
  /**
   * Resolves once any running maintenance (compression, migration, tag
   * rebuild) has finished. The native server is down while a maintenance
   * worker owns the vault file, so status checks must wait for this first.
   */
  whenIdle?(): Promise<void>
  /** Notifies when an open vault dies underneath the session (native worker crash). */
  onSessionLost?(listener: (reason: string) => void): () => void
  /**
   * Releases everything the backend owns (worker thread, loopback server) once
   * its session is gone for good. The session service creates one backend per
   * open vault and disposes it on close; a disposed backend is never reused.
   */
  dispose?(): Promise<void>
}

export interface NativeMigrationBatch {
  schemaVersion: number
  processed: number
  remaining: number
  total: number
  finalized: boolean
}

export interface NativeTagRebuildBatch {
  processed: number
  remaining: number
  total: number
  finalized: boolean
}

export interface NativeCompressionConfig {
  algorithm: CompressionAlgorithm
  originalVaultSize?: number | null
  originalPayloadBytes: number
  storedPayloadBytes: number
}

export interface NativeCompressionBatch {
  processed: number
  remaining: number
  total: number
  finalized: boolean
  queuedItems: number
  queuedBytes: number
}

export interface WorkerCompressionBatch extends NativeCompressionBatch {
  algorithm: CompressionAlgorithm
  originalVaultSize: number
  originalPayloadBytes: number
  storedPayloadBytes: number
}

export type WorkerProgressMessage =
  | { kind: 'opened' }
  | ({
      kind: 'batch'
    } & NativeMigrationBatch)

export interface WorkerCompressionRequest {
  vaultPath: string
  password?: string
  algorithm: CompressionAlgorithm
  originalVaultSize: number
  maxQueueRows: number
  nativeModuleCandidates: string[]
}

export type WorkerCompressionProgressMessage =
  | { kind: 'opened' }
  | {
      kind: 'batch_started'
      processed: number
      remaining: number
      total: number
      finalBatch: boolean
      queueByteBudget: number
      availableMemoryBytes: number
    }
  | ({ kind: 'batch' } & WorkerCompressionBatch)

export interface WorkerMigrationRequest {
  vaultPath: string
  password?: string
  backcompatTarget: number | null
  batchSize: number
  nativeModuleCandidates: string[]
}

export interface WorkerTagRebuildRequest {
  vaultPath: string
  password?: string
  batchSize: number
  nativeModuleCandidates: string[]
}

export type WorkerTagRebuildProgressMessage =
  | { kind: 'opened' }
  | ({ kind: 'batch' } & NativeTagRebuildBatch)

export interface NativeServerAccessRule {
  imageId: string
  access: 'none' | 'read' | 'write'
}

export interface NativeServerConfig {
  port?: number
  password?: string
  defaultAccess?: 'none' | 'read' | 'write'
  itemRules?: NativeServerAccessRule[]
  lanEnabled?: boolean
  /** Vault file name (e.g. `archive.naivl`) shown to LAN scanners. */
  vaultFileName?: string
}

export interface NativeServerInfo {
  running: boolean
  port?: number
  localAddress?: string
  networkAddresses: string[]
  lanEnabled: boolean
  authRequired: boolean
  /** The exact name LAN devices see when scanning, set while LAN discovery is on. */
  discoverableAs?: string
  /**
   * Full-access bearer token for the host's own client, set while running.
   * The server never hands it out over HTTP; it must not leave the main process.
   */
  ownerToken?: string
}

export interface NativeVaultScanResult {
  addresses: string[]
  port: number
  instanceId: string
  authRequired: boolean
  computerName: string
  fileName?: string
  protocolVersion: number
}
