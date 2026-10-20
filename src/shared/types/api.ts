import type { NaiVaultResult } from '../errors'
import type { SessionLostEvent, VaultChangedEvent } from './ipc'
import type {
  AssignCategoryRequest,
  AssignCategoryResponse,
  AddCategoryRequest,
  AddCategoryResponse,
  Category,
  DeleteCategoryRequest,
  DeleteCategoryResponse,
  ImageCaptionsRequest,
  TagImageIdsRequest,
  TagSummary,
  ThumbnailCaption,
  ThumbnailPage,
  ThumbnailPageRequest
} from './gallery'
import type {
  BulkIngestCleanupResponse,
  BulkIngestDropFilesRequest,
  BulkIngestDropFilesResponse,
  BulkIngestFolder,
  BulkIngestFolderRequest,
  BulkIngestScanRequest,
  BulkIngestPreviewFilesRequest,
  BulkIngestScanResponse,
  BulkIngestTrashSourcesRequest,
  BulkIngestTrashSourcesResponse
} from './bulk-ingest'
import type {
  CompressVaultRequest,
  CompressVaultResponse,
  CompressionProgressEvent,
  GetVaultCompressionRequest,
  VaultCompressionConfig
} from './compression'
import type {
  CloseVaultRequest,
  CloseVaultResponse,
  CreateVaultRequest,
  CheckVaultPathsExistRequest,
  CheckVaultPathsExistResponse,
  OpenVaultRequest,
  OpenVaultsChangedEvent,
  OpenVaultsState,
  SelectVaultPathResponse,
  SetActiveVaultRequest,
  VaultSession
} from './vault'
import type {
  CopyFullImageRequest,
  CopyFullImageResponse,
  DeleteImageRequest,
  DeleteImageResponse,
  FullImage,
  FullImageRequest,
  ImageMetadataRequest,
  InsertImageRequest,
  InsertImageResponse
} from './image'
import type {
  ImportImageFileRequest,
  ImportImageFileResponse,
  ImportPreview,
  ImportPreviewRequest,
  SelectImportFileResponse,
  SelectImportFilesResponse
} from './import'
import type {
  MigrateVaultSchemaRequest,
  MigrateVaultSchemaResponse,
  MigrationProgressEvent
} from './migration'
import type { NovelAIMetadata } from './novelai'
import type {
  NovelAiCaptureVault,
  NovelAiConfig,
  NovelAiDownload,
  NovelAiFileChooser,
  InsertNovelAiImagesRequest,
  InsertNovelAiImagesResponse,
  ResolveNovelAiFileChooserRequest,
  SetNovelAiConfigRequest
} from './novelai-embed'
import type {
  RebuildTagsRequest,
  RebuildTagsResponse,
  TagRebuildProgressEvent
} from './tag-rebuild'
import type {
  ConnectRemoteVaultRequest,
  DiscoveredRemoteVault,
  GetPairingStatusRequest,
  GetVaultServerRequest,
  ListPairedDevicesRequest,
  LockVaultServerRequest,
  PairedDevice,
  PairingStatus,
  RemovePairedDeviceRequest,
  RemovePairedDeviceResponse,
  ScanRemoteVaultsRequest,
  SetPairingRequiredRequest,
  StartVaultServerRequest,
  StopVaultServerRequest,
  UnlockVaultServerRequest,
  UpdateVaultServerAccessRequest,
  VaultServerInfo,
  VerifyRemoteVaultRequest,
  VerifyRemoteVaultResponse
} from './server'

export interface NaiVaultApi {
  createVault(request: CreateVaultRequest): Promise<VaultSession>
  openVault(request: OpenVaultRequest): Promise<VaultSession>
  closeVault(request?: CloseVaultRequest): Promise<CloseVaultResponse>
  /** Closes every open vault, including locked hosted ones. */
  closeAllVaults(): Promise<CloseVaultResponse>
  /** The active vault, or null when no unlocked vault is open. */
  getSession(): Promise<VaultSession | null>
  listOpenVaults(): Promise<OpenVaultsState>
  setActiveVault(request: SetActiveVaultRequest): Promise<OpenVaultsState>
  onOpenVaultsChanged(listener: (event: OpenVaultsChangedEvent) => void): () => void
  connectRemoteVault(request: ConnectRemoteVaultRequest): Promise<VaultSession>
  verifyRemoteVault(request: VerifyRemoteVaultRequest): Promise<VerifyRemoteVaultResponse>
  scanRemoteVaults(request?: ScanRemoteVaultsRequest): Promise<DiscoveredRemoteVault[]>
  getVaultServer(request?: GetVaultServerRequest): Promise<VaultServerInfo>
  startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo>
  stopVaultServer(request: StopVaultServerRequest): Promise<VaultServerInfo>
  updateVaultServerAccess(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo>
  lockVaultServer(request: LockVaultServerRequest): Promise<void>
  unlockVaultServer(request: UnlockVaultServerRequest): Promise<VaultSession>
  /** Hosted (local) vaults only; remote sessions reject with `not_implemented`. */
  getPairingStatus(request?: GetPairingStatusRequest): Promise<PairingStatus>
  /** Turning pairing on ends every client session on the vault's server. */
  setPairingRequired(request: SetPairingRequiredRequest): Promise<PairingStatus>
  listPairedDevices(request?: ListPairedDevicesRequest): Promise<PairedDevice[]>
  removePairedDevice(request: RemovePairedDeviceRequest): Promise<RemovePairedDeviceResponse>
  getVaultCompression(request: GetVaultCompressionRequest): Promise<VaultCompressionConfig>
  compressVault(request: CompressVaultRequest): Promise<CompressVaultResponse>
  onCompressionProgress(listener: (event: CompressionProgressEvent) => void): () => void
  onVaultChanged(listener: (event: VaultChangedEvent) => void): () => void
  onSessionLost(listener: (event: SessionLostEvent) => void): () => void
  listNovelAiDownloads(): Promise<NovelAiDownload[]>
  clearNovelAiDownloads(): Promise<NovelAiDownload[]>
  getNovelAiConfig(sessionId: string): Promise<NovelAiConfig>
  setNovelAiConfig(request: SetNovelAiConfigRequest): Promise<NovelAiConfig>
  getNovelAiCaptureVault(): Promise<NovelAiCaptureVault>
  setNovelAiCaptureVault(request: NovelAiCaptureVault): Promise<NovelAiCaptureVault>
  /** Hands vault images to an embedded NovelAI page, original bytes and metadata intact. */
  insertNovelAiImages(request: InsertNovelAiImagesRequest): Promise<InsertNovelAiImagesResponse>
  onNovelAiDownload(listener: (download: NovelAiDownload) => void): () => void
  /** Answers a file chooser the NovelAI page opened (see onNovelAiFileChooser). */
  resolveNovelAiFileChooser(request: ResolveNovelAiFileChooserRequest): Promise<void>
  onNovelAiFileChooser(listener: (chooser: NovelAiFileChooser) => void): () => void
  migrateVaultSchema(request: MigrateVaultSchemaRequest): Promise<MigrateVaultSchemaResponse>
  onMigrationProgress(listener: (event: MigrationProgressEvent) => void): () => void
  rebuildTags(request: RebuildTagsRequest): Promise<RebuildTagsResponse>
  onTagRebuildProgress(listener: (event: TagRebuildProgressEvent) => void): () => void
  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage>
  loadImageCaptions(request: ImageCaptionsRequest): Promise<ThumbnailCaption[]>
  loadTagSummaries(sessionId: string): Promise<TagSummary[]>
  /** One tag's images, newest first. */
  loadTagImageIds(request: TagImageIdsRequest): Promise<string[]>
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
  selectImportFiles(): Promise<SelectImportFilesResponse>
  selectBulkIngestFolder(): Promise<BulkIngestFolder | null>
  previewBulkIngestFiles(request: BulkIngestPreviewFilesRequest): Promise<BulkIngestScanResponse>
  trashBulkIngestSources(
    request: BulkIngestTrashSourcesRequest
  ): Promise<BulkIngestTrashSourcesResponse>
  createBulkIngestFolder(): Promise<BulkIngestFolder>
  openBulkIngestFolder(request: BulkIngestFolderRequest): Promise<void>
  scanBulkIngestFolder(request: BulkIngestScanRequest): Promise<BulkIngestScanResponse>
  cleanupBulkIngestFolder(request: BulkIngestFolderRequest): Promise<BulkIngestCleanupResponse>
  dropFilesToBulkIngestFolder(
    request: BulkIngestDropFilesRequest
  ): Promise<BulkIngestDropFilesResponse>
}

export type NaiVaultApiResult<T> = Promise<NaiVaultResult<T>>
