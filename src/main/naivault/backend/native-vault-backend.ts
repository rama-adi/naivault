import { existsSync } from 'node:fs'
import { stat } from 'node:fs/promises'
import { basename } from 'node:path'
import { randomUUID, timingSafeEqual } from 'node:crypto'
import { runMaintenanceWorker } from './maintenance-worker'
import {
  createNaiVaultError,
  isNaiVaultError,
  type NaiVaultError,
  type NaiVaultErrorCode
} from '../../../shared/errors'
import { nativeModuleCandidates } from '../native-module'
import type {
  NativePairingStatus,
  NativeHostScanResult,
  NativeServerInfo,
  VaultBackend,
  WorkerMigrationRequest,
  WorkerProgressMessage,
  WorkerCompressionProgressMessage,
  WorkerCompressionRequest,
  WorkerCompressionBatch,
  WorkerTagRebuildProgressMessage,
  WorkerTagRebuildRequest,
  WorkerUpgradeBatch,
  WorkerUpgradeProgressMessage,
  WorkerUpgradeRequest
} from './types'
import { NativeStoreWorkerClient } from './native-store-worker-client'
import { RemoteVaultBackend } from './remote-vault-backend'
import type { ServerPortStore } from '../server-port'
import type {
  AddCategoryRequest,
  AddCategoryResponse,
  ImageCaptionsRequest,
  TagImageIdsRequest,
  ThumbnailCaption,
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
  ThumbnailImage,
  ThumbnailPage,
  ThumbnailPageRequest,
  ThumbnailRequest,
  VaultCompressionConfig,
  VaultSession,
  StartVaultServerRequest,
  UpdateVaultServerAccessRequest,
  ScanRemoteVaultsRequest,
  VaultServerInfo,
  PairingStatus,
  PairedDevice,
  ServerAuthMode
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

  async loadThumbnail(): Promise<ThumbnailImage> {
    throw createNaiVaultError('not_implemented')
  }

  async loadImageCaptions(): Promise<ThumbnailCaption[]> {
    throw createNaiVaultError('not_implemented')
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    throw createNaiVaultError('not_implemented')
  }

  async loadTagImageIds(): Promise<string[]> {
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

/** What an `.nvlhd` reports as its schema version (`.naivl` schemas were 1-3). */
const UPGRADED_SCHEMA_VERSION = 4
const UPGRADE_BATCH_SIZE = 256
const SAFE_UPGRADE_BATCH_SIZE = 32

function upgradeVaultInWorker(
  request: WorkerUpgradeRequest,
  onProgress: (message: WorkerUpgradeProgressMessage) => void
): Promise<WorkerUpgradeBatch> {
  return runMaintenanceWorker(upgradeWorkerSource(), request, onProgress)
}

/** Drives a NativeVaultUpgrader to the end; it resumes where an earlier run stopped. */
function upgradeWorkerSource(): string {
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
      throw new Error('Unable to load NaiVault native module in upgrade worker: ' + errors.join(' | '))
    }
    const native = loadNativeModule(workerData.nativeModuleCandidates)
    const upgrader = native.NativeVaultUpgrader.open(
      workerData.legacyPath,
      workerData.password,
      workerData.targetPath
    )
    try {
      parentPort.postMessage({ kind: 'opened' })
      let batch
      do {
        batch = upgrader.step(workerData.batchSize)
        parentPort.postMessage({ kind: 'batch', ...batch })
      } while (!batch.finalized)
      upgrader.close()
      parentPort.postMessage({ kind: 'done', result: batch })
    } catch (error) {
      try { upgrader.close() } catch {}
      throw error
    }
  `
}

function migrateVaultInWorker(
  request: WorkerMigrationRequest,
  onProgress: (message: WorkerProgressMessage) => void
): Promise<number> {
  return runMaintenanceWorker(migrationWorkerSource(), request, onProgress)
}

function rebuildTagsInWorker(
  request: WorkerTagRebuildRequest,
  onProgress: (message: WorkerTagRebuildProgressMessage) => void
): Promise<RebuildTagsResponse> {
  return runMaintenanceWorker(tagRebuildWorkerSource(), request, onProgress)
}

function compressVaultInWorker(
  request: WorkerCompressionRequest,
  onProgress: (message: WorkerCompressionProgressMessage) => void
): Promise<WorkerCompressionBatch> {
  return runMaintenanceWorker(compressionWorkerSource(), request, onProgress)
}

function maintenanceWorkerSource(body: string): string {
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
      throw new Error('Unable to load NaiVault native module in maintenance worker: ' + errors.join(' | '))
    }
    const native = loadNativeModule(workerData.nativeModuleCandidates)
    const store = native.NativeVaultStore.openVault(workerData.vaultPath, workerData.password)
    try {
      parentPort.postMessage({ kind: 'opened' })
      const result = (() => { ${body} })()
      store.close()
      parentPort.postMessage({ kind: 'done', result })
    } catch (error) {
      try { store.close() } catch {}
      throw error
    }
  `
}

function migrationWorkerSource(): string {
  return maintenanceWorkerSource(`
    let lastBatch
    do {
      lastBatch = store.migrateToV2Batch(workerData.backcompatTarget, workerData.batchSize)
      parentPort.postMessage({ kind: 'batch', ...lastBatch })
    } while (!lastBatch.finalized)
    return lastBatch.schemaVersion
  `)
}

function tagRebuildWorkerSource(): string {
  return maintenanceWorkerSource(`
    let lastBatch
    do {
      lastBatch = store.rebuildTagIndexBatch(workerData.batchSize)
      parentPort.postMessage({ kind: 'batch', ...lastBatch })
    } while (!lastBatch.finalized)
    return { rebuiltCount: store.loadTagSummaries().length }
  `)
}

function compressionWorkerSource(): string {
  return maintenanceWorkerSource(`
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
    return lastBatch
  `)
}

/** Builds the store worker RPC client; receives the callback to run when the worker dies. */
export type NativeStoreWorkerFactory = (
  onFailure: (error: Error) => void
) => NativeStoreWorkerClient

export interface NativeVaultBackendOptions {
  /**
   * Dependency injection seam for the store worker. Production uses the real
   * client; the e2e harness supplies one that can inject faults and crashes.
   */
  createWorkerClient?: NativeStoreWorkerFactory
  /**
   * The port the app's server used last time. Every vault the app hosts is
   * served on one port; the first one served asks for this one again.
   */
  serverPort?: ServerPortStore
}

const createLiveWorkerClient: NativeStoreWorkerFactory = (onFailure) =>
  new NativeStoreWorkerClient(onFailure)

export class NativeVaultBackend implements VaultBackend {
  private readonly createWorkerClient: NativeStoreWorkerFactory
  private readonly serverPort: ServerPortStore | undefined
  private nativeOpen = false
  private nativeWorker: NativeStoreWorkerClient | null = null
  private vaultPath: string | null = null
  private lockMode: VaultSession['lockMode'] | null = null
  private password: string | undefined
  /**
   * Set while a legacy `.naivl` is "open": nothing is open natively until the
   * upgrade writes its `.nvlhd`, which the session then switches to.
   */
  private legacyUpgrade: { legacyPath: string; targetPath: string } | null = null
  /** Set while compression, migration or a tag rebuild runs. */
  private maintenancePromise: Promise<void> | null = null
  /**
   * The app's own client of the hosted vault. Every data call (reads and
   * writes) goes through it over loopback HTTP, in the same encrypted
   * envelope as a network client's, but on the owner session: full access,
   * exempt from the LAN policy. Sharing the vault on the LAN or not never
   * replaces it.
   */
  private localVaultClient: RemoteVaultBackend | null = null
  private serverAccess: Pick<VaultServerInfo, 'defaultAccess' | 'itemRules'> = {
    defaultAccess: 'read',
    itemRules: []
  }

  private readonly sessionLostListeners = new Set<(reason: string) => void>()

  constructor(options: NativeVaultBackendOptions = {}) {
    this.createWorkerClient = options.createWorkerClient ?? createLiveWorkerClient
    this.serverPort = options.serverPort
  }

  onSessionLost(listener: (reason: string) => void): () => void {
    this.sessionLostListeners.add(listener)
    return () => this.sessionLostListeners.delete(listener)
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
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
    }
  }

  async openVault(request: OpenVaultRequest): Promise<VaultSession> {
    if (!existsSync(request.vaultPath)) throw createNaiVaultError('missing_file')

    await this.waitForMaintenance()
    await this.closeCurrent()

    try {
      const info = await this.worker().call('inspectVaultFile', request.vaultPath)
      if (info.format === 'naivl' && info.upgradedPath) {
        // Upgraded before: the .nvlhd next to it is the vault now.
        if (info.upgradedExists)
          return await this.openNative({ ...request, vaultPath: info.upgradedPath })
        return await this.openLegacy(request, info.upgradedPath)
      }
      return await this.openNative(request)
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
    }
  }

  private async openNative(request: OpenVaultRequest): Promise<VaultSession> {
    const nativeSession = await this.worker().call('openVault', request.vaultPath, request.password)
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
  }

  /**
   * A legacy `.naivl` opens only to be upgraded: the password is checked now,
   * and the session asks for the upgrade before anything else.
   */
  private async openLegacy(request: OpenVaultRequest, targetPath: string): Promise<VaultSession> {
    await this.worker().call('checkLegacyUnlock', request.vaultPath, request.password)
    const lockMode = request.password ? 'password' : 'open'
    this.legacyUpgrade = { legacyPath: request.vaultPath, targetPath }
    this.vaultPath = request.vaultPath
    this.lockMode = lockMode
    this.password = request.password
    const session = createSession(request.vaultPath, lockMode)
    session.needsMigration = true
    session.upgradeTargetPath = targetPath
    return session
  }

  async closeVault(): Promise<void> {
    await this.waitForMaintenance()
    await this.closeCurrent()
  }

  whenIdle(): Promise<void> {
    return this.waitForMaintenance()
  }

  /**
   * Closes the vault and stops the worker thread. The exit is not reported as
   * a lost session: the vault was already closed on purpose.
   */
  async dispose(): Promise<void> {
    this.sessionLostListeners.clear()
    try {
      await this.closeVault()
    } finally {
      const worker = this.nativeWorker
      this.nativeWorker = null
      await worker?.terminate()
    }
  }

  async getVaultCompression(): Promise<VaultCompressionConfig> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      const vaultPath = this.vaultPath
      if (!vaultPath) throw createNaiVaultError('closed_session')
      const [config, vaultSize] = await Promise.all([
        this.worker().call('compressionConfig'),
        vaultFileSize(vaultPath)
      ])
      return {
        ...config,
        originalVaultSize: config.originalVaultSize || vaultSize,
        currentVaultSize: vaultSize
      }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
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
      const [existingConfig, sizeBefore] = await Promise.all([
        this.worker().call('compressionConfig'),
        vaultFileSize(vaultPath)
      ])
      const originalVaultSize = existingConfig.originalVaultSize || sizeBefore
      latest = {
        ...existingConfig,
        algorithm: request.algorithm,
        originalVaultSize,
        currentVaultSize: sizeBefore,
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
                ? `Filling the final compression queue (up to ${queueBudgetMiB.toLocaleString()} MB), then compacting the vault file`
                : message.total > 0
                  ? `Filling the next compression queue (up to ${queueBudgetMiB.toLocaleString()} MB) after ${message.processed.toLocaleString()} of ${message.total.toLocaleString()} images`
                  : `Filling the first compression queue using up to ${queueBudgetMiB.toLocaleString()} MB of currently available memory`
              updateHeartbeat(message.finalBatch ? 'finalizing' : 'compressing', detail)
              if (latest) emit(latest, 'running', heartbeatPhase, heartbeatDetail)
              return
            }

            latest = { ...message, currentVaultSize: sizeBefore }
            const detail = message.finalized
              ? 'Compaction complete; checking the vault size'
              : `Compressed a queue of ${message.queuedItems.toLocaleString()} images (${formatMemoryBytes(message.queuedBytes)}); processed ${message.processed.toLocaleString()} of ${message.total.toLocaleString()}`
            updateHeartbeat(message.finalized ? 'reopening' : 'compressing', detail)
            emit(latest, 'running', heartbeatPhase, heartbeatDetail)
          }
        )
      } finally {
        clearInterval(heartbeat)
      }

      const response: CompressVaultResponse = {
        ...lastBatch,
        originalVaultSize,
        currentVaultSize: await vaultFileSize(vaultPath)
      }
      latest = response

      emit(response, 'running', 'reopening', 'Reopening the compacted vault')
      await this.reopenNativeHandle(vaultPath, this.password)
      this.vaultPath = vaultPath
      this.lockMode = lockMode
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
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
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
    if (this.legacyUpgrade) return this.performUpgrade(request, onProgress)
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
            'Upgrading vault storage',
            progress,
            `${message.processed.toLocaleString()} of ${message.total.toLocaleString()} images migrated`,
            message.finalized ? 'completed' : 'running'
          )
          if (message.finalized) {
            emit(
              'compatibility',
              backcompatTarget === null ? 'Compacted the vault' : 'Kept v1 compatibility data',
              100,
              backcompatTarget === null
                ? 'No legacy v1 caption data is kept, and the vault was compacted.'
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
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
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
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
    }
  }

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    return this.local((client) => client.loadThumbnailPage(request))
  }

  async loadThumbnail(request: ThumbnailRequest): Promise<ThumbnailImage> {
    return this.local((client) => client.loadThumbnail(request))
  }

  /** Long-polls the hosted server's change feed via the host client. */
  async waitForChanges(
    since?: number,
    timeoutMs?: number
  ): Promise<{ changed: boolean; cursor: number }> {
    return this.localClient().waitForChanges(since, timeoutMs)
  }

  async loadImageCaptions(request: ImageCaptionsRequest): Promise<ThumbnailCaption[]> {
    return this.local((client) => client.loadImageCaptions(request))
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    return this.local((client) => client.loadTagSummaries())
  }

  async loadTagImageIds(request: TagImageIdsRequest): Promise<string[]> {
    return this.local((client) => client.loadTagImageIds(request))
  }

  async loadCategories(): Promise<Category[]> {
    return this.local((client) => client.loadCategories())
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    return this.local((client) => client.loadFullImage(request))
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    return this.local((client) => client.loadImageMetadata(request))
  }

  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    return this.local((client) => client.insertImage(request))
  }

  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    return this.local((client) => client.deleteImage(request))
  }

  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    return this.local((client) => client.addCategory(request))
  }

  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    return this.local((client) => client.deleteCategory(request))
  }

  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    return this.local((client) => client.assignCategory(request))
  }

  /**
   * Upgrades the legacy `.naivl` this session holds into its `.nvlhd` in a
   * worker, then opens the `.nvlhd`. The `.naivl` stays; an interrupted
   * upgrade resumes from its `.partial` file next time.
   */
  private async performUpgrade(
    request: MigrateVaultSchemaRequest,
    onProgress?: (event: MigrationProgressEvent) => void
  ): Promise<MigrateVaultSchemaResponse> {
    const upgrade = this.legacyUpgrade
    if (!upgrade || !this.lockMode) throw createNaiVaultError('closed_session')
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
    const complete = (workId: MigrationWorkId, label: string): void => {
      if (!completedWorkIds.has(workId)) emit(workId, label, 100, undefined, 'completed')
    }
    const handleProgress = (message: WorkerUpgradeProgressMessage): void => {
      if (message.kind === 'opened') {
        emit('open_worker', 'Upgrade worker opened the vault', 0, undefined, 'completed')
        return
      }
      const progress =
        message.total > 0 ? Math.round((message.processed / message.total) * 100) : 100
      const count = `${message.processed.toLocaleString()} of ${message.total.toLocaleString()} images`
      switch (message.phase) {
        case 'migrating':
          emit('backfill_metadata', 'Updating the old vault data', progress, `${count} updated`)
          break
        case 'converting':
          complete('backfill_metadata', 'Old vault data is up to date')
          emit('convert_vault', 'Copying images into the new vault', progress, `${count} copied`)
          break
        case 'verifying':
          complete('convert_vault', 'Copied every image')
          emit('verify_vault', 'Verifying the copy', progress, `${count} verified`)
          break
        case 'done':
          complete('backfill_metadata', 'Old vault data is up to date')
          complete('convert_vault', 'Copied every image')
          complete('verify_vault', 'Verified the copy')
          break
      }
    }

    try {
      emit('prepare', 'Preparing the upgrade', 0)
      emit('prepare', 'Prepared the upgrade', 0, undefined, 'completed')
      emit('open_worker', 'Opening the upgrade worker', 0)
      const workerRequest = {
        legacyPath: upgrade.legacyPath,
        targetPath: upgrade.targetPath,
        password: this.lockMode === 'password' ? this.password : undefined,
        nativeModuleCandidates: nativeModuleCandidates()
      }
      try {
        await upgradeVaultInWorker(
          { ...workerRequest, batchSize: UPGRADE_BATCH_SIZE },
          handleProgress
        )
      } catch (firstError) {
        // A wrong password or a read-only folder does not get better.
        if (!isTransientUpgradeError(firstError)) throw firstError
        // The upgrade resumes from what it already wrote; retry once in
        // smaller steps before giving up.
        emit(
          'convert_vault',
          'Retrying the upgrade in smaller steps',
          0,
          'Images already copied are kept.'
        )
        // The retry's error keeps its vault code.
        await upgradeVaultInWorker(
          { ...workerRequest, batchSize: SAFE_UPGRADE_BATCH_SIZE },
          handleProgress
        )
      }

      emit('reopen_vault', 'Opening the upgraded vault', 100)
      this.legacyUpgrade = null
      this.vaultPath = upgrade.targetPath
      await this.reopenNativeHandle(upgrade.targetPath, this.password)
      emit('reopen_vault', 'Opened the upgraded vault', 100, undefined, 'completed')
      return {
        schemaVersion: UPGRADED_SCHEMA_VERSION,
        backcompatTarget: null,
        migrated: true,
        vaultPath: upgrade.targetPath
      }
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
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

  /**
   * Shares the vault on the LAN with the given access, in place: the app's
   * server keeps its port and the app keeps its session, so nothing waits.
   */
  async startVaultServer(request: StartVaultServerRequest): Promise<VaultServerInfo> {
    await this.waitForMaintenance()
    this.requireNativeOpen()
    this.serverAccess = {
      defaultAccess: request.defaultAccess ?? 'read',
      itemRules: request.itemRules ?? []
    }
    try {
      await this.worker().call(
        'updateServerAccess',
        this.serverAccess.defaultAccess,
        this.serverAccess.itemRules
      )
      const info = await this.worker().call('setServerLan', true)
      return mapServerInfo(info, this.serverAccess)
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  /** Back to loopback only; LAN devices lose their sessions, the app keeps its own. */
  async stopVaultServer(): Promise<VaultServerInfo> {
    if (!this.nativeOpen) return stoppedServerInfo(this.serverAccess)
    try {
      const info = await this.worker().call('setServerLan', false)
      return mapServerInfo(info, this.serverAccess)
    } catch (error) {
      // SAFETY: as in startVaultServer.
      throw mapNativeError(error as NativeStoreError)
    }
  }

  async updateVaultServerAccess(request: UpdateVaultServerAccessRequest): Promise<VaultServerInfo> {
    this.serverAccess = { defaultAccess: request.defaultAccess, itemRules: request.itemRules }
    if (!this.nativeOpen) return stoppedServerInfo(this.serverAccess)
    const previous = await this.worker().call('serverStatus')
    if (!previous.running) return stoppedServerInfo(this.serverAccess)
    // Apply the policy in place: same mount, same sessions — connected
    // clients keep working without a reconnect.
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

  async getPairingStatus(): Promise<PairingStatus> {
    return this.store(async (worker) => mapPairingStatus(await worker.call('pairingStatus')))
  }

  /** Turning pairing on ends every client session; the owner session stays. */
  async setPairingRequired(required: boolean): Promise<PairingStatus> {
    return this.store(async (worker) =>
      mapPairingStatus(await worker.call('setPairingRequired', required))
    )
  }

  async listPairedDevices(): Promise<PairedDevice[]> {
    return this.store(async (worker) =>
      (await worker.call('listPairedDevices')).map((device) => ({
        id: device.id,
        name: device.name,
        pairedAt: new Date(device.createdAt * 1000).toISOString(),
        lastSeenAt:
          device.lastSeen === undefined ? undefined : new Date(device.lastSeen * 1000).toISOString()
      }))
    )
  }

  /** Forgets a paired device; its sessions on the running server end at once. */
  async removePairedDevice(deviceId: string): Promise<boolean> {
    return this.store((worker) => worker.call('removePairedDevice', deviceId))
  }

  /**
   * One call on the open vault's store. It waits out maintenance, when the
   * maintenance worker owns the vault file and this handle is closed.
   */
  private async store<T>(operation: (worker: NativeStoreWorkerClient) => Promise<T>): Promise<T> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return await operation(this.worker())
    } catch (error) {
      // SAFETY: errors rejected across the worker RPC are Errors whose vault
      // code travels on `code` or as a `<code>:` message prefix; local guards
      // throw NaiVault envelopes.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
    }
  }

  /**
   * LAN discovery needs no open vault: the scan is a module-level native call
   * that only listens for announcements, so it also works from the splash screen.
   */
  async scanRemoteHosts(request: ScanRemoteVaultsRequest): Promise<NativeHostScanResult[]> {
    return this.worker().call('scanLanHosts', request.timeoutMs)
  }

  private worker(): NativeStoreWorkerClient {
    this.nativeWorker ??= this.createWorkerClient((error) => {
      // A worker crash invalidates its vault handle. Clear the main-side view of
      // the session so a later open creates a fresh worker instead of issuing RPCs
      // against an empty replacement worker.
      const hadOpenVault = this.nativeOpen
      this.nativeOpen = false
      this.nativeWorker = null
      // Its server went down with the store, so in-flight HTTP calls end too.
      void this.localVaultClient?.closeVault()
      this.localVaultClient = null
      if (!hadOpenVault) return
      for (const listener of this.sessionLostListeners) listener(error.message)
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
    this.legacyUpgrade = null
    await this.localVaultClient?.closeVault()
    this.localVaultClient = null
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

  /** Serves the vault on loopback only, on the app's server, and connects the app to it. */
  private async startLocalServer(): Promise<void> {
    const info = await this.worker().call('startServer', {
      port: this.serverPort?.get(),
      password: this.lockMode === 'password' ? this.password : undefined,
      defaultAccess: this.serverAccess.defaultAccess,
      itemRules: this.serverAccess.itemRules,
      lanEnabled: false,
      vaultFileName: this.vaultPath ? basename(this.vaultPath) : undefined
    })
    if (info.port !== undefined) this.serverPort?.set(info.port)
    await this.connectLocalClient(info)
  }

  /**
   * Swaps in a host client for a freshly mounted vault. No handshake: the
   * owner session is the credential, and the vault is already unlocked,
   * password or not. Only the call that mounted the vault gets it, so a
   * start that returned none (the vault was already mounted) fails here.
   */
  private async connectLocalClient(info: NativeServerInfo): Promise<void> {
    if (!info.localAddress || !info.mountId) {
      throw createNaiVaultError('native_failure', 'Local server has no address')
    }
    if (!info.ownerSessionId || !info.ownerKey) {
      throw createNaiVaultError('native_failure', 'Local server returned no owner session')
    }
    const client = new RemoteVaultBackend(info.localAddress)
    client.connectWithOwnerSession(info.mountId, info.ownerSessionId, info.ownerKey)
    await this.localVaultClient?.closeVault()
    this.localVaultClient = client
  }

  private localClient(): RemoteVaultBackend {
    if (!this.localVaultClient) throw createNaiVaultError('closed_session')
    return this.localVaultClient
  }

  /**
   * One vault data call over the host client, the same HTTP path network
   * clients take. It waits out maintenance (which also covers server
   * restarts), so a call never reaches a vault the maintenance worker owns.
   */
  private async local<T>(operation: (client: RemoteVaultBackend) => Promise<T>): Promise<T> {
    try {
      await this.waitForMaintenance()
      this.requireNativeOpen()
      return await operation(this.localClient())
    } catch (error) {
      // SAFETY: the HTTP client and the local guards reject with NaiVault
      // envelopes; anything else (a CBOR or zstd decode failure) is an Error.
      throw mapNativeError(error as NativeStoreError | NaiVaultError)
    }
  }
}

/**
 * The vault's size on disk: the main file plus its write-ahead log. While a
 * vault is open on a local disk, recent commits live in `-wal` (up to the
 * 32 MiB autocheckpoint) until a checkpoint or the clean close folds them into
 * the main file, so the main file alone under-reports. A closed vault has no
 * `-wal`. After a checkpoint the log keeps its length until close, so this can
 * over-report by at most that much.
 */
async function vaultFileSize(vaultPath: string): Promise<number> {
  const [main, wal] = await Promise.all([
    stat(vaultPath),
    stat(`${vaultPath}-wal`).catch(() => null)
  ])
  return main.size + (wal?.size ?? 0)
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

function mapNativeError(error: NativeStoreError | NaiVaultError): NaiVaultError {
  // Guards such as requireNativeOpen throw ready-made NaiVault envelopes inside
  // the same try blocks as worker RPCs; keep their code instead of collapsing it
  // into native_failure. Error instances (worker/addon failures) are re-mapped
  // below so their raw native message never replaces the user-facing one.
  if (!(error instanceof Error) && isNaiVaultError(error)) return error
  if (isNativeCode(error, 'closed_session')) return createNaiVaultError('closed_session', error)
  if (isNativeCode(error, 'missing_password')) return createNaiVaultError('missing_password', error)
  if (isNativeCode(error, 'unexpected_password')) {
    return createNaiVaultError('unexpected_password', error)
  }
  if (isNativeCode(error, 'wrong_password')) return createNaiVaultError('wrong_password', error)
  if (isNativeCode(error, 'missing_file')) return createNaiVaultError('missing_file', error)
  if (isNativeCode(error, 'invalid_vault')) return createNaiVaultError('invalid_vault', error)
  if (isNativeCode(error, 'read_only_vault')) return createNaiVaultError('read_only_vault', error)
  if (isNativeCode(error, 'not_implemented')) return createNaiVaultError('not_implemented', error)
  if (isNativeCode(error, 'legacy_vault')) return createNaiVaultError('legacy_vault', error)
  if (isNativeCode(error, 'vault_in_use')) return createNaiVaultError('vault_in_use', error)
  return createNaiVaultError('native_failure', error)
}

/** Whether retrying an upgrade could help: not for a vault or folder problem. */
function isTransientUpgradeError(error: unknown): boolean {
  if (!(error instanceof Error)) return true
  const permanent: NaiVaultErrorCode[] = [
    'read_only_vault',
    'wrong_password',
    'missing_password',
    'invalid_vault',
    'vault_in_use'
  ]
  return !permanent.some((code) => isNativeCode(error, code))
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
    mountId: info.mountId,
    port: info.port,
    localAddress: info.localAddress,
    networkAddresses: info.networkAddresses,
    lanEnabled: info.lanEnabled,
    requiresPassword: info.authRequired,
    authMode: parseAuthMode(info.authMode, info.authRequired),
    discoverableAs: info.discoverableAs,
    defaultAccess: access.defaultAccess,
    itemRules: access.itemRules,
    protocolVersion: 4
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
    authMode: 'open',
    defaultAccess: access.defaultAccess,
    itemRules: access.itemRules,
    protocolVersion: 4
  }
}

/** The addon reports a plain string; anything unknown falls back on the password flag. */
function parseAuthMode(authMode: string, authRequired: boolean): ServerAuthMode {
  if (authMode === 'password' || authMode === 'pairing' || authMode === 'open') return authMode
  return authRequired ? 'password' : 'open'
}

function mapPairingStatus(status: NativePairingStatus): PairingStatus {
  return {
    required: status.required,
    available: status.available,
    code: status.code,
    expiresInMs: status.expiresInMs
  }
}
