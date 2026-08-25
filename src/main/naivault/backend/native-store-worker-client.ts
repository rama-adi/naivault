import { Worker } from 'node:worker_threads'
import { nativeModuleCandidates } from '../native-module'
import type {
  NativeCaption,
  NativeCategory,
  NativeCompressionConfig,
  NativeFullImage,
  NativeTagSummary,
  NativeThumbnailPage,
  NativeThumbnailSummaryPage,
  NativeVaultScanResult,
  NativeServerConfig,
  NativeServerInfo,
  NativeServerAccessRule
} from './types'

export interface NativeStoreSessionInfo {
  schemaVersion: number
  backcompatTarget: number | null
  needsMigration: boolean
}

export interface NativeFilteredThumbnailSummaryFilter {
  minCreatedAt?: number
  sort: 'newest' | 'oldest'
  categoryMode: 'any' | 'categorized' | 'uncategorized' | 'selected_any' | 'selected_all'
  categoryIds: string[]
  captionType?: string
  captionText?: string
}

export interface NativeSummaryFallbackFilters {
  sort?: 'newest' | 'oldest' | 'caption_asc' | 'caption_desc'
  createdWithin?: 'any' | '24h' | '7d' | '30d' | '365d'
  categoryMode?: 'any' | 'categorized' | 'uncategorized' | 'selected_any' | 'selected_all'
  categoryIds?: string[]
  search?: string
  captionType?: string
  captionText?: string
}

export interface NativeStoreWorkerOperations {
  createVault: [string, 'open' | 'password', string | undefined, NativeStoreSessionInfo]
  openVault: [string, string | undefined, NativeStoreSessionInfo]
  close: [void]
  compressionConfig: [NativeCompressionConfig]
  loadThumbnailPage: [number, number, string | undefined, NativeThumbnailPage]
  loadThumbnailSummaryPage: [number, number, string | undefined, NativeThumbnailSummaryPage]
  loadFilteredThumbnailSummaryPage: [
    NativeFilteredThumbnailSummaryFilter,
    number,
    number,
    string | undefined,
    NativeThumbnailSummaryPage
  ]
  loadFallbackFilteredThumbnailSummaryPage: [
    NativeSummaryFallbackFilters,
    number,
    number,
    string | undefined,
    NativeThumbnailSummaryPage
  ]
  findImageIdsByCaption: [string, string, string[]]
  loadImageCaptions: [string, NativeCaption[]]
  loadThumbnailsByIds: [string[], number, number, NativeThumbnailPage]
  loadCaptions: [NativeCaption[]]
  loadTagSummaries: [NativeTagSummary[]]
  loadCategories: [NativeCategory[]]
  loadFullImage: [string, NativeFullImage]
  loadImageMetadata: [string, string | undefined | null]
  insertImage: [
    string | undefined,
    string,
    string,
    Uint8Array,
    Uint8Array,
    number | undefined,
    string
  ]
  updateThumbnail: [string, Uint8Array, boolean]
  deleteImage: [string, boolean]
  addCategory: [string, string]
  deleteCategory: [string, boolean]
  assignCategory: [string, string, boolean]
  startServer: [NativeServerConfig, NativeServerInfo]
  stopServer: [boolean]
  serverStatus: [NativeServerInfo]
  updateServerAccess: [string, NativeServerAccessRule[] | undefined, NativeServerInfo]
  scanLanVaults: [number | undefined, NativeVaultScanResult[]]
}

/**
 * Every payload the store worker can attach to a successful reply: exactly the
 * result types declared by the operations in `NativeStoreWorkerOperations`.
 */
type NativeStoreWorkerReply =
  | NativeStoreSessionInfo
  | NativeCompressionConfig
  | NativeThumbnailPage
  | NativeThumbnailSummaryPage
  | NativeCaption[]
  | NativeTagSummary[]
  | NativeCategory[]
  | NativeVaultScanResult[]
  | NativeFullImage
  | string[]
  | string
  | boolean
  | undefined

interface PendingReply {
  resolve: (value: NativeStoreWorkerReply) => void
  reject: (error: Error) => void
}

type Request = { id: number; operation: string; args: unknown[] }
type Response =
  | { id: number; ok: true; value: NativeStoreWorkerReply }
  | { id: number; ok: false; error: { message: string; code?: string } }

export class NativeStoreWorkerError extends Error {
  readonly code?: string

  constructor(message: string, code?: string) {
    super(message)
    this.name = 'NativeStoreWorkerError'
    this.code = code
  }
}

/**
 * Owns the native addon and its active vault handle outside Electron's event loop.
 * The addon is synchronous, so every store operation is an RPC even when the caller
 * only needs a small result. Keeping a single worker also preserves SQLite's one-store
 * lifecycle and lets main-process caches stay lightweight and synchronous.
 */
export class NativeStoreWorkerClient {
  private worker: Worker | null = null
  private nextId = 1
  private readonly pending = new Map<number, PendingReply>()

  constructor(private readonly onFailure?: (error: Error) => void) {}

  private startWorker(): Worker {
    const worker = new Worker(nativeStoreWorkerSource(), {
      eval: true,
      workerData: { nativeModuleCandidates: nativeModuleCandidates() }
    })
    // The app owns the lifecycle of the worker; an idle backend must not keep tests
    // or an otherwise closed Electron process alive.
    worker.unref()
    worker.on('message', (response: Response) => this.handleResponse(response))
    worker.on('error', (error) => this.handleWorkerFailure(worker, error))
    worker.on('exit', (code) => {
      if (code !== 0)
        this.handleWorkerFailure(worker, new Error(`Native store worker exited with code ${code}`))
    })
    this.worker = worker
    return worker
  }

  private getWorker(): Worker {
    return this.worker ?? this.startWorker()
  }

  call<Operation extends keyof NativeStoreWorkerOperations>(
    operation: Operation,
    ...args: NativeStoreWorkerOperations[Operation] extends [...infer Args, unknown] ? Args : never
  ): Promise<
    NativeStoreWorkerOperations[Operation] extends [...unknown[], infer Result] ? Result : never
  > {
    const id = this.nextId++
    const reply = new Promise<NativeStoreWorkerReply>((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.getWorker().postMessage({ id, operation, args } satisfies Request)
    })
    // SAFETY: the worker handler for `operation` resolves this id with exactly
    // the result type declared for that operation in NativeStoreWorkerOperations;
    // the wider reply union only exists because all operations share one channel.
    return reply as Promise<
      NativeStoreWorkerOperations[Operation] extends [...unknown[], infer Result] ? Result : never
    >
  }

  private handleResponse(response: Response): void {
    const pending = this.pending.get(response.id)
    if (!pending) return
    this.pending.delete(response.id)
    if (response.ok) {
      pending.resolve(response.value)
    } else {
      pending.reject(new NativeStoreWorkerError(response.error.message, response.error.code))
    }
  }

  private handleWorkerFailure(worker: Worker, error: Error): void {
    // `error` is followed by `exit`; only the currently-owned worker may clear
    // backend state, otherwise an old exit can discard a just-created replacement.
    if (this.worker !== worker) return
    this.worker = null
    this.rejectPending(error)
    this.onFailure?.(error)
  }

  private rejectPending(error: Error): void {
    for (const pending of this.pending.values()) pending.reject(error)
    this.pending.clear()
  }
}

function nativeStoreWorkerSource(): string {
  return `
    const { parentPort, workerData } = require('node:worker_threads')

    function loadNativeModule(candidates) {
      const errors = []
      for (const candidate of candidates) {
        try { return require(candidate) }
        catch (error) { errors.push(error && error.message ? error.message : String(error)) }
      }
      throw new Error('Unable to load NaiVault native module in store worker: ' + errors.join(' | '))
    }

    const native = loadNativeModule(workerData.nativeModuleCandidates)
    let store = null

    function requireStore() {
      if (!store) {
        const error = new Error('This vault session has ended. Reopen the vault and try again.')
        error.code = 'closed_session'
        throw error
      }
      return store
    }

    function sessionInfo() {
      const activeStore = requireStore()
      return {
        schemaVersion: activeStore.schemaVersion(),
        backcompatTarget: activeStore.backcompatTarget(),
        needsMigration: activeStore.needsSchemaMigration()
      }
    }

    const handlers = {
      createVault(vaultPath, lockMode, password) {
        if (store) store.close()
        store = native.NativeVaultStore.createVault(vaultPath, lockMode, password)
        return sessionInfo()
      },
      openVault(vaultPath, password) {
        if (store) store.close()
        store = native.NativeVaultStore.openVault(vaultPath, password)
        return sessionInfo()
      },
      close() { if (store) store.close(); store = null },
      compressionConfig() { return requireStore().compressionConfig() },
      loadThumbnailPage(limit, offset, categoryId) { return requireStore().loadThumbnailPage(limit, offset, categoryId) },
      loadThumbnailSummaryPage(limit, offset, categoryId) { return requireStore().loadThumbnailSummaryPage(limit, offset, categoryId) },
      loadFilteredThumbnailSummaryPage(filter, limit, offset, categoryId) {
        return requireStore().loadFilteredThumbnailSummaryPage(filter, limit, offset, categoryId)
      },
      loadFallbackFilteredThumbnailSummaryPage(filters, limit, offset, categoryId) {
        const activeStore = requireStore()
        const items = []
        let pageOffset = 0
        const pageLimit = 500
        for (let index = 0; index < 200; index += 1) {
          const page = activeStore.loadThumbnailSummaryPage(pageLimit, pageOffset, categoryId)
          items.push(...page.items)
          if (typeof page.nextOffset === 'number') {
            pageOffset = page.nextOffset
            continue
          }
          const nextOffset = pageOffset + page.items.length
          if (page.items.length < pageLimit || nextOffset >= page.total) break
          pageOffset = nextOffset
        }
        const normalizedCaptionText = filters.captionText && filters.captionText.trim().toLowerCase()
        const captionIds = normalizedCaptionText
          ? new Set(
              (filters.captionType
                ? [filters.captionType]
                : ['generic', 'undesired', 'chara', 'chara_undesired']
              ).flatMap((captionType) => activeStore.findImageIdsByCaption(captionType, normalizedCaptionText))
            )
          : null
        const filtered = items
          .filter((item) => summaryMatchesFilters(item, filters))
          .filter((item) => !captionIds || captionIds.has(item.id))
          .sort((left, right) => compareSummaryItems(left, right, filters.sort || 'newest'))
        const pageItems = filtered.slice(offset, offset + limit)
        const nextOffset = offset + pageItems.length
        return {
          items: pageItems,
          total: filtered.length,
          nextOffset: nextOffset < filtered.length ? nextOffset : undefined
        }
      },
      findImageIdsByCaption(captionType, text) { return requireStore().findImageIdsByCaption(captionType, text) },
      loadImageCaptions(imageId) { return requireStore().loadImageCaptions(imageId) },
      loadThumbnailsByIds(imageIds, limit, offset) { return requireStore().loadThumbnailsByIds(imageIds, limit, offset) },
      loadCaptions() { return requireStore().loadCaptions() },
      loadTagSummaries() { return requireStore().loadTagSummaries() },
      loadCategories() { return requireStore().loadCategories() },
      loadFullImage(imageId) { return requireStore().loadFullImage(imageId) },
      loadImageMetadata(imageId) { return requireStore().loadImageMetadata(imageId) },
      insertImage(imageId, metadataCommentJson, imageType, image, thumbnail, createdAt) {
        return requireStore().insertImage(imageId, metadataCommentJson, imageType, image, thumbnail, createdAt)
      },
      updateThumbnail(imageId, thumbnail) { return requireStore().updateThumbnail(imageId, thumbnail) },
      deleteImage(imageId) { return requireStore().deleteImage(imageId) },
      addCategory(title) { return requireStore().addCategory(title) },
      deleteCategory(categoryId) { return requireStore().deleteCategory(categoryId) },
      assignCategory(imageId, categoryId) { return requireStore().assignCategory(imageId, categoryId) },
      startServer(config) { return requireStore().startServer(config) },
      stopServer() { return requireStore().stopServer() },
      serverStatus() { return requireStore().serverStatus() },
      updateServerAccess(defaultAccess, itemRules) {
        return requireStore().updateServerAccess(defaultAccess, itemRules)
      },
      scanLanVaults(timeoutMs) { return native.scanLanVaults(timeoutMs) }
    }

    parentPort.on('message', ({ id, operation, args }) => {
      try {
        const handler = handlers[operation]
        if (!handler) throw new Error('Unknown native store operation: ' + operation)
        const value = handler(...args)
        // Native image reads return freshly allocated Buffers. Transfer full backing
        // buffers rather than cloning multi-megabyte image/thumbnail payloads back
        // onto Electron's event loop. Views into a shared slab stay cloned safely.
        parentPort.postMessage({ id, ok: true, value }, collectTransferables(value))
      } catch (error) {
        parentPort.postMessage({
          id,
          ok: false,
          error: {
            message: error && error.message ? error.message : String(error),
            code: error && error.code ? String(error.code) : undefined
          }
        })
      }
    })

    function summaryMatchesFilters(item, filters) {
      const searchText = buildSearchText(item)
      const search = filters.search && filters.search.trim().toLowerCase()
      if (search && !searchText.includes(search)) return false
      const cutoff = createdWithinCutoff(filters.createdWithin)
      if (cutoff && item.createdAt * 1000 < cutoff) return false
      const categoryMode = filters.categoryMode || 'any'
      const categoryIds = filters.categoryIds || []
      const itemCategoryIds = new Set(item.categories.map((category) => category.id))
      if (categoryMode === 'categorized' && item.categories.length === 0) return false
      if (categoryMode === 'uncategorized' && item.categories.length > 0) return false
      if (categoryMode === 'selected_any' && !categoryIds.some((id) => itemCategoryIds.has(id))) return false
      if (categoryMode === 'selected_all' && (categoryIds.length === 0 || !categoryIds.every((id) => itemCategoryIds.has(id)))) return false
      return true
    }

    function buildSearchText(item) {
      return [item.id, item.searchText, ...item.categories.map((category) => category.title)]
        .filter(Boolean)
        .join('\\n')
        .toLowerCase()
    }

    function compareSummaryItems(left, right, sort) {
      if (sort === 'oldest') return left.createdAt - right.createdAt
      if (sort === 'caption_asc') return (left.primaryCaption || '').localeCompare(right.primaryCaption || '')
      if (sort === 'caption_desc') return (right.primaryCaption || '').localeCompare(left.primaryCaption || '')
      return right.createdAt - left.createdAt
    }

    function createdWithinCutoff(createdWithin) {
      const now = Date.now()
      if (createdWithin === '24h') return now - 24 * 60 * 60 * 1000
      if (createdWithin === '7d') return now - 7 * 24 * 60 * 60 * 1000
      if (createdWithin === '30d') return now - 30 * 24 * 60 * 60 * 1000
      if (createdWithin === '365d') return now - 365 * 24 * 60 * 60 * 1000
      return null
    }

    function collectTransferables(value, transferables = [], seen = new Set()) {
      if (!value || typeof value !== 'object' || seen.has(value)) return transferables
      seen.add(value)
      if (ArrayBuffer.isView(value)) {
        if (
          !Buffer.isBuffer(value) &&
          value.buffer instanceof ArrayBuffer &&
          value.byteOffset === 0 &&
          value.byteLength === value.buffer.byteLength
        ) {
          if (!transferables.includes(value.buffer)) transferables.push(value.buffer)
        }
        return transferables
      }
      if (Array.isArray(value)) {
        for (const item of value) collectTransferables(item, transferables, seen)
      } else {
        for (const item of Object.values(value)) collectTransferables(item, transferables, seen)
      }
      return transferables
    }
  `
}
