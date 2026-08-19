import { existsSync } from 'node:fs'
import { stat } from 'node:fs/promises'
import { randomUUID, timingSafeEqual } from 'node:crypto'
import { Worker } from 'node:worker_threads'
import { createNaiVaultError, type NaiVaultErrorCode } from '../../../shared/errors'
import {
  attachNovelAiMetadataToPng,
  generateThumbnailPayload,
  parseNovelAiMetadata,
  parsePng,
  stripNovelAiMetadataFromPng,
  THUMBNAIL_MAX_BYTES,
  THUMBNAIL_MAX_EDGE
} from '../import-support'
import {
  loadNativeModule as loadNativeModuleFromDisk,
  nativeModuleCandidates
} from '../native-module'
import { BackendFullImageCache, BackendThumbnailCache } from './cache'
import type {
  NativeCaption,
  NativeCategory,
  NativeModule,
  NativeTagSummary,
  NativeThumbnail,
  NativeThumbnailSummary,
  NativeServerInfo,
  VaultBackend,
  WorkerMigrationRequest,
  WorkerProgressMessage,
  WorkerCompressionProgressMessage,
  WorkerCompressionRequest,
  WorkerCompressionBatch,
  WorkerTagRebuildProgressMessage,
  WorkerTagRebuildRequest
} from './types'
import {
  NativeStoreWorkerClient,
  type NativeFilteredThumbnailSummaryFilter
} from './native-store-worker-client'
import type {
  AddCategoryRequest,
  AddCategoryResponse,
  Caption,
  Category,
  CompressVaultRequest,
  CompressVaultResponse,
  CompressionProgressEvent,
  CompressionProgressPhase,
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
  MigrateVaultSchemaRequest,
  MigrateVaultSchemaResponse,
  MigrationProgressEvent,
  MigrationWorkId,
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
  VaultServerInfo
} from '../../../shared/types'

export type { VaultBackend } from './types'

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

  async getVaultCompression(): Promise<VaultCompressionConfig> {
    throw createNaiVaultError('not_implemented')
  }

  async compressVault(): Promise<CompressVaultResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async migrateVaultSchema(): Promise<MigrateVaultSchemaResponse> {
    throw createNaiVaultError('not_implemented')
  }

  async rebuildTags(): Promise<RebuildTagsResponse> {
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
const TAG_REBUILD_BATCH_SIZE = 2048
// Queue rows are compressed in smaller native worker chunks, so a larger input
// queue can keep those workers fed without retaining converted output for every
// queued row at once. The byte budget is sampled from free memory before every
// queue fill; this row cap prevents tiny thumbnails from creating huge queries.
const COMPRESSION_MAX_QUEUE_ROWS = 256

export function loadNativeModule(): NativeModule {
  return loadNativeModuleFromDisk<NativeModule>()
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

function rebuildTagsInWorker(
  request: WorkerTagRebuildRequest,
  onProgress: (message: WorkerTagRebuildProgressMessage) => void
): Promise<RebuildTagsResponse> {
  return new Promise((resolve, reject) => {
    const worker = new Worker(tagRebuildWorkerSource(), {
      eval: true,
      workerData: request
    })

    worker.on(
      'message',
      (message: WorkerTagRebuildProgressMessage | { kind: 'done'; rebuiltCount: number }) => {
        if (message.kind === 'done') {
          resolve({ rebuiltCount: message.rebuiltCount })
          return
        }
        onProgress(message)
      }
    )
    worker.on('error', reject)
    worker.on('exit', (code) => {
      if (code !== 0) reject(new Error(`Tag rebuild worker exited with code ${code}`))
    })
  })
}

function compressVaultInWorker(
  request: WorkerCompressionRequest,
  onProgress: (message: WorkerCompressionProgressMessage) => void
): Promise<WorkerCompressionBatch> {
  return new Promise((resolve, reject) => {
    const worker = new Worker(compressionWorkerSource(), {
      eval: true,
      workerData: request
    })

    worker.on(
      'message',
      (
        message: WorkerCompressionProgressMessage | { kind: 'done'; batch: WorkerCompressionBatch }
      ) => {
        if (message.kind === 'done') {
          resolve(message.batch)
          return
        }
        onProgress(message)
      }
    )
    worker.on('error', reject)
    worker.on('exit', (code) => {
      if (code !== 0) reject(new Error(`Compression worker exited with code ${code}`))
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

function tagRebuildWorkerSource(): string {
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
      throw new Error('Unable to load NaiVault native module in tag rebuild worker: ' + errors.join(' | '))
    }

    const native = loadNativeModule(workerData.nativeModuleCandidates)
    const store = native.NativeVaultStore.openVault(workerData.vaultPath, workerData.password)
    parentPort.postMessage({ kind: 'opened' })

    try {
      let lastBatch
      do {
        lastBatch = store.rebuildTagIndexBatch(workerData.batchSize)
        parentPort.postMessage({ kind: 'batch', ...lastBatch })
      } while (!lastBatch.finalized)
      const rebuiltCount = store.loadTagSummaries().length
      store.close()
      parentPort.postMessage({
        kind: 'done',
        rebuiltCount
      })
    } catch (error) {
      try { store.close() } catch {}
      throw error
    }
  `
}

function compressionWorkerSource(): string {
  return `
    const { parentPort, workerData } = require('node:worker_threads')
    const { freemem, totalmem } = require('node:os')

    const MIB = 1024 * 1024
    const MIN_QUEUE_BYTES = 16 * MIB
    const MAX_QUEUE_BYTES = 512 * MIB
    const MEMORY_RESERVE_BYTES = 512 * MIB

    function currentQueueByteBudget() {
      const availableMemoryBytes = freemem()
      const totalMemoryBytes = totalmem()
      const reserveBytes = Math.max(MEMORY_RESERVE_BYTES, totalMemoryBytes * 0.1)
      const usableBytes = Math.max(0, availableMemoryBytes - reserveBytes)
      const peakMemoryFactor = workerData.algorithm === 'zstd-max' ? 4 : workerData.algorithm === 'zstd' ? 3 : 2
      let queueByteBudget = (usableBytes * 0.4) / peakMemoryFactor
      const processPressure = process.memoryUsage().rss / Math.max(1, totalMemoryBytes)
      if (processPressure > 0.65) queueByteBudget = MIN_QUEUE_BYTES
      else if (processPressure > 0.5) queueByteBudget *= 0.5
      return {
        availableMemoryBytes,
        queueByteBudget: Math.max(
          MIN_QUEUE_BYTES,
          Math.min(MAX_QUEUE_BYTES, Math.floor(queueByteBudget))
        )
      }
    }

    function loadNativeModule(candidates) {
      const errors = []
      for (const candidate of candidates) {
        try {
          return require(candidate)
        } catch (error) {
          errors.push(error && error.message ? error.message : String(error))
        }
      }
      throw new Error('Unable to load NaiVault native module in compression worker: ' + errors.join(' | '))
    }

    const native = loadNativeModule(workerData.nativeModuleCandidates)
    const store = native.NativeVaultStore.openVault(workerData.vaultPath, workerData.password)
    parentPort.postMessage({ kind: 'opened' })

    try {
      let lastBatch
      do {
        const { availableMemoryBytes, queueByteBudget } = currentQueueByteBudget()
        parentPort.postMessage({
          kind: 'batch_started',
          processed: lastBatch ? lastBatch.processed : 0,
          remaining: lastBatch ? lastBatch.remaining : 0,
          total: lastBatch ? lastBatch.total : 0,
          finalBatch: Boolean(lastBatch && lastBatch.remaining <= lastBatch.queuedItems),
          queueByteBudget,
          availableMemoryBytes
        })
        const batch = store.compressVaultBatch(
          workerData.algorithm,
          workerData.originalVaultSize,
          workerData.maxQueueRows,
          queueByteBudget
        )
        const config = store.compressionConfig()
        lastBatch = {
          ...batch,
          ...config,
          originalVaultSize: config.originalVaultSize || workerData.originalVaultSize,
          queueByteBudget,
          availableMemoryBytes
        }
        parentPort.postMessage({ kind: 'batch', ...lastBatch })
      } while (!lastBatch.finalized)
      store.close()
      parentPort.postMessage({ kind: 'done', batch: lastBatch })
    } catch (error) {
      try { store.close() } catch {}
      throw error
    }
  `
}

export class NativeVaultBackend implements VaultBackend {
  private nativeOpen = false
  private nativeWorker: NativeStoreWorkerClient | null = null
  private vaultPath: string | null = null
  private lockMode: VaultSession['lockMode'] | null = null
  private password: string | undefined
  private maintenancePromise: Promise<void> | null = null
  private legacyRepairGeneration = 0
  private fullImageUrgentUntil = 0
  private serverAccess: Pick<VaultServerInfo, 'defaultAccess' | 'itemRules'> = {
    defaultAccess: 'read',
    itemRules: []
  }
  private readonly fullImageCache = new BackendFullImageCache(
    BACKEND_FULL_IMAGE_CACHE_LIMIT,
    BACKEND_FULL_IMAGE_CACHE_BYTES
  )
  private readonly thumbnailCache = new BackendThumbnailCache(
    BACKEND_THUMBNAIL_CACHE_LIMIT,
    BACKEND_THUMBNAIL_CACHE_BYTES
  )

  async createVault(request: CreateVaultRequest): Promise<VaultSession> {
    if (request.lockMode === 'password' && !request.password) {
      throw createNaiVaultError('missing_password')
    }
    if (request.lockMode === 'open' && request.password) {
      throw createNaiVaultError('unexpected_password')
    }

    await this.waitForMaintenance()
    await this.closeCurrent()

    try {
      const nativeSession = await this.worker().call(
        'createVault',
        request.vaultPath,
        request.lockMode,
        request.password
      )
      this.nativeOpen = true
      this.vaultPath = request.vaultPath
      this.lockMode = request.lockMode
      this.password = request.password
      this.stopLegacyThumbnailRepair()
      const session = createSession(request.vaultPath, request.lockMode)
      session.schemaVersion = nativeSession.schemaVersion
      session.backcompatTarget = nativeSession.backcompatTarget
      session.needsMigration = false
      return session
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async openVault(request: OpenVaultRequest): Promise<VaultSession> {
    if (!existsSync(request.vaultPath)) throw createNaiVaultError('missing_file')

    await this.waitForMaintenance()
    await this.closeCurrent()

    try {
      const nativeSession = await this.worker().call(
        'openVault',
        request.vaultPath,
        request.password
      )
      this.nativeOpen = true
      this.vaultPath = request.vaultPath
      this.lockMode = request.password ? 'password' : 'open'
      this.password = request.password
      const session = createSession(request.vaultPath, request.password ? 'password' : 'open')
      session.schemaVersion = nativeSession.schemaVersion
      session.backcompatTarget = nativeSession.backcompatTarget
      session.needsMigration = nativeSession.needsMigration
      this.scheduleLegacyThumbnailRepair()
      return session
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async closeVault(): Promise<void> {
    await this.waitForMaintenance()
    await this.closeCurrent()
  }

  async getVaultCompression(): Promise<VaultCompressionConfig> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const vaultPath = this.vaultPath
      if (!vaultPath) throw createNaiVaultError('closed_session')
      const [config, file] = await Promise.all([
        this.worker().call('compressionConfig'),
        stat(vaultPath)
      ])
      return {
        ...config,
        originalVaultSize: config.originalVaultSize || file.size,
        currentVaultSize: file.size
      }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async compressVault(
    request: CompressVaultRequest,
    onProgress?: (event: CompressionProgressEvent) => void
  ): Promise<CompressVaultResponse> {
    return this.runExclusiveMaintenance(() => this.performCompression(request, onProgress))
  }

  private async performCompression(
    request: CompressVaultRequest,
    onProgress?: (event: CompressionProgressEvent) => void
  ): Promise<CompressVaultResponse> {
    const vaultPath = this.vaultPath
    const lockMode = this.lockMode
    if (!vaultPath || !lockMode) throw createNaiVaultError('closed_session')

    let latest: CompressVaultResponse | null = null
    const emit = (
      batch: CompressVaultResponse,
      state: CompressionProgressEvent['state'],
      phase: CompressionProgressPhase,
      detail?: string
    ): void => {
      const progress =
        batch.total > 0
          ? Math.round((batch.processed / batch.total) * 100)
          : batch.finalized
            ? 100
            : 0
      onProgress?.({
        ...batch,
        sessionId: request.sessionId,
        state,
        phase,
        progress,
        detail
      })
    }

    try {
      const [existingConfig, before] = await Promise.all([
        this.worker().call('compressionConfig'),
        stat(vaultPath)
      ])
      const originalVaultSize = existingConfig.originalVaultSize || before.size
      latest = {
        ...existingConfig,
        algorithm: request.algorithm,
        originalVaultSize,
        currentVaultSize: before.size,
        processed: 0,
        remaining: 0,
        total: 0,
        finalized: false
      }
      emit(latest, 'running', 'preparing', 'Preparing vault compression')
      await this.closeNativeHandle()

      let heartbeatPhase: CompressionProgressPhase = 'compressing'
      let heartbeatDetail = 'Opening the compression worker'
      let heartbeatStartedAt = Date.now()
      const updateHeartbeat = (phase: CompressionProgressPhase, detail: string): void => {
        heartbeatPhase = phase
        heartbeatDetail = detail
        heartbeatStartedAt = Date.now()
      }
      const heartbeat = setInterval(() => {
        if (!latest) return
        const elapsedSeconds = Math.max(1, Math.round((Date.now() - heartbeatStartedAt) / 1000))
        emit(
          latest,
          'running',
          heartbeatPhase,
          `${heartbeatDetail} · ${elapsedSeconds}s in this step`
        )
      }, 2000)

      let lastBatch: WorkerCompressionBatch
      try {
        lastBatch = await compressVaultInWorker(
          {
            vaultPath,
            password: lockMode === 'password' ? this.password : undefined,
            algorithm: request.algorithm,
            originalVaultSize,
            maxQueueRows: COMPRESSION_MAX_QUEUE_ROWS,
            nativeModuleCandidates: nativeModuleCandidates()
          },
          (message) => {
            if (message.kind === 'opened') {
              updateHeartbeat('compressing', 'Compression worker opened the vault')
              if (latest) emit(latest, 'running', heartbeatPhase, heartbeatDetail)
              return
            }
            if (message.kind === 'batch_started') {
              if (latest) {
                latest = {
                  ...latest,
                  queueByteBudget: message.queueByteBudget,
                  availableMemoryBytes: message.availableMemoryBytes
                }
              }
              const queueBudgetMiB = Math.max(
                1,
                Math.round(message.queueByteBudget / (1024 * 1024))
              )
              const detail = message.finalBatch
                ? `Filling the final compression queue (up to ${queueBudgetMiB.toLocaleString()} MB), then compacting SQLite`
                : message.total > 0
                  ? `Filling the next compression queue (up to ${queueBudgetMiB.toLocaleString()} MB) after ${message.processed.toLocaleString()} of ${message.total.toLocaleString()} images`
                  : `Filling the first compression queue using up to ${queueBudgetMiB.toLocaleString()} MB of currently available memory`
              updateHeartbeat(message.finalBatch ? 'finalizing' : 'compressing', detail)
              if (latest) emit(latest, 'running', heartbeatPhase, heartbeatDetail)
              return
            }

            latest = { ...message, currentVaultSize: before.size }
            const detail = message.finalized
              ? 'SQLite compaction complete; checking the vault size'
              : `Compressed a queue of ${message.queuedItems.toLocaleString()} images (${formatMemoryBytes(message.queuedBytes)}); processed ${message.processed.toLocaleString()} of ${message.total.toLocaleString()}`
            updateHeartbeat(message.finalized ? 'reopening' : 'compressing', detail)
            emit(latest, 'running', heartbeatPhase, heartbeatDetail)
          }
        )
      } finally {
        clearInterval(heartbeat)
      }

      const after = await stat(vaultPath)
      const response: CompressVaultResponse = {
        ...lastBatch,
        originalVaultSize,
        currentVaultSize: after.size
      }
      latest = response

      emit(response, 'running', 'reopening', 'Reopening the compacted vault')
      await this.reopenNativeHandle(vaultPath, this.password)
      this.vaultPath = vaultPath
      this.lockMode = lockMode
      this.clearRuntimeCaches()
      emit(response, 'completed', 'completed', 'Vault compression complete')
      return response
    } catch (error) {
      if (latest) emit(latest, 'error', 'error', errorSummary(error))
      if (!this.nativeOpen && vaultPath) {
        try {
          await this.reopenNativeHandle(vaultPath, this.password)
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

  async migrateVaultSchema(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse> {
    return this.runExclusiveMaintenance(() => this.performMigration(request, onProgress))
  }

  private async performMigration(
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
      await this.closeNativeHandle()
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
      await this.reopenNativeHandle(vaultPath, this.password)
      this.vaultPath = vaultPath
      this.lockMode = lockMode
      this.clearRuntimeCaches()
      emit('reopen_vault', 'Reopened migrated vault', 100, undefined, 'completed')
      return { schemaVersion, backcompatTarget, migrated: true }
    } catch (error) {
      if (!this.nativeOpen && vaultPath) {
        try {
          await this.reopenNativeHandle(vaultPath, this.password)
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

  async rebuildTags(
    request: RebuildTagsRequest,
    onProgress?: (event: TagRebuildProgressEvent) => void
  ): Promise<RebuildTagsResponse> {
    return this.runExclusiveMaintenance(() => this.performTagRebuild(request, onProgress))
  }

  private async performTagRebuild(
    request: RebuildTagsRequest,
    onProgress?: (event: TagRebuildProgressEvent) => void
  ): Promise<RebuildTagsResponse> {
    const vaultPath = this.vaultPath
    const lockMode = this.lockMode
    if (!vaultPath || !lockMode) throw createNaiVaultError('closed_session')

    const emit = (
      phase: TagRebuildProgressEvent['phase'],
      current: number,
      total: number,
      message?: string
    ): void => onProgress?.({ sessionId: request.sessionId, phase, current, total, message })

    try {
      emit('scanning', 0, 0, 'Preparing the tag index rebuild')
      await this.closeNativeHandle()
      const response = await rebuildTagsInWorker(
        {
          vaultPath,
          password: lockMode === 'password' ? this.password : undefined,
          batchSize: TAG_REBUILD_BATCH_SIZE,
          nativeModuleCandidates: nativeModuleCandidates()
        },
        (message) => {
          if (message.kind === 'opened') {
            emit('scanning', 0, 0, 'Scanning images for tag data')
            return
          }
          emit(
            message.finalized ? 'finalizing' : 'rebuilding',
            message.processed,
            message.total,
            message.finalized
              ? 'Finalizing the rebuilt tag index'
              : `Rebuilt tags for ${message.processed.toLocaleString()} of ${message.total.toLocaleString()} images`
          )
        }
      )
      await this.reopenNativeHandle(vaultPath, this.password)
      this.vaultPath = vaultPath
      this.lockMode = lockMode
      this.clearRuntimeCaches()
      return response
    } catch (error) {
      if (!this.nativeOpen && vaultPath) {
        try {
          await this.reopenNativeHandle(vaultPath, this.password)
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
      await this.waitForMaintenance()
      this.requireNativeOpen()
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
          const page = await this.worker().call(
            'loadThumbnailsByIds',
            missingIds,
            request.limit,
            offset
          )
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
        const nativeFilter = nativeSummaryFilter(request.filters)
        if (!includeThumbnailBytes && nativeFilter) {
          const page = await this.worker().call(
            'loadFilteredThumbnailSummaryPage',
            nativeFilter,
            request.limit,
            offset,
            request.categoryId
          )
          return {
            items: page.items.map(mapThumbnailSummary),
            limit: request.limit,
            offset,
            total: page.total,
            nextOffset: page.nextOffset
          }
        }
        if (!includeThumbnailBytes) {
          const page = await this.worker().call(
            'loadFallbackFilteredThumbnailSummaryPage',
            request.filters,
            request.limit,
            offset,
            request.categoryId
          )
          return {
            items: page.items.map(mapThumbnailSummary),
            limit: request.limit,
            offset,
            total: page.total,
            nextOffset: page.nextOffset
          }
        }
        const nativeItems = await this.compactLegacyThumbnailItems(
          await this.loadAllNativeThumbnails(request.categoryId)
        )
        const items: ThumbnailPage['items'] = []
        for (const nativeItem of nativeItems) {
          const item = mapThumbnail(nativeItem as NativeThumbnail, true)
          if (thumbnailMatchesFilters(item, request.filters ?? {})) items.push(item)
        }
        items.sort((a, b) => compareThumbnails(a, b, request.filters?.sort ?? 'newest'))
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
        const summaryPage = await this.worker().call(
          'loadThumbnailSummaryPage',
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
      const page = await this.worker().call(
        'loadThumbnailPage',
        request.limit,
        offset,
        request.categoryId
      )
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
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return (await this.worker().call('loadCaptions')).map((caption) => mapCaption(caption))
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return (await this.worker().call('loadTagSummaries')).map(mapTagSummary)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadCategories(): Promise<Category[]> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return (await this.worker().call('loadCategories')).map(mapCategory)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    try {
      await this.waitForMaintenance()
      this.markFullImageUrgent()
      const cached = request.includeMetadata ? null : this.fullImageCache.get(request.imageId)
      if (cached) return cached
      this.requireNativeOpen()
      const full = await this.worker().call('loadFullImage', request.imageId)
      const metadataJson = request.includeMetadata
        ? await this.worker().call('loadImageMetadata', request.imageId)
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
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const metadataJson = await this.worker().call('loadImageMetadata', request.imageId)
      if (metadataJson) return parseNovelAiMetadata(metadataJson)
      // V1 vaults have no v2_image_metadata row; reconstruct from captions.
      const captions = await this.worker().call('loadImageCaptions', request.imageId)
      return metadataFromNativeCaptions(captions)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    try {
      await this.waitForMaintenance()
      const image =
        request.imageType === 'image/png'
          ? stripNovelAiMetadataFromPng(request.image, request.metadataCommentJson)
          : request.image
      const thumbnail =
        request.imageType === 'image/png'
          ? stripNovelAiMetadataFromPng(request.thumbnail, request.metadataCommentJson)
          : request.thumbnail
      this.requireNativeOpen()
      const imageId = await this.worker().call(
        'insertImage',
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
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const deleted = await this.worker().call('deleteImage', request.imageId)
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
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return { categoryId: await this.worker().call('addCategory', request.title) }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const deleted = await this.worker().call('deleteCategory', request.categoryId)
      if (deleted) this.thumbnailCache.clear()
      return { deleted }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      await this.worker().call('assignCategory', request.imageId, request.categoryId)
      this.thumbnailCache.delete(request.imageId)
      return { assigned: true }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async previewImport(): Promise<ImportPreview> {
    throw createNaiVaultError('not_implemented')
  }

  async getVaultServer(): Promise<VaultServerInfo> {
    if (!this.nativeOpen) return stoppedServerInfo(this.serverAccess)
    const info = await this.worker().call('serverStatus')
    return mapServerInfo(info, this.serverAccess)
  }

  async startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo> {
    await this.waitForMaintenance()
    this.requireNativeOpen()
    this.serverAccess = {
      defaultAccess: request.defaultAccess ?? 'read',
      itemRules: request.itemRules ?? []
    }
    const info = await this.worker().call('startServer', {
      port: request.preferredPort,
      password: this.lockMode === 'password' ? this.password : undefined,
      defaultAccess: this.serverAccess.defaultAccess,
      itemRules: this.serverAccess.itemRules
    })
    return mapServerInfo(info, this.serverAccess)
  }

  async stopVaultServer(): Promise<VaultServerInfo> {
    if (this.nativeOpen) await this.worker().call('stopServer')
    return stoppedServerInfo(this.serverAccess)
  }

  async updateVaultServerAccess(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo> {
    const previous = await this.getVaultServer()
    this.serverAccess = { defaultAccess: request.defaultAccess, itemRules: request.itemRules }
    if (previous.state !== 'running') return stoppedServerInfo(this.serverAccess)
    await this.worker().call('stopServer')
    const info = await this.worker().call('startServer', {
      port: previous.port,
      password: this.lockMode === 'password' ? this.password : undefined,
      defaultAccess: request.defaultAccess,
      itemRules: request.itemRules
    })
    return mapServerInfo(info, this.serverAccess)
  }

  async validateHostedVaultPassword(password?: string): Promise<boolean> {
    if (this.lockMode === 'open') return !password
    if (!this.password || !password) return false
    const expected = Buffer.from(this.password)
    const candidate = Buffer.from(password)
    return expected.byteLength === candidate.byteLength && timingSafeEqual(expected, candidate)
  }

  private worker(): NativeStoreWorkerClient {
    this.nativeWorker ??= new NativeStoreWorkerClient(() => {
      // A worker crash invalidates its SQLite handle. Clear the main-side view of
      // the session so a later open creates a fresh worker instead of issuing RPCs
      // against an empty replacement worker.
      this.nativeOpen = false
      this.nativeWorker = null
      this.clearRuntimeCaches()
    })
    return this.nativeWorker
  }

  private requireNativeOpen(): void {
    if (!this.nativeOpen) throw createNaiVaultError('closed_session')
  }

  private async waitForMaintenance(): Promise<void> {
    if (this.maintenancePromise) await this.maintenancePromise
  }

  private async runExclusiveMaintenance<T>(operation: () => Promise<T>): Promise<T> {
    if (this.maintenancePromise) {
      throw createNaiVaultError('native_failure', 'Vault maintenance is already in progress.')
    }

    const promise = operation()
    const settled = promise.then(
      () => undefined,
      () => undefined
    )
    this.maintenancePromise = settled
    try {
      return await promise
    } finally {
      if (this.maintenancePromise === settled) this.maintenancePromise = null
    }
  }

  private async closeCurrent(): Promise<void> {
    this.stopLegacyThumbnailRepair()
    this.fullImageCache.clear()
    this.thumbnailCache.clear()
    await this.closeNativeHandle()
    this.vaultPath = null
    this.lockMode = null
    this.password = undefined
  }

  private async closeNativeHandle(): Promise<void> {
    if (!this.nativeOpen) return
    await this.worker().call('close')
    this.nativeOpen = false
  }

  private async reopenNativeHandle(vaultPath: string, password?: string): Promise<void> {
    await this.worker().call('openVault', vaultPath, password)
    this.nativeOpen = true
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
    while (this.nativeOpen && generation === this.legacyRepairGeneration) {
      await this.waitForFullImageUrgencyToPass(generation)
      if (!this.nativeOpen || generation !== this.legacyRepairGeneration) return

      const page = await this.worker().call(
        'loadThumbnailPage',
        LEGACY_THUMBNAIL_REPAIR_PAGE_SIZE,
        offset,
        undefined
      )
      await this.compactLegacyThumbnailItems(page.items)

      if (typeof page.nextOffset !== 'number') return
      offset = page.nextOffset
      await delay(LEGACY_THUMBNAIL_REPAIR_DELAY_MS)
    }
  }

  private async waitForFullImageUrgencyToPass(generation: number): Promise<void> {
    while (
      this.nativeOpen &&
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
      if (this.nativeOpen && (await this.worker().call('updateThumbnail', item.id, thumbnail))) {
        return thumbnail
      }
    } catch {
      return null
    }

    return null
  }

  private async loadAllNativeThumbnails(categoryId?: string): Promise<NativeThumbnail[]> {
    const items: NativeThumbnail[] = []
    let offset = 0
    const limit = 500
    for (let index = 0; index < 200; index += 1) {
      const page = await this.worker().call('loadThumbnailPage', limit, offset, categoryId)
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
}

function formatMemoryBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(0, Math.round(bytes / 1024)).toLocaleString()} KB`
  return `${(bytes / (1024 * 1024)).toFixed(bytes < 10 * 1024 * 1024 ? 1 : 0)} MB`
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms))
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

/** Returns null for queries that still need the richer in-process caption/search fallback. */
function nativeSummaryFilter(
  filters: Partial<GalleryFilters>
): NativeFilteredThumbnailSummaryFilter | null {
  if (filters.search?.trim()) return null
  const sort = filters.sort ?? 'newest'
  if (sort !== 'newest' && sort !== 'oldest') return null

  const captionText = filters.captionText?.trim()
  const captionType = filters.captionType
  if (Boolean(captionText) !== Boolean(captionType)) return null
  const cutoff = createdWithinCutoff(filters.createdWithin)
  return {
    // The native store persists Unix seconds while renderer filters use milliseconds.
    minCreatedAt: cutoff ? Math.floor(cutoff / 1000) : undefined,
    sort,
    categoryMode: filters.categoryMode ?? 'any',
    categoryIds: filters.categoryIds ?? [],
    captionType,
    captionText: captionText || undefined
  }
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
  return (
    error instanceof Error &&
    ((error as Error & { code?: string }).code === code || error.message.startsWith(`${code}:`))
  )
}

function toUint8Array(value: Uint8Array): Uint8Array {
  return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
}

function unixSecondsToIso(value: number): string {
  return new Date(value * 1000).toISOString()
}

function mapServerInfo(
  info: NativeServerInfo,
  access: Pick<VaultServerInfo, 'defaultAccess' | 'itemRules'>
): VaultServerInfo {
  return {
    state: info.running ? 'running' : 'stopped',
    port: info.port,
    localAddress: info.localAddress,
    networkAddresses: info.networkAddresses,
    requiresPassword: info.authRequired,
    defaultAccess: access.defaultAccess,
    itemRules: access.itemRules,
    protocolVersion: 1
  }
}

function stoppedServerInfo(
  access: Pick<VaultServerInfo, 'defaultAccess' | 'itemRules'>
): VaultServerInfo {
  return {
    state: 'stopped',
    networkAddresses: [],
    requiresPassword: false,
    defaultAccess: access.defaultAccess,
    itemRules: access.itemRules,
    protocolVersion: 1
  }
}
