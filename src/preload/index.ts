import { contextBridge, ipcRenderer, type IpcRenderer, type IpcRendererEvent } from 'electron'
import { electronAPI } from '@electron-toolkit/preload'
import {
  NaiVaultApiError,
  unwrapNaiVaultResult,
  type CloseVaultRequest,
  type CloseVaultResponse,
  type CopyFullImageRequest,
  type CopyFullImageResponse,
  type CreateVaultRequest,
  type AddCategoryRequest,
  type AddCategoryResponse,
  type DeleteCategoryRequest,
  type DeleteCategoryResponse,
  type DeleteImageRequest,
  type DeleteImageResponse,
  type AssignCategoryRequest,
  type AssignCategoryResponse,
  type BulkIngestCleanupResponse,
  type BulkIngestDropFilesRequest,
  type BulkIngestDropFilesResponse,
  type BulkIngestFolder,
  type BulkIngestFolderRequest,
  type BulkIngestScanRequest,
  type BulkIngestScanResponse,
  type CheckVaultPathsExistRequest,
  type CheckVaultPathsExistResponse,
  type FullImage,
  type FullImageRequest,
  type ImageMetadataRequest,
  type InsertImageRequest,
  type InsertImageResponse,
  type ImportImageFileRequest,
  type ImportImageFileResponse,
  type ImportPreview,
  type ImportPreviewRequest,
  type MigrateVaultSchemaRequest,
  type MigrateVaultSchemaResponse,
  type MigrationProgressEvent,
  type NaiVaultApi,
  type NaiVaultResult,
  type NovelAIMetadata,
  type OpenVaultRequest,
  type SelectVaultPathResponse,
  type SelectImportFileResponse,
  type TagSummary,
  type ThumbnailPage,
  type ThumbnailPageRequest,
  type VaultSession,
  type Caption,
  type Category,
  naivaultIpcChannels
} from '../shared'

// Custom APIs for renderer
const api = {}

type Invoke = IpcRenderer['invoke']

export function createNaiVaultPreloadApi(invoke: Invoke): NaiVaultApi {
  const call = async <T>(channel: string, ...args: unknown[]): Promise<T> => {
    const result = (await invoke(channel, ...args)) as NaiVaultResult<T>
    return unwrapNaiVaultResult(result)
  }

  return {
    createVault: (request: CreateVaultRequest) =>
      call<VaultSession>(naivaultIpcChannels.createVault, request),
    openVault: (request: OpenVaultRequest) =>
      call<VaultSession>(naivaultIpcChannels.openVault, request),
    closeVault: (request?: CloseVaultRequest) =>
      call<CloseVaultResponse>(naivaultIpcChannels.closeVault, request),
    getSession: () => call<VaultSession | null>(naivaultIpcChannels.getSession),
    migrateVaultSchema: (request: MigrateVaultSchemaRequest) =>
      call<MigrateVaultSchemaResponse>(naivaultIpcChannels.migrateVaultSchema, request),
    onMigrationProgress: (listener: (event: MigrationProgressEvent) => void) => {
      const handler = (_event: IpcRendererEvent, progress: MigrationProgressEvent): void =>
        listener(progress)
      ipcRenderer.on(naivaultIpcChannels.migrateVaultSchemaProgress, handler)
      return () =>
        ipcRenderer.removeListener(naivaultIpcChannels.migrateVaultSchemaProgress, handler)
    },
    loadThumbnailPage: (request: ThumbnailPageRequest) =>
      call<ThumbnailPage>(naivaultIpcChannels.loadThumbnailPage, request),
    loadCaptions: (sessionId: string) =>
      call<Caption[]>(naivaultIpcChannels.loadCaptions, sessionId),
    loadTagSummaries: (sessionId: string) =>
      call<TagSummary[]>(naivaultIpcChannels.loadTagSummaries, sessionId),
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

const naivault = createNaiVaultPreloadApi(ipcRenderer.invoke.bind(ipcRenderer))

// Use `contextBridge` APIs to expose Electron APIs to
// renderer only if context isolation is enabled, otherwise
// just add to the DOM global.
if (process.contextIsolated) {
  try {
    contextBridge.exposeInMainWorld('electron', electronAPI)
    contextBridge.exposeInMainWorld('api', api)
    contextBridge.exposeInMainWorld('naivault', naivault)
  } catch (error) {
    console.error(error)
  }
} else if (typeof window !== 'undefined') {
  // @ts-ignore (define in dts)
  window.electron = electronAPI
  // @ts-ignore (define in dts)
  window.api = api
  // @ts-ignore (define in dts)
  window.naivault = naivault
}

export { NaiVaultApiError }
