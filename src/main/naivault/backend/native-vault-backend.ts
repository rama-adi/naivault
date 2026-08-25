import { existsSync } from 'node:fs'
import { stat } from 'node:fs/promises'
import { basename } from 'node:path'
import { randomUUID, timingSafeEqual } from 'node:crypto'
import { Worker } from 'node:worker_threads'
import { createNaiVaultError, type NaiVaultErrorCode } from '../../../shared/errors'
import { stripNovelAiMetadataFromPng } from '../import-support'
import {
  loadNativeModule as loadNativeModuleFromDisk,
  nativeModuleCandidates
} from '../native-module'
import type {
  NativeModule,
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
import { NativeStoreWorkerClient } from './native-store-worker-client'
import { RemoteVaultBackend } from './remote-vault-backend'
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
  ScanRemoteVaultsRequest,
  DiscoveredRemoteVault,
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
  /** The desktop client reads through this private loopback server. */
  private localReadBackend: RemoteVaultBackend | null = null
  private serverAccess: Pick<VaultServerInfo, 'defaultAccess' | 'itemRules'> = {
    defaultAccess: 'read',
    itemRules: []
  }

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
      await this.startLocalServer()
      const session = createSession(request.vaultPath, request.lockMode)
      session.schemaVersion = nativeSession.schemaVersion
      session.backcompatTarget = nativeSession.backcompatTarget
      session.needsMigration = false
      return session
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
      await this.startLocalServer()
      return session
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
      const summary = error instanceof Error ? error.message : String(error)
      if (latest) emit(latest, 'error', 'error', summary)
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
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
          const fastSummary = fastError instanceof Error ? fastError.message : String(fastError)
          const safeSummary = safeError instanceof Error ? safeError.message : String(safeError)
          throw new Error(
            `Fast migration failed: ${fastSummary}; fallback migration failed: ${safeSummary}`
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
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return this.localReader().loadThumbnailPage(request)
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  /** Long-polls the hosted server's change feed via the loopback reader. */
  async waitForChanges(
    since?: number,
    timeoutMs?: number
  ): Promise<{ changed: boolean; cursor: number }> {
    return this.localReader().waitForChanges(since, timeoutMs)
  }

  async loadCaptions(): Promise<Caption[]> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return this.localReader().loadCaptions()
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return this.localReader().loadTagSummaries()
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async loadCategories(): Promise<Category[]> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return this.localReader().loadCategories()
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return this.localReader().loadFullImage(request)
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return this.localReader().loadImageMetadata(request)
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
      return { imageId }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const deleted = await this.worker().call('deleteImage', request.imageId)
      return { deleted }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return { categoryId: await this.worker().call('addCategory', request.title) }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const deleted = await this.worker().call('deleteCategory', request.categoryId)
      return { deleted }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      await this.worker().call('assignCategory', request.imageId, request.categoryId)
      return { assigned: true }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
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
    const previous = await this.worker().call('serverStatus')
    if (previous.running) await this.worker().call('stopServer')
    const info = await this.startNativeServer(true, request.preferredPort)
    await this.connectLocalReader(info)
    return mapServerInfo(info, this.serverAccess)
  }

  async stopVaultServer(): Promise<VaultServerInfo> {
    if (!this.nativeOpen) return stoppedServerInfo(this.serverAccess)
    const previous = await this.worker().call('serverStatus')
    if (previous.running) await this.worker().call('stopServer')
    const info = await this.startNativeServer(false, previous.port)
    await this.connectLocalReader(info)
    return mapServerInfo(info, this.serverAccess)
  }

  async updateVaultServerAccess(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo> {
    this.serverAccess = { defaultAccess: request.defaultAccess, itemRules: request.itemRules }
    if (!this.nativeOpen) return stoppedServerInfo(this.serverAccess)
    const previous = await this.worker().call('serverStatus')
    if (!previous.running) return stoppedServerInfo(this.serverAccess)
    // Apply the policy to the live server: same port, same announcement, same
    // bearer token — connected clients keep working without a reconnect.
    const info = await this.worker().call(
      'updateServerAccess',
      request.defaultAccess,
      request.itemRules
    )
    return mapServerInfo(info, this.serverAccess)
  }

  async validateHostedVaultPassword(password?: string): Promise<boolean> {
    if (this.lockMode === 'open') return !password
    if (!this.password || !password) return false
    const expected = Buffer.from(this.password)
    const candidate = Buffer.from(password)
    return expected.byteLength === candidate.byteLength && timingSafeEqual(expected, candidate)
  }

  /**
   * LAN discovery needs no open vault: the scan is a module-level native call
   * that only broadcasts and listens, so it also works from the splash screen.
   */
  async scanRemoteVaults(request: ScanRemoteVaultsRequest): Promise<DiscoveredRemoteVault[]> {
    return this.worker().call('scanLanVaults', request.timeoutMs)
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
    await this.localReadBackend?.closeVault()
    this.localReadBackend = null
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
    await this.startLocalServer()
  }

  clearRuntimeCaches(): void {
    // Reads live behind the loopback server, which has no duplicate desktop cache.
  }

  private async startLocalServer(): Promise<void> {
    const info = await this.startNativeServer(false)
    await this.connectLocalReader(info)
  }

  private async startNativeServer(lanEnabled: boolean, port?: number): Promise<NativeServerInfo> {
    return this.worker().call('startServer', {
      port,
      password: this.lockMode === 'password' ? this.password : undefined,
      defaultAccess: this.serverAccess.defaultAccess,
      itemRules: this.serverAccess.itemRules,
      lanEnabled,
      vaultFileName: this.vaultPath ? basename(this.vaultPath) : undefined
    })
  }

  private async connectLocalReader(info: NativeServerInfo): Promise<void> {
    if (!info.localAddress)
      throw createNaiVaultError('native_failure', 'Local server has no address')
    const reader = new RemoteVaultBackend(info.localAddress)
    await reader.connect(this.lockMode === 'password' ? this.password : undefined)
    this.localReadBackend = reader
  }

  private localReader(): RemoteVaultBackend {
    if (!this.localReadBackend) throw createNaiVaultError('closed_session')
    return this.localReadBackend
  }
}

function formatMemoryBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(0, Math.round(bytes / 1024)).toLocaleString()} KB`
  return `${(bytes / (1024 * 1024)).toFixed(bytes < 10 * 1024 * 1024 ? 1 : 0)} MB`
}

function createSession(vaultPath: string, lockMode: VaultSession['lockMode']): VaultSession {
  return {
    id: randomUUID(),
    vaultPath,
    lockMode,
    openedAt: new Date().toISOString()
  }
}

/**
 * An error crossing the native store boundary: worker RPC rejections are
 * `NativeStoreWorkerError` instances and addon failures surface as Errors
 * carrying their vault code either on `code` or as a `<code>:` message prefix.
 */
interface NativeStoreError extends Error {
  code?: string
}

function mapNativeError(error: NativeStoreError): ReturnType<typeof createNaiVaultError> {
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

function isNativeCode(error: NativeStoreError, code: NaiVaultErrorCode): boolean {
  return error instanceof Error && (error.code === code || error.message.startsWith(`${code}:`))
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
    lanEnabled: info.lanEnabled,
    requiresPassword: info.authRequired,
    discoverableAs: info.discoverableAs,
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
    lanEnabled: false,
    requiresPassword: false,
    defaultAccess: access.defaultAccess,
    itemRules: access.itemRules,
    protocolVersion: 1
  }
}
