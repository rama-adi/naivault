import { ipcRenderer, type IpcRenderer, type IpcRendererEvent } from 'electron'
import {
  naivaultIpcChannels,
  type AddCategoryRequest,
  type AddCategoryResponse,
  type AssignCategoryRequest,
  type AssignCategoryResponse,
  type BulkIngestCleanupResponse,
  type BulkIngestDropFilesRequest,
  type BulkIngestDropFilesResponse,
  type BulkIngestFolder,
  type BulkIngestFolderRequest,
  type BulkIngestScanRequest,
  type BulkIngestScanResponse,
  type ImageCaptionsRequest,
  type TagImageIdsRequest,
  type ThumbnailCaption,
  type Category,
  type CheckVaultPathsExistRequest,
  type CheckVaultPathsExistResponse,
  type CloseVaultRequest,
  type CloseVaultResponse,
  type CompressVaultRequest,
  type CompressVaultResponse,
  type CopyFullImageRequest,
  type CopyFullImageResponse,
  type CreateVaultRequest,
  type DeleteCategoryRequest,
  type DeleteCategoryResponse,
  type DeleteImageRequest,
  type DeleteImageResponse,
  type FullImage,
  type FullImageRequest,
  type GetVaultCompressionRequest,
  type ImageMetadataRequest,
  type ImportImageFileRequest,
  type ImportImageFileResponse,
  type ImportPreview,
  type ImportPreviewRequest,
  type InsertImageRequest,
  type InsertImageResponse,
  type MigrateVaultSchemaRequest,
  type MigrateVaultSchemaResponse,
  type NaiVaultApi,
  type NovelAIMetadata,
  type OpenVaultRequest,
  type OpenVaultsChangedEvent,
  type OpenVaultsState,
  type SetActiveVaultRequest,
  type GetVaultServerRequest,
  type VerifyRemoteVaultRequest,
  type VerifyRemoteVaultResponse,
  type RebuildTagsRequest,
  type RebuildTagsResponse,
  type SelectImportFileResponse,
  type SelectImportFilesResponse,
  type NovelAiConfig,
  type NovelAiDownload,
  type NovelAiFileChooser,
  type InsertNovelAiImagesRequest,
  type InsertNovelAiImagesResponse,
  type ResolveNovelAiFileChooserRequest,
  type SetNovelAiConfigRequest,
  type BulkIngestPreviewFilesRequest,
  type BulkIngestTrashSourcesRequest,
  type BulkIngestTrashSourcesResponse,
  type SelectVaultPathResponse,
  type TagSummary,
  type ThumbnailPage,
  type ThumbnailPageRequest,
  type VaultCompressionConfig,
  type VaultSession,
  type ConnectRemoteVaultRequest,
  type DiscoveredRemoteVault,
  type LockVaultServerRequest,
  type ScanRemoteVaultsRequest,
  type StartVaultServerRequest,
  type StopVaultServerRequest,
  type UnlockVaultServerRequest,
  type UpdateVaultServerAccessRequest,
  type VaultServerInfo
} from '../../shared'
import { createIpcCaller, type Invoke } from './ipc-client'

export function createNaiVaultPreloadApi(
  invoke: Invoke,
  eventSource: Pick<IpcRenderer, 'on' | 'removeListener'> = ipcRenderer
): NaiVaultApi {
  const call = createIpcCaller(invoke)
  const subscribe = <T>(channel: string, listener: (event: T) => void): (() => void) => {
    const handler = (_event: IpcRendererEvent, payload: T): void => listener(payload)
    eventSource.on(channel, handler)
    return () => {
      eventSource.removeListener(channel, handler)
    }
  }

  return {
    createVault: (request: CreateVaultRequest) =>
      call<VaultSession>(naivaultIpcChannels.createVault, request),
    openVault: (request: OpenVaultRequest) =>
      call<VaultSession>(naivaultIpcChannels.openVault, request),
    closeVault: (request?: CloseVaultRequest) =>
      call<CloseVaultResponse>(naivaultIpcChannels.closeVault, request),
    closeAllVaults: () => call<CloseVaultResponse>(naivaultIpcChannels.closeAllVaults),
    getSession: () => call<VaultSession | null>(naivaultIpcChannels.getSession),
    listOpenVaults: () => call<OpenVaultsState>(naivaultIpcChannels.listOpenVaults),
    setActiveVault: (request: SetActiveVaultRequest) =>
      call<OpenVaultsState>(naivaultIpcChannels.setActiveVault, request),
    onOpenVaultsChanged: (listener: (event: OpenVaultsChangedEvent) => void) =>
      subscribe(naivaultIpcChannels.openVaultsChanged, listener),
    connectRemoteVault: (request: ConnectRemoteVaultRequest) =>
      call<VaultSession>(naivaultIpcChannels.connectRemoteVault, request),
    verifyRemoteVault: (request: VerifyRemoteVaultRequest) =>
      call<VerifyRemoteVaultResponse>(naivaultIpcChannels.verifyRemoteVault, request),
    scanRemoteVaults: (request?: ScanRemoteVaultsRequest) =>
      call<DiscoveredRemoteVault[]>(naivaultIpcChannels.scanRemoteVaults, request),
    getVaultServer: (request?: GetVaultServerRequest) =>
      call<VaultServerInfo>(naivaultIpcChannels.getVaultServer, request),
    startVaultServer: (request: StartVaultServerRequest) =>
      call<VaultServerInfo>(naivaultIpcChannels.startVaultServer, request),
    stopVaultServer: (request: StopVaultServerRequest) =>
      call<VaultServerInfo>(naivaultIpcChannels.stopVaultServer, request),
    updateVaultServerAccess: (request: UpdateVaultServerAccessRequest) =>
      call<VaultServerInfo>(naivaultIpcChannels.updateVaultServerAccess, request),
    lockVaultServer: (request: LockVaultServerRequest) =>
      call<void>(naivaultIpcChannels.lockVaultServer, request),
    unlockVaultServer: (request: UnlockVaultServerRequest) =>
      call<VaultSession>(naivaultIpcChannels.unlockVaultServer, request),
    getVaultCompression: (request: GetVaultCompressionRequest) =>
      call<VaultCompressionConfig>(naivaultIpcChannels.getVaultCompression, request),
    compressVault: (request: CompressVaultRequest) =>
      call<CompressVaultResponse>(naivaultIpcChannels.compressVault, request),
    onCompressionProgress: (listener) =>
      subscribe(naivaultIpcChannels.compressVaultProgress, listener),
    onVaultChanged: (listener) => {
      // Register the listener before starting the pump so its first push cannot be missed.
      const unsubscribe = subscribe(naivaultIpcChannels.vaultChanged, listener)
      void invoke(naivaultIpcChannels.watchVaultChanges)
      return () => {
        unsubscribe()
        void invoke(naivaultIpcChannels.unwatchVaultChanges)
      }
    },
    // Delivered to renderers subscribed through onVaultChanged, which the gallery
    // cache does for the app's lifetime.
    onSessionLost: (listener) => subscribe(naivaultIpcChannels.sessionLost, listener),
    listNovelAiDownloads: () => call<NovelAiDownload[]>(naivaultIpcChannels.listNovelAiDownloads),
    clearNovelAiDownloads: () => call<NovelAiDownload[]>(naivaultIpcChannels.clearNovelAiDownloads),
    getNovelAiConfig: (sessionId: string) =>
      call<NovelAiConfig>(naivaultIpcChannels.getNovelAiConfig, sessionId),
    setNovelAiConfig: (request: SetNovelAiConfigRequest) =>
      call<NovelAiConfig>(naivaultIpcChannels.setNovelAiConfig, request),
    insertNovelAiImages: (request: InsertNovelAiImagesRequest) =>
      call<InsertNovelAiImagesResponse>(naivaultIpcChannels.insertNovelAiImages, request),
    onNovelAiDownload: (listener) =>
      subscribe(naivaultIpcChannels.novelAiDownloadUpdated, listener),
    resolveNovelAiFileChooser: (request: ResolveNovelAiFileChooserRequest) =>
      call<void>(naivaultIpcChannels.resolveNovelAiFileChooser, request),
    onNovelAiFileChooser: (listener: (chooser: NovelAiFileChooser) => void) =>
      subscribe(naivaultIpcChannels.novelAiFileChooserOpened, listener),
    migrateVaultSchema: (request: MigrateVaultSchemaRequest) =>
      call<MigrateVaultSchemaResponse>(naivaultIpcChannels.migrateVaultSchema, request),
    onMigrationProgress: (listener) =>
      subscribe(naivaultIpcChannels.migrateVaultSchemaProgress, listener),
    rebuildTags: (request: RebuildTagsRequest) =>
      call<RebuildTagsResponse>(naivaultIpcChannels.rebuildTags, request),
    onTagRebuildProgress: (listener) =>
      subscribe(naivaultIpcChannels.rebuildTagsProgress, listener),
    loadThumbnailPage: (request: ThumbnailPageRequest) =>
      call<ThumbnailPage>(naivaultIpcChannels.loadThumbnailPage, request),
    loadImageCaptions: (request: ImageCaptionsRequest) =>
      call<ThumbnailCaption[]>(naivaultIpcChannels.loadImageCaptions, request),
    loadTagSummaries: (sessionId: string) =>
      call<TagSummary[]>(naivaultIpcChannels.loadTagSummaries, sessionId),
    loadTagImageIds: (request: TagImageIdsRequest) =>
      call<string[]>(naivaultIpcChannels.loadTagImageIds, request),
    loadCategories: (sessionId: string) =>
      call<Category[]>(naivaultIpcChannels.loadCategories, sessionId),
    loadFullImage: (request: FullImageRequest) =>
      call<FullImage>(naivaultIpcChannels.loadFullImage, request),
    loadImageMetadata: (request: ImageMetadataRequest) =>
      call<NovelAIMetadata | null>(naivaultIpcChannels.loadImageMetadata, request),
    copyFullImage: (request: CopyFullImageRequest) =>
      call<CopyFullImageResponse>(naivaultIpcChannels.copyFullImage, request),
    insertImage: (request: InsertImageRequest) =>
      call<InsertImageResponse>(naivaultIpcChannels.insertImage, request),
    deleteImage: (request: DeleteImageRequest) =>
      call<DeleteImageResponse>(naivaultIpcChannels.deleteImage, request),
    addCategory: (request: AddCategoryRequest) =>
      call<AddCategoryResponse>(naivaultIpcChannels.addCategory, request),
    deleteCategory: (request: DeleteCategoryRequest) =>
      call<DeleteCategoryResponse>(naivaultIpcChannels.deleteCategory, request),
    assignCategory: (request: AssignCategoryRequest) =>
      call<AssignCategoryResponse>(naivaultIpcChannels.assignCategory, request),
    selectCreateVaultPath: () =>
      call<SelectVaultPathResponse>(naivaultIpcChannels.selectCreateVaultPath),
    selectOpenVaultPath: () =>
      call<SelectVaultPathResponse>(naivaultIpcChannels.selectOpenVaultPath),
    selectImportFile: () => call<SelectImportFileResponse>(naivaultIpcChannels.selectImportFile),
    checkVaultPathsExist: (request: CheckVaultPathsExistRequest) =>
      call<CheckVaultPathsExistResponse>(naivaultIpcChannels.checkVaultPathsExist, request),
    previewImport: (request: ImportPreviewRequest) =>
      call<ImportPreview>(naivaultIpcChannels.previewImport, request),
    importImageFile: (request: ImportImageFileRequest) =>
      call<ImportImageFileResponse>(naivaultIpcChannels.importImageFile, request),
    selectImportFiles: () => call<SelectImportFilesResponse>(naivaultIpcChannels.selectImportFiles),
    selectBulkIngestFolder: () =>
      call<BulkIngestFolder | null>(naivaultIpcChannels.selectBulkIngestFolder),
    previewBulkIngestFiles: (request: BulkIngestPreviewFilesRequest) =>
      call<BulkIngestScanResponse>(naivaultIpcChannels.previewBulkIngestFiles, request),
    trashBulkIngestSources: (request: BulkIngestTrashSourcesRequest) =>
      call<BulkIngestTrashSourcesResponse>(naivaultIpcChannels.trashBulkIngestSources, request),
    createBulkIngestFolder: () =>
      call<BulkIngestFolder>(naivaultIpcChannels.createBulkIngestFolder),
    openBulkIngestFolder: (request: BulkIngestFolderRequest) =>
      call<void>(naivaultIpcChannels.openBulkIngestFolder, request),
    scanBulkIngestFolder: (request: BulkIngestScanRequest) =>
      call<BulkIngestScanResponse>(naivaultIpcChannels.scanBulkIngestFolder, request),
    cleanupBulkIngestFolder: (request: BulkIngestFolderRequest) =>
      call<BulkIngestCleanupResponse>(naivaultIpcChannels.cleanupBulkIngestFolder, request),
    dropFilesToBulkIngestFolder: (request: BulkIngestDropFilesRequest) =>
      call<BulkIngestDropFilesResponse>(naivaultIpcChannels.dropFilesToBulkIngestFolder, request)
  }
}
