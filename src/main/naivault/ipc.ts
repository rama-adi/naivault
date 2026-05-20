import { clipboard, dialog, nativeImage } from 'electron'
import type { IpcMain } from 'electron'
import { existsSync } from 'node:fs'
import { normalizeNaiVaultError } from '../../shared/errors'
import type {
  Caption,
  Category,
  CloseVaultRequest,
  CloseVaultResponse,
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
  CheckVaultPathsExistRequest,
  CheckVaultPathsExistResponse,
  SelectImportFileResponse,
  SelectVaultPathResponse,
  NaiVaultResult,
  NovelAIMetadata,
  OpenVaultRequest,
  TagSummary,
  ThumbnailPage,
  ThumbnailPageRequest,
  VaultSession
} from '../../shared'
import { naivaultIpcChannels } from '../../shared'
import {
  cleanupBulkIngestFolder,
  createBulkIngestFolder,
  dropFilesToBulkIngestFolder,
  openBulkIngestFolder,
  scanBulkIngestFolder
} from './import-support'
import { PlaceholderVaultBackend, type VaultBackend } from './backend'
import { NaiVaultSessionService } from './session'

type Handler<TArgs extends unknown[], TValue> = (...args: TArgs) => Promise<TValue> | TValue

async function asResult<TArgs extends unknown[], TValue>(
  handler: Handler<TArgs, TValue>,
  args: TArgs
): Promise<NaiVaultResult<TValue>> {
  try {
    return { ok: true, value: await handler(...args) }
  } catch (error) {
    return { ok: false, error: normalizeNaiVaultError(error) }
  }
}

export function registerNaiVaultIpcHandlers(
  ipcMain: Pick<IpcMain, 'handle'>,
  backend: VaultBackend = new PlaceholderVaultBackend()
): NaiVaultSessionService {
  const service = new NaiVaultSessionService(backend)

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
        const clipboardImage = nativeImage.createFromBuffer(Buffer.from(image.data), {
          width: image.width,
          height: image.height
        })
        clipboard.writeImage(clipboardImage)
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
    asResult<[], SelectVaultPathResponse>(selectCreateVaultPath, [])
  )
  ipcMain.handle(naivaultIpcChannels.selectOpenVaultPath, () =>
    asResult<[], SelectVaultPathResponse>(selectOpenVaultPath, [])
  )
  ipcMain.handle(naivaultIpcChannels.selectImportFile, () =>
    asResult<[], SelectImportFileResponse>(selectImportFile, [])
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
  ipcMain.handle(naivaultIpcChannels.createBulkIngestFolder, () =>
    asResult<[], BulkIngestFolder>(createBulkIngestFolder, [])
  )
  ipcMain.handle(
    naivaultIpcChannels.openBulkIngestFolder,
    (_event, request: BulkIngestFolderRequest) =>
      asResult<[BulkIngestFolderRequest], void>(openBulkIngestFolder, [request])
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

  return service
}

async function selectCreateVaultPath(): Promise<SelectVaultPathResponse> {
  const result = await dialog.showSaveDialog({
    title: 'Create NaiVault Vault',
    defaultPath: 'naivault.naivl',
    filters: [{ name: 'NaiVault vaults', extensions: ['naivl'] }],
    properties: ['createDirectory', 'showOverwriteConfirmation']
  })
  return { vaultPath: result.canceled ? null : (result.filePath ?? null) }
}

async function selectOpenVaultPath(): Promise<SelectVaultPathResponse> {
  const result = await dialog.showOpenDialog({
    title: 'Open NaiVault Vault',
    properties: ['openFile'],
    filters: [{ name: 'NaiVault vaults', extensions: ['naivl'] }]
  })
  return { vaultPath: result.canceled ? null : (result.filePaths[0] ?? null) }
}

function checkVaultPathsExist(request: CheckVaultPathsExistRequest): CheckVaultPathsExistResponse {
  const existing = request.vaultPaths.filter(
    (vaultPath) => typeof vaultPath === 'string' && vaultPath.length > 0 && existsSync(vaultPath)
  )
  return { existing }
}

async function selectImportFile(): Promise<SelectImportFileResponse> {
  const result = await dialog.showOpenDialog({
    properties: ['openFile'],
    filters: [{ name: 'PNG images with NovelAI metadata', extensions: ['png'] }]
  })
  return { filePath: result.canceled ? null : (result.filePaths[0] ?? null) }
}
