import { clipboard, dialog as electronDialog, nativeImage, shell } from 'electron'
import type { Clipboard, IpcMain, Shell } from 'electron'
import type {
  Caption,
  Category,
  CloseVaultRequest,
  CloseVaultResponse,
  CompressVaultRequest,
  CompressVaultResponse,
  CopyFullImageRequest,
  CopyFullImageResponse,
  CreateVaultRequest,
  AddCategoryRequest,
  AddCategoryResponse,
  DeleteCategoryRequest,
  DeleteCategoryResponse,
  DeleteImageRequest,
  DeleteImageResponse,
  AssignCategoryRequest,
  AssignCategoryResponse,
  FullImage,
  FullImageRequest,
  GetVaultCompressionRequest,
  ImageMetadataRequest,
  InsertImageRequest,
  InsertImageResponse,
  MigrateVaultSchemaRequest,
  MigrateVaultSchemaResponse,
  ImportPreview,
  ImportPreviewRequest,
  ImportImageFileRequest,
  ImportImageFileResponse,
  BulkIngestCleanupResponse,
  BulkIngestDropFilesRequest,
  BulkIngestDropFilesResponse,
  BulkIngestFolder,
  BulkIngestFolderRequest,
  BulkIngestScanRequest,
  BulkIngestScanResponse,
  BulkIngestPreviewFilesRequest,
  BulkIngestTrashSourcesRequest,
  BulkIngestTrashSourcesResponse,
  CheckVaultPathsExistRequest,
  CheckVaultPathsExistResponse,
  SelectImportFileResponse,
  SelectImportFilesResponse,
  SelectVaultPathResponse,
  NovelAIMetadata,
  OpenVaultRequest,
  RebuildTagsRequest,
  RebuildTagsResponse,
  TagSummary,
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
  DiscoveredRemoteVault,
  NovelAiConfig,
  NovelAiDownload,
  NovelAiFileChooserChoice,
  InsertNovelAiImagesRequest,
  InsertNovelAiImagesResponse,
  ResolveNovelAiFileChooserRequest,
  SetNovelAiConfigRequest
} from '../../../shared'
import { naivaultIpcChannels } from '../../../shared'
import {
  cleanupBulkIngestFolder,
  createBulkIngestFolder,
  dropFilesToBulkIngestFolder,
  openBulkIngestFolder,
  previewBulkIngestFiles,
  rememberSelectedBulkFolder,
  scanBulkIngestFolder,
  trashBulkIngestSources
} from '../import-support'
import { PlaceholderVaultBackend, type VaultBackend } from '../backend'
import { NaiVaultSessionService } from '../session'
import {
  checkVaultPathsExist,
  selectCreateVaultPath,
  selectImportFile,
  selectImportFiles,
  selectOpenVaultPath,
  type DialogApis
} from './dialog-handlers'
import { asResult } from './result'
import { inertNovelAiHost, type NovelAiHost } from '../novelai/controller'
import { createNaiVaultError } from '../../../shared/errors'

/**
 * The native Electron surface the IPC handlers depend on. Dependency injection
 * seam: tests pass fakes; production uses the real Electron modules.
 */
export interface NaiVaultNativeApis extends DialogApis {
  clipboard: Pick<Clipboard, 'writeImage'>
  nativeImage: typeof nativeImage
  /** Reveals bulk ingest folders and trashes imported sources on request. */
  shell: Pick<Shell, 'openPath' | 'trashItem'>
}

export const defaultNativeApis: NaiVaultNativeApis = {
  clipboard,
  dialog: electronDialog,
  nativeImage,
  shell
}

export interface NaiVaultIpcOptions {
  /** The embedded NovelAI capture pipeline; inert unless the app wires one in. */
  novelai?: NovelAiHost
}

export function registerNaiVaultIpcHandlers(
  ipcMain: Pick<IpcMain, 'handle'>,
  backend: VaultBackend = new PlaceholderVaultBackend(),
  nativeApis: NaiVaultNativeApis = defaultNativeApis,
  options: NaiVaultIpcOptions = {}
): NaiVaultSessionService {
  const service = new NaiVaultSessionService(backend)
  const novelai = options.novelai ?? inertNovelAiHost
  const activeSessionFor = (sessionId: string): VaultSession => {
    const session = service.getSession()
    if (!session || session.id !== sessionId) throw createNaiVaultError('closed_session')
    return session
  }

  ipcMain.handle(naivaultIpcChannels.createVault, (_event, request: CreateVaultRequest) =>
    asResult<[CreateVaultRequest], VaultSession>(service.createVault.bind(service), [request])
  )
  ipcMain.handle(naivaultIpcChannels.openVault, (_event, request: OpenVaultRequest) =>
    asResult<[OpenVaultRequest], VaultSession>(service.openVault.bind(service), [request])
  )
  ipcMain.handle(naivaultIpcChannels.closeVault, (_event, request?: CloseVaultRequest) =>
    asResult<[CloseVaultRequest | undefined], CloseVaultResponse>(
      service.closeVault.bind(service),
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.getSession, () =>
    asResult<[], VaultSession | null>(service.getSession.bind(service), [])
  )
  ipcMain.handle(
    naivaultIpcChannels.connectRemoteVault,
    (_event, request: ConnectRemoteVaultRequest) =>
      asResult<[ConnectRemoteVaultRequest], VaultSession>(
        service.connectRemoteVault.bind(service),
        [request]
      )
  )
  ipcMain.handle(
    naivaultIpcChannels.scanRemoteVaults,
    (_event, request?: ScanRemoteVaultsRequest) =>
      asResult<[ScanRemoteVaultsRequest | undefined], DiscoveredRemoteVault[]>(
        service.scanRemoteVaults.bind(service),
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.getVaultServer, () =>
    asResult<[], VaultServerInfo>(service.getVaultServer.bind(service), [])
  )
  ipcMain.handle(naivaultIpcChannels.startVaultServer, (_event, request: StartVaultServerRequest) =>
    asResult<[StartVaultServerRequest], VaultServerInfo>(service.startVaultServer.bind(service), [
      request
    ])
  )
  ipcMain.handle(naivaultIpcChannels.stopVaultServer, (_event, request: StopVaultServerRequest) =>
    asResult<[StopVaultServerRequest], VaultServerInfo>(service.stopVaultServer.bind(service), [
      request
    ])
  )
  ipcMain.handle(
    naivaultIpcChannels.updateVaultServerAccess,
    (_event, request: UpdateVaultServerAccessRequest) =>
      asResult<[UpdateVaultServerAccessRequest], VaultServerInfo>(
        service.updateVaultServerAccess.bind(service),
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.lockVaultServer, (_event, request: LockVaultServerRequest) =>
    asResult<[LockVaultServerRequest], void>(service.lockVaultServer.bind(service), [request])
  )
  ipcMain.handle(
    naivaultIpcChannels.unlockVaultServer,
    (_event, request: UnlockVaultServerRequest) =>
      asResult<[UnlockVaultServerRequest], VaultSession>(service.unlockVaultServer.bind(service), [
        request
      ])
  )
  ipcMain.handle(
    naivaultIpcChannels.getVaultCompression,
    (_event, request: GetVaultCompressionRequest) =>
      asResult<[GetVaultCompressionRequest], VaultCompressionConfig>(
        service.getVaultCompression.bind(service),
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.compressVault, (event, request: CompressVaultRequest) =>
    asResult<[CompressVaultRequest], CompressVaultResponse>(
      (compressionRequest) =>
        service.compressVault(compressionRequest, (progress) => {
          event.sender.send(naivaultIpcChannels.compressVaultProgress, progress)
        }),
      [request]
    )
  )
  ipcMain.handle(
    naivaultIpcChannels.migrateVaultSchema,
    (event, request: MigrateVaultSchemaRequest) =>
      asResult<[MigrateVaultSchemaRequest], MigrateVaultSchemaResponse>(
        (migrationRequest) =>
          service.migrateVaultSchema(migrationRequest, (progress) => {
            event.sender.send(naivaultIpcChannels.migrateVaultSchemaProgress, progress)
          }),
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.rebuildTags, (event, request: RebuildTagsRequest) =>
    asResult<[RebuildTagsRequest], RebuildTagsResponse>(
      (rebuildRequest) =>
        service.rebuildTags(rebuildRequest, (progress) => {
          event.sender.send(naivaultIpcChannels.rebuildTagsProgress, progress)
        }),
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.loadThumbnailPage, (_event, request: ThumbnailPageRequest) =>
    asResult<[ThumbnailPageRequest], ThumbnailPage>(service.loadThumbnailPage.bind(service), [
      request
    ])
  )
  ipcMain.handle(naivaultIpcChannels.loadCaptions, (_event, sessionId: string) =>
    asResult<[string], Caption[]>(service.loadCaptions.bind(service), [sessionId])
  )
  ipcMain.handle(naivaultIpcChannels.loadTagSummaries, (_event, sessionId: string) =>
    asResult<[string], TagSummary[]>(service.loadTagSummaries.bind(service), [sessionId])
  )
  ipcMain.handle(naivaultIpcChannels.loadCategories, (_event, sessionId: string) =>
    asResult<[string], Category[]>(service.loadCategories.bind(service), [sessionId])
  )
  ipcMain.handle(naivaultIpcChannels.loadFullImage, (_event, request: FullImageRequest) =>
    asResult<[FullImageRequest], FullImage>(service.loadFullImage.bind(service), [request])
  )
  ipcMain.handle(naivaultIpcChannels.loadImageMetadata, (_event, request: ImageMetadataRequest) =>
    asResult<[ImageMetadataRequest], NovelAIMetadata | null>(
      service.loadImageMetadata.bind(service),
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.copyFullImage, (_event, request: CopyFullImageRequest) =>
    asResult<[CopyFullImageRequest], CopyFullImageResponse>(
      async (copyRequest) => {
        const image = await service.loadFullImage(copyRequest)
        const clipboardImage = nativeApis.nativeImage.createFromBuffer(Buffer.from(image.data), {
          width: image.width,
          height: image.height
        })
        nativeApis.clipboard.writeImage(clipboardImage)
        return { copied: true }
      },
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.insertImage, (_event, request: InsertImageRequest) =>
    asResult<[InsertImageRequest], InsertImageResponse>(service.insertImage.bind(service), [
      request
    ])
  )
  ipcMain.handle(naivaultIpcChannels.deleteImage, (_event, request: DeleteImageRequest) =>
    asResult<[DeleteImageRequest], DeleteImageResponse>(service.deleteImage.bind(service), [
      request
    ])
  )
  ipcMain.handle(naivaultIpcChannels.addCategory, (_event, request: AddCategoryRequest) =>
    asResult<[AddCategoryRequest], AddCategoryResponse>(service.addCategory.bind(service), [
      request
    ])
  )
  ipcMain.handle(naivaultIpcChannels.deleteCategory, (_event, request: DeleteCategoryRequest) =>
    asResult<[DeleteCategoryRequest], DeleteCategoryResponse>(
      service.deleteCategory.bind(service),
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.assignCategory, (_event, request: AssignCategoryRequest) =>
    asResult<[AssignCategoryRequest], AssignCategoryResponse>(
      service.assignCategory.bind(service),
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.selectCreateVaultPath, () =>
    asResult<[], SelectVaultPathResponse>(() => selectCreateVaultPath(nativeApis), [])
  )
  ipcMain.handle(naivaultIpcChannels.selectOpenVaultPath, () =>
    asResult<[], SelectVaultPathResponse>(() => selectOpenVaultPath(nativeApis), [])
  )
  ipcMain.handle(naivaultIpcChannels.selectImportFile, () =>
    asResult<[], SelectImportFileResponse>(() => selectImportFile(nativeApis), [])
  )
  ipcMain.handle(naivaultIpcChannels.selectImportFiles, () =>
    asResult<[], SelectImportFilesResponse>(() => selectImportFiles(nativeApis), [])
  )
  ipcMain.handle(
    naivaultIpcChannels.checkVaultPathsExist,
    (_event, request: CheckVaultPathsExistRequest) =>
      asResult<[CheckVaultPathsExistRequest], CheckVaultPathsExistResponse>(checkVaultPathsExist, [
        request
      ])
  )
  ipcMain.handle(naivaultIpcChannels.previewImport, (_event, request: ImportPreviewRequest) =>
    asResult<[ImportPreviewRequest], ImportPreview>(service.previewImport.bind(service), [request])
  )
  ipcMain.handle(naivaultIpcChannels.importImageFile, (_event, request: ImportImageFileRequest) =>
    asResult<[ImportImageFileRequest], ImportImageFileResponse>(
      service.importImageFile.bind(service),
      [request]
    )
  )
  ipcMain.handle(naivaultIpcChannels.selectBulkIngestFolder, () =>
    asResult<[], BulkIngestFolder | null>(async () => {
      const result = await nativeApis.dialog.showOpenDialog({
        title: 'Choose bulk import folder',
        properties: ['openDirectory']
      })
      const folderPath = result.filePaths[0]
      if (result.canceled || !folderPath) return null
      rememberSelectedBulkFolder(folderPath)
      return { folderPath, uploadPath: folderPath, external: true }
    }, [])
  )
  ipcMain.handle(
    naivaultIpcChannels.previewBulkIngestFiles,
    (_event, request: BulkIngestPreviewFilesRequest) =>
      asResult<[BulkIngestPreviewFilesRequest], BulkIngestScanResponse>(previewBulkIngestFiles, [
        request
      ])
  )
  ipcMain.handle(
    naivaultIpcChannels.trashBulkIngestSources,
    (_event, request: BulkIngestTrashSourcesRequest) =>
      asResult<[BulkIngestTrashSourcesRequest], BulkIngestTrashSourcesResponse>(
        (trashRequest) => trashBulkIngestSources(trashRequest, nativeApis.shell),
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.createBulkIngestFolder, () =>
    asResult<[], BulkIngestFolder>(createBulkIngestFolder, [])
  )
  ipcMain.handle(
    naivaultIpcChannels.openBulkIngestFolder,
    (_event, request: BulkIngestFolderRequest) =>
      asResult<[BulkIngestFolderRequest], void>(
        (folderRequest) => openBulkIngestFolder(folderRequest, nativeApis.shell),
        [request]
      )
  )
  ipcMain.handle(
    naivaultIpcChannels.scanBulkIngestFolder,
    (_event, request: BulkIngestScanRequest) =>
      asResult<[BulkIngestScanRequest], BulkIngestScanResponse>(scanBulkIngestFolder, [request])
  )
  ipcMain.handle(
    naivaultIpcChannels.cleanupBulkIngestFolder,
    (_event, request: BulkIngestFolderRequest) =>
      asResult<[BulkIngestFolderRequest], BulkIngestCleanupResponse>(cleanupBulkIngestFolder, [
        request
      ])
  )
  ipcMain.handle(
    naivaultIpcChannels.dropFilesToBulkIngestFolder,
    (_event, request: BulkIngestDropFilesRequest) =>
      asResult<[BulkIngestDropFilesRequest], BulkIngestDropFilesResponse>(
        dropFilesToBulkIngestFolder,
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.listNovelAiDownloads, () =>
    asResult<[], NovelAiDownload[]>(() => novelai.listDownloads(), [])
  )
  ipcMain.handle(naivaultIpcChannels.clearNovelAiDownloads, () =>
    asResult<[], NovelAiDownload[]>(() => novelai.clearDownloads(), [])
  )
  ipcMain.handle(naivaultIpcChannels.getNovelAiConfig, (_event, sessionId: string) =>
    asResult<[string], NovelAiConfig>((id) => novelai.getConfig(activeSessionFor(id)), [sessionId])
  )
  ipcMain.handle(naivaultIpcChannels.setNovelAiConfig, (_event, request: SetNovelAiConfigRequest) =>
    asResult<[SetNovelAiConfigRequest], NovelAiConfig>(
      (payload) =>
        novelai.setConfig(
          activeSessionFor(payload?.sessionId),
          parseNovelAiConfig(payload?.config)
        ),
      [request]
    )
  )
  ipcMain.handle(
    naivaultIpcChannels.insertNovelAiImages,
    (_event, request: InsertNovelAiImagesRequest) =>
      asResult<[InsertNovelAiImagesRequest], InsertNovelAiImagesResponse>(
        (payload) =>
          novelai.insertImages(
            activeSessionFor(payload?.sessionId),
            payload?.page === 'inspect' ? 'inspect' : 'image',
            parseIdList(payload?.imageIds)
          ),
        [request]
      )
  )
  ipcMain.handle(
    naivaultIpcChannels.resolveNovelAiFileChooser,
    (_event, request: ResolveNovelAiFileChooserRequest) =>
      asResult<[ResolveNovelAiFileChooserRequest], void>(
        (payload) =>
          novelai.resolveFileChooser(
            activeSessionFor(payload?.sessionId),
            isString(payload?.chooserId) ? payload.chooserId : '',
            parseFileChooserChoice(payload?.choice)
          ),
        [request]
      )
  )
  ipcMain.handle(naivaultIpcChannels.watchVaultChanges, (event) => {
    service.watchVaultChanges(event.sender)
  })
  ipcMain.handle(naivaultIpcChannels.unwatchVaultChanges, (event) => {
    service.unwatchVaultChanges(event.sender)
  })

  return service
}

/** Renderer payloads are untrusted: keep only well-formed category ids. */
function parseNovelAiConfig(config: NovelAiConfig | undefined): NovelAiConfig {
  return { autoCategoryIds: parseIdList(config?.autoCategoryIds) }
}

function parseIdList(ids: string[] | undefined): string[] {
  return Array.isArray(ids) ? ids.filter(isString) : []
}

/** Anything unrecognised is a cancel: the page must never receive files by accident. */
function parseFileChooserChoice(
  choice: NovelAiFileChooserChoice | undefined
): NovelAiFileChooserChoice {
  if (choice?.kind === 'system') return { kind: 'system' }
  if (choice?.kind === 'vault') return { kind: 'vault', imageIds: parseIdList(choice.imageIds) }
  return { kind: 'cancel' }
}

// Structured clone keeps strings primitive, so the prototype identifies them exactly.
function isString(value: string | null | undefined): value is string {
  return value !== null && value !== undefined && Object.getPrototypeOf(value) === String.prototype
}
