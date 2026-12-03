import { createNaiVaultError } from '../../../shared/errors'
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
  ScanRemoteVaultsRequest,
  StartVaultServerRequest,
  TagRebuildProgressEvent,
  TagSummary,
  ThumbnailImage,
  ThumbnailPage,
  ThumbnailPageRequest,
  ThumbnailRequest,
  UpdateVaultServerAccessRequest,
  VaultCompressionConfig,
  VaultServerInfo,
  PairingStatus,
  PairedDevice,
  VaultSession
} from '../../../shared/types'
import type { VaultBackend } from '../backend'
import type { NativeHostScanResult } from '../backend/types'
import { FaultEngine, type FaultCallSubject, type FaultErrorFactory } from './fault-engine'

type BackendRequest =
  | AddCategoryRequest
  | AssignCategoryRequest
  | CompressVaultRequest
  | CreateVaultRequest
  | DeleteCategoryRequest
  | DeleteImageRequest
  | FullImageRequest
  | GetVaultCompressionRequest
  | ImageMetadataRequest
  | ImportPreviewRequest
  | InsertImageRequest
  | MigrateVaultSchemaRequest
  | OpenVaultRequest
  | RebuildTagsRequest
  | ScanRemoteVaultsRequest
  | StartVaultServerRequest
  | ThumbnailPageRequest
  | ThumbnailRequest
  | UpdateVaultServerAccessRequest
  | VaultSession

// Backends reject with plain NaiVault error envelopes (see createNaiVaultError
// call sites); injected faults look identical so asResult takes the production path.
const backendError: FaultErrorFactory = (code, cause) => createNaiVaultError(code, cause)

function subjectOf(request: BackendRequest | undefined): FaultCallSubject | undefined {
  if (!request) return undefined
  const properties = new Map(Object.entries(request))
  return (property) => properties.get(property)
}

/**
 * Wraps a live VaultBackend so the e2e harness can reject, delay, park, or
 * crash any call. Optional backend capabilities stay optional: a method the
 * inner backend lacks is also absent here, because callers feature-detect.
 */
export class FaultInjectingVaultBackend implements VaultBackend {
  getVaultServer?: () => Promise<VaultServerInfo>
  startVaultServer?: (request: StartVaultServerRequest) => Promise<VaultServerInfo>
  stopVaultServer?: () => Promise<VaultServerInfo>
  updateVaultServerAccess?: (request: UpdateVaultServerAccessRequest) => Promise<VaultServerInfo>
  scanRemoteHosts?: (request: ScanRemoteVaultsRequest) => Promise<NativeHostScanResult[]>
  validateHostedVaultPassword?: (password?: string) => Promise<boolean>
  getPairingStatus?: () => Promise<PairingStatus>
  setPairingRequired?: (required: boolean) => Promise<PairingStatus>
  listPairedDevices?: () => Promise<PairedDevice[]>
  removePairedDevice?: (deviceId: string) => Promise<boolean>
  waitForChanges?: (
    since?: number,
    timeoutMs?: number
  ) => Promise<{ changed: boolean; cursor: number }>
  onSessionLost?: (listener: (reason: string) => void) => () => void
  dispose?: () => Promise<void>
  whenIdle?: () => Promise<void>

  constructor(
    private readonly inner: VaultBackend,
    private readonly engine: FaultEngine,
    private readonly guardVaultPath: (vaultPath: string) => void = () => undefined
  ) {
    // Lifecycle notifications pass straight through; there is nothing to inject.
    this.onSessionLost = inner.onSessionLost?.bind(inner)
    this.dispose = inner.dispose?.bind(inner)
    this.whenIdle = inner.whenIdle?.bind(inner)
    const getVaultServer = inner.getVaultServer?.bind(inner)
    if (getVaultServer) {
      this.getVaultServer = () => this.run('getVaultServer', undefined, getVaultServer)
    }
    const startVaultServer = inner.startVaultServer?.bind(inner)
    if (startVaultServer) {
      this.startVaultServer = (request) =>
        this.run('startVaultServer', request, () => startVaultServer(request))
    }
    const stopVaultServer = inner.stopVaultServer?.bind(inner)
    if (stopVaultServer) {
      this.stopVaultServer = () => this.run('stopVaultServer', undefined, stopVaultServer)
    }
    const updateVaultServerAccess = inner.updateVaultServerAccess?.bind(inner)
    if (updateVaultServerAccess) {
      this.updateVaultServerAccess = (request) =>
        this.run('updateVaultServerAccess', request, () => updateVaultServerAccess(request))
    }
    const scanRemoteHosts = inner.scanRemoteHosts?.bind(inner)
    if (scanRemoteHosts) {
      this.scanRemoteHosts = (request) =>
        this.run('scanRemoteHosts', request, () => scanRemoteHosts(request))
    }
    const validateHostedVaultPassword = inner.validateHostedVaultPassword?.bind(inner)
    if (validateHostedVaultPassword) {
      this.validateHostedVaultPassword = (password) =>
        this.run('validateHostedVaultPassword', undefined, () =>
          validateHostedVaultPassword(password)
        )
    }
    const getPairingStatus = inner.getPairingStatus?.bind(inner)
    if (getPairingStatus) {
      this.getPairingStatus = () => this.run('getPairingStatus', undefined, getPairingStatus)
    }
    const setPairingRequired = inner.setPairingRequired?.bind(inner)
    if (setPairingRequired) {
      this.setPairingRequired = (required) =>
        this.run('setPairingRequired', undefined, () => setPairingRequired(required))
    }
    const listPairedDevices = inner.listPairedDevices?.bind(inner)
    if (listPairedDevices) {
      this.listPairedDevices = () => this.run('listPairedDevices', undefined, listPairedDevices)
    }
    const removePairedDevice = inner.removePairedDevice?.bind(inner)
    if (removePairedDevice) {
      this.removePairedDevice = (deviceId) =>
        this.run('removePairedDevice', undefined, () => removePairedDevice(deviceId))
    }
    const waitForChanges = inner.waitForChanges?.bind(inner)
    if (waitForChanges) {
      this.waitForChanges = (since, timeoutMs) =>
        this.run('waitForChanges', undefined, () => waitForChanges(since, timeoutMs))
    }
  }

  private run<T>(
    method: string,
    request: BackendRequest | undefined,
    proceed: () => Promise<T>
  ): Promise<T> {
    return this.engine.run(`backend.${method}`, subjectOf(request), proceed, backendError)
  }

  createVault(request: CreateVaultRequest): Promise<VaultSession> {
    return this.run('createVault', request, async () => {
      this.guardVaultPath(request.vaultPath)
      return this.inner.createVault(request)
    })
  }

  openVault(request: OpenVaultRequest): Promise<VaultSession> {
    return this.run('openVault', request, async () => {
      this.guardVaultPath(request.vaultPath)
      return this.inner.openVault(request)
    })
  }

  closeVault(session: VaultSession): Promise<void> {
    return this.run('closeVault', session, () => this.inner.closeVault(session))
  }

  getVaultCompression(request: GetVaultCompressionRequest): Promise<VaultCompressionConfig> {
    return this.run('getVaultCompression', request, () => this.inner.getVaultCompression(request))
  }

  compressVault(
    request: CompressVaultRequest,
    onProgress?: (event: CompressionProgressEvent) => void
  ): Promise<CompressVaultResponse> {
    return this.run('compressVault', request, () => this.inner.compressVault(request, onProgress))
  }

  migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse> {
    return this.run('migrateVaultSchema', request, () =>
      this.inner.migrateVaultSchema(request, onProgress)
    )
  }

  rebuildTags(
    request: RebuildTagsRequest,
    onProgress?: (event: TagRebuildProgressEvent) => void
  ): Promise<RebuildTagsResponse> {
    return this.run('rebuildTags', request, () => this.inner.rebuildTags(request, onProgress))
  }

  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    return this.run('loadThumbnailPage', request, () => this.inner.loadThumbnailPage(request))
  }

  loadThumbnail(request: ThumbnailRequest): Promise<ThumbnailImage> {
    return this.run('loadThumbnail', request, () => this.inner.loadThumbnail(request))
  }

  loadImageCaptions(request: ImageCaptionsRequest): Promise<ThumbnailCaption[]> {
    return this.run('loadImageCaptions', request, () => this.inner.loadImageCaptions(request))
  }

  loadTagSummaries(sessionId: string): Promise<TagSummary[]> {
    return this.run('loadTagSummaries', undefined, () => this.inner.loadTagSummaries(sessionId))
  }

  loadTagImageIds(request: TagImageIdsRequest): Promise<string[]> {
    return this.run('loadTagImageIds', request, () => this.inner.loadTagImageIds(request))
  }

  loadCategories(sessionId: string): Promise<Category[]> {
    return this.run('loadCategories', undefined, () => this.inner.loadCategories(sessionId))
  }

  loadFullImage(request: FullImageRequest): Promise<FullImage> {
    return this.run('loadFullImage', request, () => this.inner.loadFullImage(request))
  }

  loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    return this.run('loadImageMetadata', request, () => this.inner.loadImageMetadata(request))
  }

  insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    return this.run('insertImage', request, () => this.inner.insertImage(request))
  }

  deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    return this.run('deleteImage', request, () => this.inner.deleteImage(request))
  }

  addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    return this.run('addCategory', request, () => this.inner.addCategory(request))
  }

  deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    return this.run('deleteCategory', request, () => this.inner.deleteCategory(request))
  }

  assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    return this.run('assignCategory', request, () => this.inner.assignCategory(request))
  }

  previewImport(request: ImportPreviewRequest): Promise<ImportPreview> {
    return this.run('previewImport', request, () => this.inner.previewImport(request))
  }
}
