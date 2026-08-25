import type {
  AddCategoryRequest,
  AddCategoryResponse,
  AssignCategoryRequest,
  AssignCategoryResponse,
  Caption,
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
  ThumbnailPage,
  ThumbnailPageRequest,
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
  loadCaptions(sessionId: string): Promise<Caption[]>
  loadTagSummaries(sessionId: string): Promise<TagSummary[]>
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
}

export interface NativeVaultStore {
  close(): void
  schemaVersion(): number
  needsSchemaMigration(): boolean
  backcompatTarget(): number | null
  compressionConfig(): NativeCompressionConfig
  compressVaultBatch(
    algorithm: CompressionAlgorithm,
    originalVaultSize: number,
    maxRows: number,
    queueByteBudget: number
  ): NativeCompressionBatch
  migrateToV2(backcompatTarget?: number | null): number
  migrateToV2Batch(backcompatTarget: number | null | undefined, limit: number): NativeMigrationBatch
  rebuildTagIndexBatch(limit: number): NativeTagRebuildBatch
  loadThumbnailPage(limit: number, offset: number, categoryId?: string): NativeThumbnailPage
  loadThumbnailSummaryPage(
    limit: number,
    offset: number,
    categoryId?: string
  ): NativeThumbnailSummaryPage
  loadFilteredThumbnailSummaryPage(
    filter: NativeFilteredThumbnailSummaryFilter,
    limit: number,
    offset: number,
    categoryId?: string
  ): NativeThumbnailSummaryPage
  findImageIdsByCaption(captionType: string, normalizedText: string): string[]
  loadImageCaptions(imageId: string): NativeCaption[]
  loadThumbnailsByIds(imageIds: string[], limit: number, offset: number): NativeThumbnailPage
  loadCaptions(): NativeCaption[]
  loadTagSummaries(): NativeTagSummary[]
  loadCategories(): NativeCategory[]
  loadFullImage(imageId: string): NativeFullImage
  loadImageMetadata(imageId: string): string | undefined | null
  insertImage(
    imageId: string | undefined,
    metadataCommentJson: string,
    imageType: string,
    image: Uint8Array,
    thumbnail: Uint8Array,
    createdAt?: number
  ): string
  updateThumbnail(imageId: string, thumbnail: Uint8Array): boolean
  deleteImage(imageId: string): boolean
  addCategory(title: string): string
  deleteCategory(categoryId: string): boolean
  assignCategory(imageId: string, categoryId: string): boolean
}

export interface NativeVaultStoreConstructor {
  createVault(vaultPath: string, lockMode: 'open' | 'password', password?: string): NativeVaultStore
  openVault(vaultPath: string, password?: string): NativeVaultStore
}

export interface NativeModule {
  NativeVaultStore: NativeVaultStoreConstructor
}

export interface NativeCaption {
  id: string
  imageId?: string
  text: string
  captionType: string
}

export interface NativeTagSummary {
  text: string
  captionType: string
  imageCount: number
  imageIds: string[]
}

export interface NativeCategory {
  id: string
  title: string
  imageCount?: number
}

export interface NativeThumbnail {
  id: string
  thumbnail: Uint8Array
  createdAt: number
  captions: NativeCaption[]
  categories: NativeCategory[]
}

export interface NativeThumbnailPage {
  items: NativeThumbnail[]
  total: number
  nextOffset?: number
}

export interface NativeThumbnailSummary {
  id: string
  createdAt: number
  primaryCaption?: string
  searchText: string
  categories: NativeCategory[]
}

export interface NativeThumbnailSummaryPage {
  items: NativeThumbnailSummary[]
  total: number
  nextOffset?: number
}

export interface NativeFilteredThumbnailSummaryFilter {
  minCreatedAt?: number
  sort: 'newest' | 'oldest'
  categoryMode: 'any' | 'categorized' | 'uncategorized' | 'selected_any' | 'selected_all'
  categoryIds: string[]
  captionType?: string
  captionText?: string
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

export interface NativeFullImage {
  imageId: string
  mimeType: string
  data: Uint8Array
  createdAt: number
}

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
