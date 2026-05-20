import type { NaiVaultResult } from './errors'

export const naivaultIpcChannels = {
  createVault: 'naivault:vault:create',
  openVault: 'naivault:vault:open',
  migrateVaultSchema: 'naivault:vault:migrate-schema',
  migrateVaultSchemaProgress: 'naivault:vault:migrate-schema:progress',
  closeVault: 'naivault:vault:close',
  getSession: 'naivault:session:get',
  loadThumbnailPage: 'naivault:thumbnails:page',
  loadCaptions: 'naivault:captions:list',
  loadTagSummaries: 'naivault:tags:list',
  loadCategories: 'naivault:categories:list',
  loadFullImage: 'naivault:image:full',
  loadImageMetadata: 'naivault:image:metadata',
  copyFullImage: 'naivault:image:copy-full',
  insertImage: 'naivault:image:insert',
  deleteImage: 'naivault:image:delete',
  addCategory: 'naivault:categories:add',
  deleteCategory: 'naivault:categories:delete',
  assignCategory: 'naivault:categories:assign',
  selectCreateVaultPath: 'naivault:vault:select-create-path',
  selectOpenVaultPath: 'naivault:vault:select-open-path',
  checkVaultPathsExist: 'naivault:vault:check-paths-exist',
  selectImportFile: 'naivault:import:select-file',
  previewImport: 'naivault:import:preview',
  importImageFile: 'naivault:import:image-file',
  createBulkIngestFolder: 'naivault:bulk:create-folder',
  openBulkIngestFolder: 'naivault:bulk:open-folder',
  scanBulkIngestFolder: 'naivault:bulk:scan-folder',
  cleanupBulkIngestFolder: 'naivault:bulk:cleanup-folder',
  dropFilesToBulkIngestFolder: 'naivault:bulk:drop-files'
} as const

export type VaultLockMode = 'open' | 'password'

export interface VaultSession {
  id: string
  vaultPath: string
  lockMode: VaultLockMode
  openedAt: string
  schemaVersion?: number
  backcompatTarget?: number | null
  needsMigration?: boolean
}

export interface CreateVaultRequest {
  vaultPath: string
  lockMode: VaultLockMode
  password?: string
}

export interface OpenVaultRequest {
  vaultPath: string
  password?: string
}

export interface MigrateVaultSchemaRequest {
  sessionId: string
  backcompatTarget: number | null
}

export interface MigrateVaultSchemaResponse {
  schemaVersion: number
  backcompatTarget: number | null
  migrated: true
}

export type MigrationProgressState = 'running' | 'completed' | 'error'

export type MigrationWorkId =
  | 'prepare'
  | 'open_worker'
  | 'backfill_metadata'
  | 'compatibility'
  | 'reopen_vault'

export interface MigrationProgressEvent {
  sessionId: string
  state: MigrationProgressState
  workId: MigrationWorkId
  label: string
  detail?: string
  progress: number
  completedWorkIds: MigrationWorkId[]
}

export interface SelectVaultPathResponse {
  vaultPath: string | null
}

export interface CheckVaultPathsExistRequest {
  vaultPaths: string[]
}

export interface CheckVaultPathsExistResponse {
  existing: string[]
}

export interface CloseVaultRequest {
  sessionId?: string
}

export interface CloseVaultResponse {
  closed: true
}

export interface Caption {
  id: string
  imageId: string
  type: string
  text: string
  normalizedText: string
}

export interface TagSummary {
  type: string
  text: string
  normalizedText: string
  imageCount: number
  imageIds: string[]
}

export interface Category {
  id: string
  title: string
  imageCount?: number
}

export interface GalleryFilters {
  sort: 'newest' | 'oldest' | 'caption_asc' | 'caption_desc'
  createdWithin: 'any' | '24h' | '7d' | '30d' | '365d'
  categoryMode: 'any' | 'categorized' | 'uncategorized' | 'selected_any' | 'selected_all'
  categoryIds: string[]
  search?: string
  captionType?: string
  captionText?: string
}

export interface Thumbnail {
  id: string
  imageId: string
  mimeType: string
  width: number
  height: number
  thumbnail: Uint8Array
  createdAt: string
  primaryCaption?: string
  searchText?: string
  captions: Caption[]
  categories: Category[]
}

export interface ThumbnailPageRequest {
  sessionId: string
  limit: number
  offset?: number
  categoryId?: string
  imageIds?: string[]
  filters?: Partial<GalleryFilters>
  includeThumbnailBytes?: boolean
}

export interface ThumbnailPage {
  items: Thumbnail[]
  limit: number
  offset: number
  total?: number
  nextOffset?: number
}

export interface FullImageRequest {
  sessionId: string
  imageId: string
  includeMetadata?: boolean
}

export interface FullImage {
  imageId: string
  mimeType: string
  width?: number
  height?: number
  data: Uint8Array
  metadata?: NovelAIMetadata
}

export interface CopyFullImageRequest {
  sessionId: string
  imageId: string
}

export interface CopyFullImageResponse {
  copied: true
}

export interface ImageMetadataRequest {
  sessionId: string
  imageId: string
}

export interface InsertImageRequest {
  sessionId: string
  imageId?: string
  metadataCommentJson: string
  imageType: string
  image: Uint8Array
  thumbnail: Uint8Array
  createdAt?: number
}

export interface InsertImageResponse {
  imageId: string
}

export interface DeleteImageRequest {
  sessionId: string
  imageId: string
}

export interface DeleteImageResponse {
  deleted: boolean
}

export interface AddCategoryRequest {
  sessionId: string
  title: string
}

export interface AddCategoryResponse {
  categoryId: string
}

export interface DeleteCategoryRequest {
  sessionId: string
  categoryId: string
}

export interface DeleteCategoryResponse {
  deleted: boolean
}

export interface AssignCategoryRequest {
  sessionId: string
  imageId: string
  categoryId: string
}

export interface AssignCategoryResponse {
  assigned: true
}

export interface NovelAIPromptCaption {
  charCaption?: string
  char_caption?: string
  undesiredContent?: string
  undesired_content?: string
  caption?: string
  base_caption?: string
  centers?: unknown
  characters?: NovelAIPromptCaption[]
  charCaptions?: NovelAIPromptCaption[]
  char_captions?: NovelAIPromptCaption[]
}

export interface NovelAIPromptStructure {
  caption?: NovelAIPromptCaption
  characters?: NovelAIPromptCaption[]
  [key: string]: unknown
}

export interface NovelAIMetadata {
  prompt?: string
  negativePrompt?: string
  uc?: string
  undesiredContent?: string
  characterPrompts?: NovelAICharacterPrompt[]
  legacyUnifiedCharacters?: boolean
  seed?: number | string
  steps?: number
  width?: number
  height?: number
  sampler?: string
  scale?: number
  cfgScale?: number
  requestType?: string
  signedHash?: string
  promptStructure?: NovelAIPromptStructure
  referenceInformationExtractedMultiple?: unknown[]
  referenceStrengthMultiple?: unknown[]
  directorReferenceStrength?: number
  controlnetStrength?: number
  loraUnetWeights?: unknown[]
  loraClipWeights?: unknown[]
  version?: number | string
  extra: Record<string, unknown>
}

export interface NovelAICharacterPrompt {
  index: number
  prompt?: string
  undesiredContent?: string
  centers?: unknown
}

export interface ImportPreviewRequest {
  sessionId?: string
  filePath: string
}

export interface ImportPreview {
  filePath: string
  fileName: string
  mimeType?: string
  width?: number
  height?: number
  createdAt?: string
  metadataCommentJson?: string
  metadata: NovelAIMetadata | null
  captions: Caption[]
  thumbnail?: Uint8Array
  canImport: boolean
  error?: string
}

export interface SelectImportFileResponse {
  filePath: string | null
}

export interface ImportImageFileRequest {
  sessionId: string
  filePath: string
}

export interface ImportImageFileResponse {
  imageId: string
  preview: ImportPreview
}

export interface BulkIngestFolder {
  folderPath: string
  uploadPath: string
}

export interface BulkIngestFolderRequest {
  folderPath: string
}

export interface BulkIngestScanRequest {
  folderPath: string
}

export interface BulkIngestScanRow extends ImportPreview {
  relativePath: string
  supported: boolean
}

export interface BulkIngestScanResponse {
  folderPath: string
  rows: BulkIngestScanRow[]
}

export interface BulkIngestCleanupResponse {
  cleaned: boolean
}

export interface BulkIngestDropFilesRequest {
  folderPath: string
  filePaths: string[]
}

export interface BulkIngestDropFilesResponse {
  copied: number
  skipped: number
}

export interface NaiVaultApi {
  createVault(request: CreateVaultRequest): Promise<VaultSession>
  openVault(request: OpenVaultRequest): Promise<VaultSession>
  closeVault(request?: CloseVaultRequest): Promise<CloseVaultResponse>
  getSession(): Promise<VaultSession | null>
  migrateVaultSchema(request: MigrateVaultSchemaRequest): Promise<MigrateVaultSchemaResponse>
  onMigrationProgress(listener: (event: MigrationProgressEvent) => void): () => void
  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage>
  loadCaptions(sessionId: string): Promise<Caption[]>
  loadTagSummaries(sessionId: string): Promise<TagSummary[]>
  loadCategories(sessionId: string): Promise<Category[]>
  loadFullImage(request: FullImageRequest): Promise<FullImage>
  loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null>
  copyFullImage(request: CopyFullImageRequest): Promise<CopyFullImageResponse>
  insertImage(request: InsertImageRequest): Promise<InsertImageResponse>
  deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse>
  addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse>
  deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse>
  assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse>
  selectCreateVaultPath(): Promise<SelectVaultPathResponse>
  selectOpenVaultPath(): Promise<SelectVaultPathResponse>
  checkVaultPathsExist(request: CheckVaultPathsExistRequest): Promise<CheckVaultPathsExistResponse>
  selectImportFile(): Promise<SelectImportFileResponse>
  previewImport(request: ImportPreviewRequest): Promise<ImportPreview>
  importImageFile(request: ImportImageFileRequest): Promise<ImportImageFileResponse>
  createBulkIngestFolder(): Promise<BulkIngestFolder>
  openBulkIngestFolder(request: BulkIngestFolderRequest): Promise<void>
  scanBulkIngestFolder(request: BulkIngestScanRequest): Promise<BulkIngestScanResponse>
  cleanupBulkIngestFolder(request: BulkIngestFolderRequest): Promise<BulkIngestCleanupResponse>
  dropFilesToBulkIngestFolder(
    request: BulkIngestDropFilesRequest
  ): Promise<BulkIngestDropFilesResponse>
}

export type NaiVaultApiResult<T> = Promise<NaiVaultResult<T>>
