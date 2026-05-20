import { createRequire } from 'node:module'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { randomUUID } from 'node:crypto'
import { Worker } from 'node:worker_threads'
import { createNaiVaultError, type NaiVaultErrorCode } from '../../shared/errors'
import {
  attachNovelAiMetadataToPng,
  generateThumbnailPayload,
  parseNovelAiMetadata,
  parsePng,
  stripNovelAiMetadataFromPng,
  THUMBNAIL_MAX_BYTES,
  THUMBNAIL_MAX_EDGE
} from './import-support'
import type {
  AddCategoryRequest,
  AddCategoryResponse,
  Caption,
  Category,
  CreateVaultRequest,
  DeleteCategoryRequest,
  DeleteCategoryResponse,
  DeleteImageRequest,
  DeleteImageResponse,
  AssignCategoryRequest,
  AssignCategoryResponse,
  FullImage,
  FullImageRequest,
  GalleryFilters,
  ImageMetadataRequest,
  InsertImageRequest,
  InsertImageResponse,
  ImportPreview,
  ImportPreviewRequest,
  MigrateVaultSchemaRequest,
  MigrateVaultSchemaResponse,
  MigrationProgressEvent,
  MigrationWorkId,
  NovelAIMetadata,
  OpenVaultRequest,
  TagSummary,
  ThumbnailPage,
  ThumbnailPageRequest,
  VaultSession
} from '../../shared/types'

export interface VaultBackend {
  createVault(request: CreateVaultRequest): Promise<VaultSession>
  openVault(request: OpenVaultRequest): Promise<VaultSession>
  closeVault(session: VaultSession): Promise<void>
  migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse>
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
}

export class PlaceholderVaultBackend implements VaultBackend {
  async createVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async openVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async closeVault(): Promise<void> {
    return
  }

  async migrateVaultSchema(): Promise<MigrateVaultSchemaResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async loadThumbnailPage(): Promise<ThumbnailPage> {
    throw createNaiVaultError('not_implemented')
  }

  async loadCaptions(): Promise<Caption[]> {
    throw createNaiVaultError('not_implemented')
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    throw createNaiVaultError('not_implemented')
  }

  async loadCategories(): Promise<Category[]> {
    throw createNaiVaultError('not_implemented')
  }

  async loadFullImage(): Promise<FullImage> {
    throw createNaiVaultError('not_implemented')
  }

  async loadImageMetadata(): Promise<NovelAIMetadata | null> {
    throw createNaiVaultError('not_implemented')
  }

  async insertImage(): Promise<InsertImageResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async deleteImage(): Promise<DeleteImageResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async addCategory(): Promise<AddCategoryResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async deleteCategory(): Promise<DeleteCategoryResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async assignCategory(): Promise<AssignCategoryResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async previewImport(): Promise<ImportPreview> {
    throw createNaiVaultError('not_implemented')
  }
}

interface NativeVaultStore {
  close(): void
  schemaVersion(): number
  needsSchemaMigration(): boolean
  backcompatTarget(): number | null
  migrateToV2(backcompatTarget?: number | null): number
  migrateToV2Batch(backcompatTarget: number | null | undefined, limit: number): NativeMigrationBatch
  loadThumbnailPage(limit: number, offset: number, categoryId?: string): NativeThumbnailPage
  loadThumbnailSummaryPage(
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

interface NativeVaultStoreConstructor {
  createVault(vaultPath: string, lockMode: 'open' | 'password', password?: string): NativeVaultStore
  openVault(vaultPath: string, password?: string): NativeVaultStore
}

interface NativeModule {
  NativeVaultStore: NativeVaultStoreConstructor
}

interface NativeCaption {
  id: string
  imageId?: string
  text: string
  captionType: string
}

interface NativeTagSummary {
  text: string
  captionType: string
  imageCount: number
  imageIds: string[]
}

interface NativeCategory {
  id: string
  title: string
  imageCount?: number
}

interface NativeThumbnail {
  id: string
  thumbnail: Uint8Array
  createdAt: number
  captions: NativeCaption[]
  categories: NativeCategory[]
}

interface NativeThumbnailPage {
  items: NativeThumbnail[]
  total: number
  nextOffset?: number
}

interface NativeThumbnailSummary {
  id: string
  createdAt: number
  primaryCaption?: string
  searchText: string
  categories: NativeCategory[]
}

interface NativeThumbnailSummaryPage {
  items: NativeThumbnailSummary[]
  total: number
  nextOffset?: number
}

interface NativeMigrationBatch {
  schemaVersion: number
  processed: number
  remaining: number
  total: number
  finalized: boolean
}

type WorkerProgressMessage =
  | { kind: 'opened' }
  | ({
      kind: 'batch'
    } & NativeMigrationBatch)

interface WorkerMigrationRequest {
  vaultPath: string
  password?: string
  backcompatTarget: number | null
  batchSize: number
  nativeModuleCandidates: string[]
}

interface NativeFullImage {
  imageId: string
  mimeType: string
  data: Uint8Array
  createdAt: number
}

const BACKEND_FULL_IMAGE_CACHE_LIMIT = 4
const BACKEND_FULL_IMAGE_CACHE_BYTES = 256 * 1024 * 1024
const BACKEND_THUMBNAIL_CACHE_LIMIT = 2000
const BACKEND_THUMBNAIL_CACHE_BYTES = 64 * 1024 * 1024
const LEGACY_THUMBNAIL_THRESHOLD_BYTES = THUMBNAIL_MAX_BYTES
const LEGACY_THUMBNAIL_REPAIR_PAGE_SIZE = 8
const LEGACY_THUMBNAIL_REPAIR_DELAY_MS = 75
const FULL_IMAGE_URGENT_WINDOW_MS = 1000
const FAST_MIGRATION_BATCH_SIZE = 2048
const SAFE_MIGRATION_BATCH_SIZE = 256

const requireNative = createRequire(import.meta.url)

export function loadNativeModule(): NativeModule {
  const candidates = nativeModuleCandidates()
  const errors: unknown[] = []

  for (const modulePath of candidates) {
    try {
      return requireNative(modulePath) as NativeModule
    } catch (error) {
      errors.push(error)
    }
  }

  throw new Error(
    `Unable to load NaiVault native module from ${candidates.join(', ')}. ` +
      `Run "pnpm native:build" before tests or app startup. ${formatLoadErrors(errors)}`
  )
}

function nativeModuleCandidates(): string[] {
  const configuredPath = process.env['NAIVAULT_NATIVE_MODULE']
  return configuredPath
    ? [configuredPath]
    : [
        join(process.cwd(), 'native/naivault-node'),
        ...packagedNativeModuleCandidates(process.resourcesPath)
      ]
}

function packagedNativeModuleCandidates(resourcesPath: string | undefined): string[] {
  if (!resourcesPath) return []
  return [
    join(resourcesPath, 'app.asar/native/naivault-node'),
    join(resourcesPath, 'app/native/naivault-node')
  ]
}

function formatLoadErrors(errors: unknown[]): string {
  return errors
    .map((error) => (error instanceof Error ? error.message : String(error)))
    .filter(Boolean)
    .join(' | ')
}

function migrateVaultInWorker(
  request: WorkerMigrationRequest,
  onProgress: (message: WorkerProgressMessage) => void
): Promise<number> {
  return new Promise((resolve, reject) => {
    const worker = new Worker(migrationWorkerSource(), {
      eval: true,
      workerData: request
    })

    worker.on(
      'message',
      (message: WorkerProgressMessage | { kind: 'done'; schemaVersion: number }) => {
        if (message.kind === 'done') {
          resolve(message.schemaVersion)
          return
        }
        onProgress(message)
      }
    )
    worker.on('error', reject)
    worker.on('exit', (code) => {
      if (code !== 0) reject(new Error(`Migration worker exited with code ${code}`))
    })
  })
}

function migrationWorkerSource(): string {
  return `
    const { parentPort, workerData } = require('node:worker_threads')

    function loadNativeModule(candidates) {
      const errors = []
      for (const candidate of candidates) {
        try {
          return require(candidate)
        } catch (error) {
          errors.push(error && error.message ? error.message : String(error))
        }
      }
      throw new Error('Unable to load NaiVault native module in migration worker: ' + errors.join(' | '))
    }

    const native = loadNativeModule(workerData.nativeModuleCandidates)
    const store = native.NativeVaultStore.openVault(workerData.vaultPath, workerData.password)
    parentPort.postMessage({ kind: 'opened' })

    try {
      let lastBatch
      do {
        lastBatch = store.migrateToV2Batch(workerData.backcompatTarget, workerData.batchSize)
        parentPort.postMessage({ kind: 'batch', ...lastBatch })
      } while (!lastBatch.finalized)
      store.close()
      parentPort.postMessage({ kind: 'done', schemaVersion: lastBatch.schemaVersion })
    } catch (error) {
      try { store.close() } catch {}
      throw error
    }
  `
}

export class NativeVaultBackend implements VaultBackend {
  private native: NativeVaultStore | null = null
  private vaultPath: string | null = null
  private lockMode: VaultSession['lockMode'] | null = null
  private password: string | undefined
  private legacyRepairGeneration = 0
  private fullImageUrgentUntil = 0
  private readonly fullImageCache = new BackendFullImageCache(
    BACKEND_FULL_IMAGE_CACHE_LIMIT,
    BACKEND_FULL_IMAGE_CACHE_BYTES
  )
  private readonly thumbnailCache = new BackendThumbnailCache(
    BACKEND_THUMBNAIL_CACHE_LIMIT,
    BACKEND_THUMBNAIL_CACHE_BYTES
  )

  constructor(private readonly nativeModule: NativeModule = loadNativeModule()) {}

  async createVault(request: CreateVaultRequest): Promise<VaultSession> {
    if (request.lockMode === 'password' && !request.password) {
      throw createNaiVaultError('missing_password')
    }
    if (request.lockMode === 'open' && request.password) {
      throw createNaiVaultError('unexpected_password')
    }

    this.closeCurrent()

    try {
      this.native = this.nativeModule.NativeVaultStore.createVault(
        request.vaultPath,
        request.lockMode,
        request.password
      )
      this.vaultPath = request.vaultPath
      this.lockMode = request.lockMode
      this.password = request.password
      this.stopLegacyThumbnailRepair()
      const session = createSession(request.vaultPath, request.lockMode)
      session.schemaVersion = this.native.schemaVersion()
      session.backcompatTarget = this.native.backcompatTarget()
      session.needsMigration = false
      return session
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async openVault(request: OpenVaultRequest): Promise<VaultSession> {
    if (!existsSync(request.vaultPath)) throw createNaiVaultError('missing_file')

    this.closeCurrent()

    try {
      this.native = this.nativeModule.NativeVaultStore.openVault(
        request.vaultPath,
        request.password
      )
      this.vaultPath = request.vaultPath
      this.lockMode = request.password ? 'password' : 'open'
      this.password = request.password
      const session = createSession(request.vaultPath, request.password ? 'password' : 'open')
      session.schemaVersion = this.native.schemaVersion()
      session.backcompatTarget = this.native.backcompatTarget()
      session.needsMigration = this.native.needsSchemaMigration()
      this.scheduleLegacyThumbnailRepair()
      return session
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async closeVault(): Promise<void> {
    this.closeCurrent()
  }

  async migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse> {
    const vaultPath = this.vaultPath
    const lockMode = this.lockMode
    if (!vaultPath || !lockMode) throw createNaiVaultError('closed_session')

    try {
      const backcompatTarget = request.backcompatTarget
      const completedWorkIds = new Set<MigrationWorkId>()
      const emit = (
        workId: MigrationWorkId,
        label: string,
        progress: number,
        detail?: string,
        state: MigrationProgressEvent['state'] = 'running'
      ): void => {
        if (state === 'completed') completedWorkIds.add(workId)
        onProgress?.({
          sessionId: request.sessionId,
          state,
          workId,
          label,
          detail,
          progress,
          completedWorkIds: [...completedWorkIds]
        })
      }

      emit('prepare', 'Preparing vault for migration', 0)
      this.closeNativeHandle()
      emit('prepare', 'Prepared vault for migration', 0, undefined, 'completed')
      emit('open_worker', 'Opening migration worker', 0)

      let latestMigrationProgress = 0
      const workerRequest = {
        vaultPath,
        password: lockMode === 'password' ? this.password : undefined,
        backcompatTarget,
        nativeModuleCandidates: nativeModuleCandidates()
      }
      const handleWorkerProgress = (message: WorkerProgressMessage): void => {
        if (message.kind === 'opened') {
          emit('open_worker', 'Migration worker opened vault', 0, undefined, 'completed')
        }
        if (message.kind === 'batch') {
          const progress =
            message.total > 0 ? Math.round((message.processed / message.total) * 100) : 100
          latestMigrationProgress = progress
          emit(
            'backfill_metadata',
            'Migrating image metadata',
            progress,
            `${message.processed.toLocaleString()} of ${message.total.toLocaleString()} images migrated`,
            message.finalized ? 'completed' : 'running'
          )
          if (message.finalized) {
            emit(
              'compatibility',
              backcompatTarget === null
                ? 'Discarded legacy v1 metadata'
                : 'Preserved v1 compatibility data',
              100,
              backcompatTarget === null
                ? 'Legacy v1 caption data was cleared and the vault was compacted.'
                : 'Legacy v1 caption data is still maintained for older builds.',
              'completed'
            )
          }
        }
      }

      let schemaVersion: number
      try {
        schemaVersion = await migrateVaultInWorker(
          { ...workerRequest, batchSize: FAST_MIGRATION_BATCH_SIZE },
          handleWorkerProgress
        )
      } catch (fastError) {
        emit(
          'backfill_metadata',
          'Retrying migration with smaller batches',
          latestMigrationProgress,
          'The fast migration worker stopped before completion. Already migrated images will be skipped.',
          'running'
        )
        try {
          schemaVersion = await migrateVaultInWorker(
            { ...workerRequest, batchSize: SAFE_MIGRATION_BATCH_SIZE },
            handleWorkerProgress
          )
        } catch (safeError) {
          throw new Error(
            `Fast migration failed: ${errorSummary(fastError)}; fallback migration failed: ${errorSummary(safeError)}`
          )
        }
      }

      emit('reopen_vault', 'Reopening migrated vault', 100)
      this.native = this.nativeModule.NativeVaultStore.openVault(vaultPath, this.password)
      this.vaultPath = vaultPath
      this.lockMode = lockMode
      this.clearRuntimeCaches()
      emit('reopen_vault', 'Reopened migrated vault', 100, undefined, 'completed')
      return { schemaVersion, backcompatTarget, migrated: true }
    } catch (error) {
      if (!this.native && vaultPath) {
        try {
          this.native = this.nativeModule.NativeVaultStore.openVault(vaultPath, this.password)
          this.vaultPath = vaultPath
          this.lockMode = lockMode
        } catch {
          this.vaultPath = null
          this.lockMode = null
          this.password = undefined
        }
      }
      throw mapNativeError(error)
    }
  }

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    try {
      const native = this.requireNative()
      const offset = request.offset ?? 0
      const includeThumbnailBytes = request.includeThumbnailBytes !== false
      if (request.imageIds) {
        const cachedItems: ThumbnailPage['items'][number][] = []
        const missingIds: string[] = []
        for (const id of request.imageIds) {
          const cached = this.thumbnailCache.get(id)
          if (cached && (includeThumbnailBytes ? cached.thumbnail.byteLength > 0 : true)) {
            cachedItems.push(cached)
          } else {
            missingIds.push(id)
          }
        }

        let loadedItems: ThumbnailPage['items'][number][] = []
        let total = cachedItems.length
        let nextOffset = request.offset

        if (missingIds.length > 0) {
          const page = native.loadThumbnailsByIds(missingIds, request.limit, offset)
          const items = includeThumbnailBytes
            ? await this.compactLegacyThumbnailItems(page.items)
            : page.items
          loadedItems = items.map((item) => mapThumbnail(item, includeThumbnailBytes))
          total += page.total
          nextOffset = page.nextOffset

          if (includeThumbnailBytes) {
            for (const item of loadedItems) {
              this.thumbnailCache.set(item.imageId, item)
            }
          }
        } else {
          total = request.imageIds.length
          nextOffset = undefined
        }

        const itemMap = new Map<string, ThumbnailPage['items'][number]>()
        for (const item of cachedItems) itemMap.set(item.imageId, item)
        for (const item of loadedItems) itemMap.set(item.imageId, item)

        const orderedItems = request.imageIds
          .map((id) => itemMap.get(id))
          .filter((item): item is ThumbnailPage['items'][number] => item !== undefined)

        return {
          items: orderedItems,
          limit: request.limit,
          offset,
          total,
          nextOffset
        }
      }
      if (request.filters) {
        const captionImageIds =
          request.filters.captionText && request.filters.captionType && !includeThumbnailBytes
            ? new Set(
                native.findImageIdsByCaption(
                  request.filters.captionType,
                  request.filters.captionText.trim().toLowerCase()
                )
              )
            : null
        const items = (
          includeThumbnailBytes
            ? await this.compactLegacyThumbnailItems(
                loadAllNativeThumbnails(native, request.categoryId)
              )
            : loadAllNativeThumbnailSummaries(native, request.categoryId)
        )
          .map((item) =>
            includeThumbnailBytes
              ? mapThumbnail(item as NativeThumbnail, true)
              : mapThumbnailSummary(item as NativeThumbnailSummary)
          )
          .filter((item) => thumbnailMatchesFilters(item, request.filters ?? {}))
          .filter((item) => !captionImageIds || captionImageIds.has(item.imageId))
          .sort((a, b) => compareThumbnails(a, b, request.filters?.sort ?? 'newest'))
        const pageItems = items.slice(offset, offset + request.limit)
        const nextOffset = offset + pageItems.length
        return {
          items: pageItems,
          limit: request.limit,
          offset,
          total: items.length,
          nextOffset: nextOffset < items.length ? nextOffset : undefined
        }
      }
      if (!includeThumbnailBytes) {
        const summaryPage = native.loadThumbnailSummaryPage(
          request.limit,
          offset,
          request.categoryId
        )
        return {
          items: summaryPage.items.map(mapThumbnailSummary),
          limit: request.limit,
          offset,
          total: summaryPage.total,
          nextOffset: summaryPage.nextOffset
        }
      }
      const page = native.loadThumbnailPage(request.limit, offset, request.categoryId)
      const items = includeThumbnailBytes
        ? await this.compactLegacyThumbnailItems(page.items)
        : page.items
      const mappedItems = items.map((item) => mapThumbnail(item, includeThumbnailBytes))
      if (includeThumbnailBytes) {
        for (const item of mappedItems) {
          this.thumbnailCache.set(item.imageId, item)
        }
      }
      return {
        items: mappedItems,
        limit: request.limit,
        offset,
        total: page.total,
        nextOffset: page.nextOffset
      }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadCaptions(): Promise<Caption[]> {
    try {
      return this.requireNative()
        .loadCaptions()
        .map((caption) => mapCaption(caption))
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    try {
      return this.requireNative().loadTagSummaries().map(mapTagSummary)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadCategories(): Promise<Category[]> {
    try {
      return this.requireNative().loadCategories().map(mapCategory)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    try {
      this.markFullImageUrgent()
      const cached = request.includeMetadata ? null : this.fullImageCache.get(request.imageId)
      if (cached) return cached
      const full = this.requireNative().loadFullImage(request.imageId)
      const metadataJson = request.includeMetadata
        ? this.requireNative().loadImageMetadata(request.imageId)
        : null
      const data =
        full.mimeType === 'image/png' && metadataJson
          ? attachNovelAiMetadataToPng(toUint8Array(full.data), metadataJson)
          : toUint8Array(full.data)
      const image = {
        imageId: full.imageId,
        mimeType: full.mimeType,
        data
      }
      if (!request.includeMetadata) this.fullImageCache.set(request.imageId, image)
      this.markFullImageUrgent()
      return image
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    try {
      const native = this.requireNative()
      const metadataJson = native.loadImageMetadata(request.imageId)
      if (metadataJson) return parseNovelAiMetadata(metadataJson)
      // V1 vaults have no v2_image_metadata row; reconstruct from captions.
      const captions = native.loadImageCaptions(request.imageId)
      return metadataFromNativeCaptions(captions)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    try {
      const image =
        request.imageType === 'image/png'
          ? stripNovelAiMetadataFromPng(request.image, request.metadataCommentJson)
          : request.image
      const thumbnail =
        request.imageType === 'image/png'
          ? stripNovelAiMetadataFromPng(request.thumbnail, request.metadataCommentJson)
          : request.thumbnail
      const imageId = this.requireNative().insertImage(
        request.imageId,
        request.metadataCommentJson,
        request.imageType,
        image,
        thumbnail,
        request.createdAt
      )
      this.fullImageCache.delete(imageId)
      this.thumbnailCache.delete(imageId)
      return { imageId }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    try {
      const deleted = this.requireNative().deleteImage(request.imageId)
      if (deleted) {
        this.fullImageCache.delete(request.imageId)
        this.thumbnailCache.delete(request.imageId)
      }
      return { deleted }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    try {
      return { categoryId: this.requireNative().addCategory(request.title) }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    try {
      return { deleted: this.requireNative().deleteCategory(request.categoryId) }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    try {
      this.requireNative().assignCategory(request.imageId, request.categoryId)
      return { assigned: true }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async previewImport(): Promise<ImportPreview> {
    throw createNaiVaultError('not_implemented')
  }

  private requireNative(): NativeVaultStore {
    if (!this.native) throw createNaiVaultError('closed_session')
    return this.native
  }

  private closeCurrent(): void {
    this.stopLegacyThumbnailRepair()
    this.fullImageCache.clear()
    this.thumbnailCache.clear()
    this.closeNativeHandle()
    this.vaultPath = null
    this.lockMode = null
    this.password = undefined
  }

  private closeNativeHandle(): void {
    if (!this.native) return
    this.native.close()
    this.native = null
  }

  clearRuntimeCaches(): void {
    this.stopLegacyThumbnailRepair()
    this.fullImageCache.clear()
    this.thumbnailCache.clear()
  }

  private markFullImageUrgent(): void {
    this.fullImageUrgentUntil = Date.now() + FULL_IMAGE_URGENT_WINDOW_MS
  }

  private stopLegacyThumbnailRepair(): void {
    this.legacyRepairGeneration += 1
  }

  private scheduleLegacyThumbnailRepair(): void {
    const generation = ++this.legacyRepairGeneration
    setTimeout(() => {
      void this.repairLegacyThumbnails(generation)
    }, LEGACY_THUMBNAIL_REPAIR_DELAY_MS)
  }

  private async repairLegacyThumbnails(generation: number): Promise<void> {
    let offset = 0
    while (this.native && generation === this.legacyRepairGeneration) {
      await this.waitForFullImageUrgencyToPass(generation)
      if (!this.native || generation !== this.legacyRepairGeneration) return

      const page = this.native.loadThumbnailPage(LEGACY_THUMBNAIL_REPAIR_PAGE_SIZE, offset)
      await this.compactLegacyThumbnailItems(page.items)

      if (typeof page.nextOffset !== 'number') return
      offset = page.nextOffset
      await delay(LEGACY_THUMBNAIL_REPAIR_DELAY_MS)
    }
  }

  private async waitForFullImageUrgencyToPass(generation: number): Promise<void> {
    while (
      this.native &&
      generation === this.legacyRepairGeneration &&
      Date.now() < this.fullImageUrgentUntil
    ) {
      await delay(Math.max(16, this.fullImageUrgentUntil - Date.now()))
    }
  }

  private async compactLegacyThumbnailItems(items: NativeThumbnail[]): Promise<NativeThumbnail[]> {
    for (const item of items) {
      const compacted = await this.compactLegacyThumbnail(item)
      if (compacted) item.thumbnail = compacted
    }
    return items
  }

  private async compactLegacyThumbnail(item: NativeThumbnail): Promise<Uint8Array | null> {
    if (item.thumbnail.byteLength <= LEGACY_THUMBNAIL_THRESHOLD_BYTES) return null

    try {
      const dimensions = parsePng(item.thumbnail)
      if (
        item.thumbnail.byteLength <= LEGACY_THUMBNAIL_THRESHOLD_BYTES &&
        dimensions.width <= THUMBNAIL_MAX_EDGE &&
        dimensions.height <= THUMBNAIL_MAX_EDGE
      ) {
        return null
      }
      const thumbnail = await generateThumbnailPayload(item.thumbnail, 'image/png', dimensions)
      if (thumbnail.byteLength >= item.thumbnail.byteLength) return null
      if (this.native?.updateThumbnail(item.id, thumbnail)) return thumbnail
    } catch {
      return null
    }

    return null
  }
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

class BackendFullImageCache {
  private entries = new Map<string, { image: FullImage; bytes: number }>()
  private totalBytes = 0

  constructor(
    private readonly maxEntries: number,
    private readonly maxBytes: number
  ) {}

  get(imageId: string): FullImage | null {
    const entry = this.entries.get(imageId)
    if (!entry) return null
    this.entries.delete(imageId)
    this.entries.set(imageId, entry)
    return entry.image
  }

  set(imageId: string, image: FullImage): void {
    const existing = this.entries.get(imageId)
    if (existing) this.totalBytes -= existing.bytes
    const bytes = Math.max(1, image.data.byteLength)
    this.entries.set(imageId, { image, bytes })
    this.totalBytes += bytes
    this.evict()
  }

  delete(imageId: string): void {
    const entry = this.entries.get(imageId)
    if (!entry) return
    this.entries.delete(imageId)
    this.totalBytes -= entry.bytes
  }

  clear(): void {
    this.entries.clear()
    this.totalBytes = 0
  }

  private evict(): void {
    while (
      this.entries.size > this.maxEntries ||
      (this.totalBytes > this.maxBytes && this.entries.size > 1)
    ) {
      const oldest = this.entries.entries().next().value as
        | [string, { image: FullImage; bytes: number }]
        | undefined
      if (!oldest) return
      this.entries.delete(oldest[0])
      this.totalBytes -= oldest[1].bytes
    }
  }
}

class BackendThumbnailCache {
  private entries = new Map<string, { thumbnail: ThumbnailPage['items'][number]; bytes: number }>()
  private totalBytes = 0

  constructor(
    private readonly maxEntries: number,
    private readonly maxBytes: number
  ) {}

  get(imageId: string): ThumbnailPage['items'][number] | null {
    const entry = this.entries.get(imageId)
    if (!entry) return null
    this.entries.delete(imageId)
    this.entries.set(imageId, entry)
    return entry.thumbnail
  }

  set(imageId: string, thumbnail: ThumbnailPage['items'][number]): void {
    const existing = this.entries.get(imageId)
    if (existing) this.totalBytes -= existing.bytes
    const bytes = Math.max(1, thumbnail.thumbnail.byteLength)
    this.entries.set(imageId, { thumbnail, bytes })
    this.totalBytes += bytes
    this.evict()
  }

  delete(imageId: string): void {
    const entry = this.entries.get(imageId)
    if (!entry) return
    this.entries.delete(imageId)
    this.totalBytes -= entry.bytes
  }

  clear(): void {
    this.entries.clear()
    this.totalBytes = 0
  }

  private evict(): void {
    while (
      this.entries.size > this.maxEntries ||
      (this.totalBytes > this.maxBytes && this.entries.size > 1)
    ) {
      const oldest = this.entries.entries().next().value as
        | [string, { thumbnail: ThumbnailPage['items'][number]; bytes: number }]
        | undefined
      if (!oldest) return
      this.entries.delete(oldest[0])
      this.totalBytes -= oldest[1].bytes
    }
  }
}

function createSession(vaultPath: string, lockMode: VaultSession['lockMode']): VaultSession {
  return {
    id: randomUUID(),
    vaultPath,
    lockMode,
    openedAt: new Date().toISOString()
  }
}

function metadataFromNativeCaptions(captions: NativeCaption[]): NovelAIMetadata | null {
  if (captions.length === 0) return null
  const join = (type: string): string | undefined => {
    const matches = captions
      .filter((caption) => caption.captionType === type)
      .map((caption) => caption.text)
    return matches.length > 0 ? matches.join(', ') : undefined
  }
  const prompt = join('generic')
  const undesiredContent = join('undesired')
  const charaPrompt = join('chara')
  const charaUndesired = join('chara_undesired')
  const characterPrompts =
    charaPrompt !== undefined || charaUndesired !== undefined
      ? [{ index: 0, prompt: charaPrompt, undesiredContent: charaUndesired }]
      : undefined
  if (!prompt && !undesiredContent && !characterPrompts) return null
  return {
    prompt,
    undesiredContent,
    characterPrompts,
    legacyUnifiedCharacters: characterPrompts !== undefined,
    extra: {}
  }
}

function mapCaption(caption: NativeCaption, imageId = ''): Caption {
  return {
    id: caption.id,
    imageId: caption.imageId ?? imageId,
    type: caption.captionType,
    text: caption.text,
    normalizedText: caption.text.trim().toLowerCase()
  }
}

function mapTagSummary(tag: NativeTagSummary): TagSummary {
  return {
    type: tag.captionType,
    text: tag.text,
    normalizedText: tag.text.trim().toLowerCase(),
    imageCount: tag.imageCount,
    imageIds: tag.imageIds
  }
}

function mapCategory(category: NativeCategory): Category {
  return {
    id: category.id,
    title: category.title,
    imageCount: category.imageCount
  }
}

function mapThumbnail(
  item: NativeThumbnail,
  includeThumbnailBytes = true
): ThumbnailPage['items'][number] {
  const captions = item.captions.map((caption) => mapCaption(caption, item.id))
  const primaryCaption =
    captions.find((caption) => caption.type === 'generic')?.text ?? captions[0]?.text
  return {
    id: item.id,
    imageId: item.id,
    mimeType: 'image/png',
    width: 0,
    height: 0,
    thumbnail: includeThumbnailBytes ? toUint8Array(item.thumbnail) : new Uint8Array(),
    createdAt: unixSecondsToIso(item.createdAt),
    primaryCaption,
    searchText: buildSearchText(
      item.id,
      captions.map((caption) => caption.text),
      item.categories.map((category) => category.title)
    ),
    captions,
    categories: item.categories.map(mapCategory)
  }
}

function mapThumbnailSummary(item: NativeThumbnailSummary): ThumbnailPage['items'][number] {
  const categories = item.categories.map(mapCategory)
  return {
    id: item.id,
    imageId: item.id,
    mimeType: 'image/png',
    width: 0,
    height: 0,
    thumbnail: new Uint8Array(),
    createdAt: unixSecondsToIso(item.createdAt),
    primaryCaption: item.primaryCaption,
    searchText: buildSearchText(
      item.id,
      item.searchText ? [item.searchText] : [],
      categories.map((category) => category.title)
    ),
    captions: [],
    categories
  }
}

function buildSearchText(imageId: string, captions: string[], categories: string[]): string {
  return [imageId, ...captions, ...categories].join('\n').toLowerCase()
}

function loadAllNativeThumbnails(native: NativeVaultStore, categoryId?: string): NativeThumbnail[] {
  const items: NativeThumbnail[] = []
  let offset = 0
  const limit = 500
  for (let index = 0; index < 200; index += 1) {
    const page = native.loadThumbnailPage(limit, offset, categoryId)
    items.push(...page.items)
    if (typeof page.nextOffset === 'number') {
      offset = page.nextOffset
      continue
    }
    const nextOffset = offset + page.items.length
    if (page.items.length < limit || nextOffset >= page.total) break
    offset = nextOffset
  }
  return items
}

function loadAllNativeThumbnailSummaries(
  native: NativeVaultStore,
  categoryId?: string
): NativeThumbnailSummary[] {
  const items: NativeThumbnailSummary[] = []
  let offset = 0
  const limit = 500
  for (let index = 0; index < 200; index += 1) {
    const page = native.loadThumbnailSummaryPage(limit, offset, categoryId)
    items.push(...page.items)
    if (typeof page.nextOffset === 'number') {
      offset = page.nextOffset
      continue
    }
    const nextOffset = offset + page.items.length
    if (page.items.length < limit || nextOffset >= page.total) break
    offset = nextOffset
  }
  return items
}

function thumbnailMatchesFilters(
  item: ThumbnailPage['items'][number],
  filters: Partial<GalleryFilters>
): boolean {
  const search = filters.search?.trim().toLowerCase()
  if (search && !thumbnailMatchesSearch(item, search)) return false
  if (filters.captionText) {
    const captionText = filters.captionText.trim().toLowerCase()
    if (item.captions.length === 0) {
      if (!item.searchText?.includes(captionText)) return false
    } else {
      if (
        !item.captions.some(
          (caption) =>
            (!filters.captionType || caption.type === filters.captionType) &&
            caption.text.trim().toLowerCase() === captionText
        )
      ) {
        return false
      }
    }
  }
  const minimumCreatedAt = createdWithinCutoff(filters.createdWithin)
  if (minimumCreatedAt && new Date(item.createdAt).getTime() < minimumCreatedAt) return false

  const categoryMode = filters.categoryMode ?? 'any'
  const categoryIds = filters.categoryIds ?? []
  const itemCategoryIds = new Set(item.categories.map((category) => category.id))
  if (categoryMode === 'categorized' && item.categories.length === 0) return false
  if (categoryMode === 'uncategorized' && item.categories.length > 0) return false
  if (
    categoryMode === 'selected_any' &&
    !categoryIds.some((categoryId) => itemCategoryIds.has(categoryId))
  ) {
    return false
  }
  if (
    categoryMode === 'selected_all' &&
    (categoryIds.length === 0 ||
      !categoryIds.every((categoryId) => itemCategoryIds.has(categoryId)))
  ) {
    return false
  }
  return true
}

function thumbnailMatchesSearch(item: ThumbnailPage['items'][number], search: string): boolean {
  return (
    item.searchText?.includes(search) ||
    item.imageId.toLowerCase().includes(search) ||
    item.categories.some((category) => category.title.toLowerCase().includes(search)) ||
    item.captions.some((caption) => caption.text.toLowerCase().includes(search))
  )
}

function compareThumbnails(
  a: ThumbnailPage['items'][number],
  b: ThumbnailPage['items'][number],
  sort: GalleryFilters['sort']
): number {
  if (sort === 'oldest') return new Date(a.createdAt).getTime() - new Date(b.createdAt).getTime()
  if (sort === 'caption_asc')
    return (primaryCaption(a) ?? '').localeCompare(primaryCaption(b) ?? '')
  if (sort === 'caption_desc')
    return (primaryCaption(b) ?? '').localeCompare(primaryCaption(a) ?? '')
  return new Date(b.createdAt).getTime() - new Date(a.createdAt).getTime()
}

function primaryCaption(item: ThumbnailPage['items'][number]): string | null {
  return item.primaryCaption ?? item.captions.at(0)?.text ?? null
}

function createdWithinCutoff(
  createdWithin: GalleryFilters['createdWithin'] | undefined
): number | null {
  const now = Date.now()
  if (createdWithin === '24h') return now - 24 * 60 * 60 * 1000
  if (createdWithin === '7d') return now - 7 * 24 * 60 * 60 * 1000
  if (createdWithin === '30d') return now - 30 * 24 * 60 * 60 * 1000
  if (createdWithin === '365d') return now - 365 * 24 * 60 * 60 * 1000
  return null
}

function mapNativeError(error: unknown): ReturnType<typeof createNaiVaultError> {
  if (isNativeCode(error, 'closed_session')) return createNaiVaultError('closed_session', error)
  if (isNativeCode(error, 'missing_password')) return createNaiVaultError('missing_password', error)
  if (isNativeCode(error, 'unexpected_password')) {
    return createNaiVaultError('unexpected_password', error)
  }
  if (isNativeCode(error, 'wrong_password')) return createNaiVaultError('wrong_password', error)
  if (isNativeCode(error, 'missing_file')) return createNaiVaultError('missing_file', error)
  if (isNativeCode(error, 'invalid_vault')) return createNaiVaultError('invalid_vault', error)
  if (isNativeCode(error, 'not_implemented')) return createNaiVaultError('not_implemented', error)
  return createNaiVaultError('native_failure', error)
}

function errorSummary(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

function isNativeCode(error: unknown, code: NaiVaultErrorCode): boolean {
  return error instanceof Error && error.message.startsWith(`${code}:`)
}

function toUint8Array(value: Uint8Array): Uint8Array {
  return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
}

function unixSecondsToIso(value: number): string {
  return new Date(value * 1000).toISOString()
}
