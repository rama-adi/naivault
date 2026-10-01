import { randomUUID } from 'node:crypto'
import { zstdDecompressSync } from 'node:zlib'
import { Encoder, type Options } from 'cbor-x'
import { createNaiVaultError } from '../../../shared/errors'
import {
  attachNovelAiMetadataToPng,
  parseNovelAiMetadata,
  stripNovelAiMetadataFromPng
} from '../import-support'
import type {
  AddCategoryResponse,
  AddCategoryRequest,
  AssignCategoryResponse,
  AssignCategoryRequest,
  Caption,
  Category,
  CompressVaultResponse,
  DeleteCategoryResponse,
  DeleteCategoryRequest,
  DeleteImageResponse,
  DeleteImageRequest,
  FullImage,
  FullImageRequest,
  GalleryFilters,
  ImageMetadataRequest,
  ImportPreview,
  InsertImageResponse,
  InsertImageRequest,
  MigrateVaultSchemaResponse,
  NovelAIMetadata,
  RebuildTagsResponse,
  TagSummary,
  ThumbnailImage,
  ThumbnailPage,
  ThumbnailPageRequest,
  ThumbnailRequest,
  VaultCompressionConfig,
  VaultSession,
  VerifyRemoteVaultResponse
} from '../../../shared/types'
import type { VaultBackend } from './types'
import { parseLabel } from '../untrusted'

interface RemoteCaption {
  id: string
  image_id: string
  text: string
  caption_type: string
}

interface RemoteCategory {
  id: string
  title: string
  image_count?: number
}

/**
 * A `/v1/items` row: id, created_at (Unix seconds), captions in the store's
 * order as runs of one type, and category ids.
 */
type RemoteItem = [
  id: string,
  createdAt: number,
  captions: Array<[type: string, texts: string[]]>,
  categoryIds: string[]
]

interface RemoteItemPage {
  items: RemoteItem[]
  total: number
  next_offset?: number | null
  /** Title of every category the rows reference, by id. */
  categories: Record<string, string>
}

interface RemoteResponse {
  headers: Headers
  body: Uint8Array<ArrayBuffer>
  status: number
}

/** `GET /v1/info`. It is unauthenticated, so no field is trusted until parsed. */
interface RemoteInfoPayload {
  protocolVersion: number
  authRequired: boolean
  mode: string
  computerName: string
  fileName?: string
}

interface RemoteVaultInfo {
  authRequired: boolean
  mode: 'read' | 'write'
  fileName?: string
  computerName?: string
}

interface CallOptions {
  method?: 'GET' | 'POST' | 'DELETE'
  /** CBOR-encoded request body; `undefined` fields are left out. */
  body?: object
  authenticated?: boolean
}

export interface RemoteVaultTransportOptions {
  /** Deadline for ordinary requests. Long polls get their requested timeout plus this margin. */
  requestTimeoutMs?: number
  /** Total attempts for idempotent reads, including the first request. */
  readAttempts?: number
  retryDelayMs?: number
  /** Ask for zstd replies. Defaults to true for every host except loopback. */
  compress?: boolean
  /** Requests in flight at once; more wait their turn. Change long polls never wait. */
  maxConcurrentRequests?: number
}

const PROTOCOL_VERSION = 2
/**
 * Default cap on requests in flight per backend. Each one holds a socket and
 * a server thread, and a scrolling gallery asks for dozens of tiles at once;
 * past this many the vault's single store lock serializes them anyway.
 */
const MAX_CONCURRENT_REQUESTS = 8
/**
 * Ids per `/v1/items?ids=` request. Content-hash ids are 68 characters, so
 * this keeps the query well inside the server's 64 KiB header limit.
 */
const IDS_PER_REQUEST = 400
const RETRYABLE_STATUSES = new Set([408, 425, 429, 502, 503, 504])
/** Compressing loopback replies only costs CPU, so these never ask for zstd. */
const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]'])

/**
 * Plain CBOR as the Rust server's serde reads and writes it: maps instead of
 * cbor-x records, untagged byte strings for Uint8Arrays, and 64-bit integers
 * (cursors, timestamps, metadata numbers) as numbers rather than bigints.
 */
const cborOptions: Options & { int64AsNumber: boolean } = {
  useRecords: false,
  tagUint8Array: false,
  variableMapSize: true,
  // Honoured by the decoder but missing from cbor-x's Options typings.
  int64AsNumber: true
}
const cbor = new Encoder(cborOptions)

/** Body sent to `POST /v1/images`; image bytes travel as CBOR byte strings. */
interface RemoteInsertImagePayload {
  imageId?: string
  metadataCommentJson: string
  imageType: string
  image: Uint8Array
  thumbnail: Uint8Array
  createdAt?: number
}

export class RemoteVaultBackend implements VaultBackend {
  private token: string | null = null
  private connectionGeneration = 0
  private readonly activeRequests = new Set<AbortController>()
  private readonly requestSlots: RequestSlots

  constructor(
    private readonly endpoint: string,
    private readonly transport: RemoteVaultTransportOptions = {}
  ) {
    this.requestSlots = new RequestSlots(
      Math.max(1, transport.maxConcurrentRequests ?? MAX_CONCURRENT_REQUESTS)
    )
  }

  async connect(password?: string): Promise<VaultSession> {
    const { info } = await this.handshake(password)
    return {
      id: randomUUID(),
      vaultPath: this.endpoint,
      lockMode: info.authRequired ? 'password' : 'open',
      openedAt: new Date().toISOString(),
      source: 'remote',
      remoteHost: this.endpoint,
      remoteAccess: info.mode,
      displayName: info.fileName,
      remoteComputerName: info.computerName
    }
  }

  /**
   * Checks the password the same way `connect` does, then drops the token so
   * nothing stays signed in. Callers use a throwaway instance per check.
   */
  async verify(password?: string): Promise<VerifyRemoteVaultResponse> {
    try {
      const { info } = await this.handshake(password)
      return {
        endpoint: this.endpoint,
        authRequired: info.authRequired,
        mode: info.mode,
        fileName: info.fileName,
        computerName: info.computerName
      }
    } finally {
      await this.closeVault()
    }
  }

  /**
   * Adopts a bearer token the caller already holds instead of running the
   * `/v1/auth` handshake. The host app uses this with its own server's owner
   * token: it has already unlocked the vault, so no password is involved.
   */
  connectWithToken(token: string): void {
    this.abortActiveRequests()
    this.connectionGeneration += 1
    this.token = token
  }

  /** `GET /v1/info` then `POST /v1/auth`; keeps the bearer token for later requests. */
  private async handshake(password?: string): Promise<{ info: RemoteVaultInfo }> {
    this.abortActiveRequests()
    const generation = ++this.connectionGeneration
    this.token = null
    const payload = await this.call<Partial<RemoteInfoPayload> | null>('/v1/info', {
      authenticated: false
    })
    if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
    if (payload?.protocolVersion !== PROTOCOL_VERSION) {
      throw createNaiVaultError('invalid_vault', 'Protocol mismatch')
    }
    const info = parseRemoteInfo(payload)
    const auth = await this.call<{ token: string }>('/v1/auth', {
      method: 'POST',
      body: { password },
      authenticated: false
    })
    if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
    this.token = auth.token
    return { info }
  }

  async createVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async openVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async closeVault(): Promise<void> {
    this.connectionGeneration += 1
    this.token = null
    this.abortActiveRequests()
  }

  /**
   * One gallery page. `imageIds` pages through exactly those images (filters
   * then do not apply); otherwise the server filters and pages, except for
   * what it cannot do yet (free-text search, caption sorts, a caption type or
   * text on its own), which pages over every row on this side.
   */
  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    if (request.imageIds) return this.loadThumbnailPageByIds(request, request.imageIds)
    const filters = request.filters ?? {}
    if (!canFilterOnServer(filters)) return this.loadClientFilteredThumbnailPage(request)
    const offset = request.offset ?? 0
    const params = new URLSearchParams({
      limit: String(request.limit),
      offset: String(offset)
    })
    if (request.categoryId) params.set('categoryId', request.categoryId)
    if (filters.sort) params.set('sort', filters.sort)
    if (filters.categoryMode) params.set('categoryMode', filters.categoryMode)
    if (filters.categoryIds?.length) params.set('categoryIds', filters.categoryIds.join(','))
    const cutoff = createdWithinCutoff(filters.createdWithin)
    if (cutoff) params.set('minCreatedAt', String(Math.ceil(cutoff / 1000)))
    const captionType = filters.captionType?.trim()
    const captionText = filters.captionText?.trim()
    if (captionType && captionText) {
      params.set('captionType', captionType)
      params.set('captionText', captionText)
    }
    const page = await this.call<RemoteItemPage>(`/v1/items?${params}`)
    return {
      items: mapItems(page),
      limit: request.limit,
      offset,
      total: page.total,
      nextOffset: page.next_offset ?? undefined
    }
  }

  /** Pages through `imageIds` here, asking only for the current page's ids. */
  private async loadThumbnailPageByIds(
    request: ThumbnailPageRequest,
    imageIds: string[]
  ): Promise<ThumbnailPage> {
    const offset = request.offset ?? 0
    const pageIds = imageIds.slice(offset, offset + request.limit)
    const chunks: string[][] = []
    for (let start = 0; start < pageIds.length; start += IDS_PER_REQUEST) {
      chunks.push(pageIds.slice(start, start + IDS_PER_REQUEST))
    }
    const pages = await Promise.all(
      chunks.map((ids) =>
        this.call<RemoteItemPage>(
          `/v1/items?${new URLSearchParams({ limit: String(ids.length), ids: ids.join(',') })}`
        )
      )
    )
    const nextOffset = offset + pageIds.length
    return {
      items: pages.flatMap(mapItems),
      limit: request.limit,
      offset,
      total: imageIds.length,
      nextOffset: nextOffset < imageIds.length ? nextOffset : undefined
    }
  }

  private async loadClientFilteredThumbnailPage(
    request: ThumbnailPageRequest
  ): Promise<ThumbnailPage> {
    const filters = request.filters ?? {}
    const filtered: ThumbnailPage['items'] = []
    for (let offset: number | undefined = 0; offset !== undefined; ) {
      const params = new URLSearchParams({ limit: '1000', offset: String(offset) })
      if (request.categoryId) params.set('categoryId', request.categoryId)
      const page = await this.call<RemoteItemPage>(`/v1/items?${params}`)
      for (const item of mapItems(page)) {
        if (thumbnailMatchesFilters(item, filters)) filtered.push(item)
      }
      offset = page.next_offset ?? undefined
    }
    filtered.sort((left, right) => compareThumbnails(left, right, filters.sort ?? 'newest'))
    const offset = request.offset ?? 0
    const items = filtered.slice(offset, offset + request.limit)
    const nextOffset = offset + items.length
    return {
      items,
      limit: request.limit,
      offset,
      total: filtered.length,
      nextOffset: nextOffset < filtered.length ? nextOffset : undefined
    }
  }

  /** Raw thumbnail bytes; the server types them and never zstd-compresses images. */
  async loadThumbnail(request: ThumbnailRequest): Promise<ThumbnailImage> {
    const response = await this.request(
      `/v1/images/${encodeURIComponent(request.imageId)}/thumbnail`
    )
    return {
      mimeType: response.headers.get('content-type') ?? 'application/octet-stream',
      data: response.body
    }
  }

  async loadCaptions(): Promise<Caption[]> {
    return (await this.call<RemoteCaption[]>('/v1/captions')).map(mapCaption)
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    const rows =
      await this.call<
        Array<{ text: string; caption_type: string; image_count: number; image_ids: string[] }>
      >('/v1/tags')
    return rows.map((row) => ({
      text: row.text,
      normalizedText: row.text.trim().toLowerCase(),
      type: row.caption_type,
      imageCount: row.image_count,
      imageIds: row.image_ids
    }))
  }

  async loadCategories(): Promise<Category[]> {
    return (await this.call<RemoteCategory[]>('/v1/categories')).map(mapCategory)
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    // Both requests start together; only PNGs carry metadata, so the metadata
    // outcome is ignored (never left unhandled) for any other format.
    const metadataRequest = request.includeMetadata
      ? this.loadMetadataJson(request.imageId)
      : undefined
    void metadataRequest?.catch(() => undefined)
    const response = await this.request(`/v1/images/${encodeURIComponent(request.imageId)}/full`)
    const mimeType = response.headers.get('content-type') ?? 'application/octet-stream'
    const data = response.body
    if (!metadataRequest || mimeType !== 'image/png') {
      return { imageId: request.imageId, mimeType, data }
    }
    const metadata = await metadataRequest
    return {
      imageId: request.imageId,
      mimeType,
      data: metadata ? attachNovelAiMetadataToPng(data, metadata) : data
    }
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    const metadata = await this.loadMetadataJson(request.imageId)
    return metadata ? parseNovelAiMetadata(metadata) : null
  }

  /** The stored NovelAI comment JSON, verbatim. */
  private async loadMetadataJson(imageId: string): Promise<string | null> {
    return this.call(`/v1/images/${encodeURIComponent(imageId)}/metadata`)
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
  /**
   * PNGs travel without their NovelAI comment chunk: the vault stores that
   * JSON on its own and `loadFullImage` re-attaches it, so sending it twice
   * would only cost bytes on the wire and in the vault.
   */
  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    const strip = (bytes: Uint8Array): Uint8Array =>
      request.imageType === 'image/png'
        ? stripNovelAiMetadataFromPng(bytes, request.metadataCommentJson)
        : bytes
    const body: RemoteInsertImagePayload = {
      imageId: request.imageId,
      metadataCommentJson: request.metadataCommentJson,
      imageType: request.imageType,
      image: strip(request.image),
      thumbnail: strip(request.thumbnail),
      createdAt: request.createdAt
    }
    return this.call('/v1/images', { method: 'POST', body })
  }
  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    return this.call(`/v1/images/${encodeURIComponent(request.imageId)}`, { method: 'DELETE' })
  }
  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    return this.call('/v1/categories', { method: 'POST', body: { title: request.title } })
  }
  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    return this.call(`/v1/categories/${encodeURIComponent(request.categoryId)}`, {
      method: 'DELETE'
    })
  }
  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    return this.call(`/v1/images/${encodeURIComponent(request.imageId)}/categories`, {
      method: 'POST',
      body: { categoryId: request.categoryId }
    })
  }
  async previewImport(): Promise<ImportPreview> {
    throw createNaiVaultError('not_implemented')
  }

  /**
   * Long-polls the vault's change feed. Without `since` this answers
   * immediately with the current cursor (a baseline); with `since` it blocks
   * server-side until anything mutates or `timeoutMs` elapses, so callers can
   * loop on it to hear about changes the moment they happen.
   */
  async waitForChanges(
    since?: number,
    timeoutMs = 25_000
  ): Promise<{ changed: boolean; cursor: number }> {
    const params = new URLSearchParams({ timeoutMs: String(timeoutMs) })
    if (since !== undefined) params.set('since', String(since))
    const { cursor } = await this.call<{ cursor: number }>(`/v1/changes?${params}`)
    return { changed: since !== undefined && cursor !== since, cursor }
  }

  /**
   * One CBOR round trip. The body goes out as a fixed-length byte array: the
   * compact Rust HTTP reader deliberately accepts Content-Length framing only,
   * and an explicit length keeps fetch from choosing chunked encoding.
   */
  private async call<T>(path: string, options: CallOptions = {}): Promise<T> {
    const { method = 'GET', body, authenticated = true } = options
    const init: RequestInit = { method }
    if (body) {
      const bytes = cbor.encode(
        Object.fromEntries(Object.entries(body).filter(([, value]) => value !== undefined))
      )
      // SAFETY: cbor-x writes into Buffer.allocUnsafeSlow memory, which is a
      // plain ArrayBuffer, never a SharedArrayBuffer.
      init.body = bytes as Uint8Array<ArrayBuffer>
      init.headers = {
        'content-type': 'application/cbor',
        'content-length': String(bytes.byteLength)
      }
    }
    const response = await this.request(path, authenticated, init)
    const payload =
      response.headers.get('x-zstd') === '1' ? zstdDecompressSync(response.body) : response.body
    // SAFETY: callers pass the documented CBOR contract for each endpoint
    // (RemotePage, RemoteCaption, metadata JSON text, ...); the codec
    // yields the plain data model those contracts describe.
    return cbor.decode(payload) as T
  }

  private async request(
    path: string,
    authenticated = true,
    init: RequestInit = {}
  ): Promise<RemoteResponse> {
    const headers = new Headers(init.headers)
    if (authenticated) {
      if (!this.token) throw createNaiVaultError('closed_session')
      headers.set('authorization', `Bearer ${this.token}`)
    }
    const method = (init.method ?? 'GET').toUpperCase()
    const attempts =
      method === 'GET' || method === 'HEAD' ? readAttempts(this.transport.readAttempts) : 1
    const url = new URL(path, `${this.endpoint}/`)
    // Custom headers rather than Content-Encoding so fetch never decodes on its own.
    if (this.transport.compress ?? !LOOPBACK_HOSTS.has(url.hostname)) {
      headers.set('x-accept-zstd', '1')
    }
    const timeoutMs = requestTimeout(path, this.transport.requestTimeoutMs ?? 15_000)
    // A parked long poll would hold its slot for up to a minute.
    const slots = url.pathname === '/v1/changes' ? undefined : this.requestSlots
    const generation = this.connectionGeneration
    let lastRejection: Error | undefined

    for (let attempt = 1; attempt <= attempts; attempt += 1) {
      if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
      let response: RemoteResponse
      try {
        const queued = slots?.acquire()
        if (queued) await queued
        try {
          // The vault may have closed while this request waited for a slot.
          if (generation !== this.connectionGeneration) throw new RequestCancelledError()
          response = await this.fetchWithTimeout(url, { ...init, headers }, timeoutMs)
        } finally {
          slots?.release()
        }
      } catch (error) {
        // A rejected fetch means the address never answered at all (refused,
        // unreachable, timeout) — a different problem from the server saying
        // no. Safe reads are retried because they cannot duplicate mutations.
        lastRejection = error instanceof Error ? error : new Error(String(error))
        if (lastRejection instanceof RequestCancelledError) {
          throw createNaiVaultError('closed_session')
        }
        if (attempt < attempts) {
          await retryDelay(this.transport.retryDelayMs ?? 150, attempt)
          continue
        }
        throw createNaiVaultError(
          'unreachable_host',
          unreachableCause(this.endpoint, lastRejection)
        )
      }

      if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
      if (response.status >= 200 && response.status < 300) return response
      if (RETRYABLE_STATUSES.has(response.status) && attempt < attempts) {
        await retryDelay(this.transport.retryDelayMs ?? 150, attempt, response.headers)
        continue
      }
      if (response.status === 401) throw createNaiVaultError('wrong_password')
      if (response.status === 403) throw createNaiVaultError('access_denied')
      if (response.status === 404) throw createNaiVaultError('invalid_vault')
      throw createNaiVaultError('native_failure', `Remote server returned ${response.status}`)
    }

    // The loop always returns or throws; this keeps TypeScript's control-flow
    // analysis honest if its bounds are changed later.
    throw createNaiVaultError(
      'unreachable_host',
      unreachableCause(this.endpoint, lastRejection ?? new Error('Request failed'))
    )
  }

  private async fetchWithTimeout(
    url: URL,
    init: RequestInit,
    timeoutMs: number
  ): Promise<RemoteResponse> {
    const controller = new AbortController()
    const onAbort = (): void => controller.abort(new RequestCancelledError())
    init.signal?.addEventListener('abort', onAbort, { once: true })
    if (init.signal?.aborted) onAbort()
    this.activeRequests.add(controller)
    const timer = setTimeout(() => controller.abort(new RequestTimeoutError(timeoutMs)), timeoutMs)
    try {
      const response = await fetch(url, { ...init, signal: controller.signal })
      // Keep the deadline active until the body finishes, rather than only
      // until headers arrive. Keep the original ArrayBuffer as a Uint8Array
      // view so large images are not copied into a second Response object.
      const body = await response.arrayBuffer()
      return {
        body: new Uint8Array(body),
        status: response.status,
        headers: response.headers
      }
    } catch (error) {
      if (controller.signal.aborted && controller.signal.reason instanceof Error) {
        throw controller.signal.reason
      }
      throw error
    } finally {
      clearTimeout(timer)
      this.activeRequests.delete(controller)
      init.signal?.removeEventListener('abort', onAbort)
    }
  }

  private abortActiveRequests(): void {
    for (const controller of this.activeRequests) controller.abort(new RequestCancelledError())
    this.activeRequests.clear()
  }
}

/** A FIFO counting semaphore: at most `limit` holders, served in arrival order. */
class RequestSlots {
  private held = 0
  private readonly waiting: Array<() => void> = []

  constructor(private readonly limit: number) {}

  /** Takes a free slot synchronously; only a full set of slots returns a promise to wait on. */
  acquire(): Promise<void> | undefined {
    if (this.held < this.limit) {
      this.held += 1
      return undefined
    }
    return new Promise<void>((resolve) => this.waiting.push(resolve))
  }

  release(): void {
    // A waiter takes over the released slot, so `held` stays the same.
    const next = this.waiting.shift()
    if (next) next()
    else this.held -= 1
  }
}

class RequestCancelledError extends Error {}

class RequestTimeoutError extends Error {
  constructor(timeoutMs: number) {
    super(`Request timed out after ${timeoutMs}ms`)
  }
}

function requestTimeout(path: string, defaultTimeoutMs: number): number {
  const url = new URL(path, 'http://remote.invalid')
  if (url.pathname !== '/v1/changes') return defaultTimeoutMs
  const longPollMs = Number(url.searchParams.get('timeoutMs'))
  return Number.isFinite(longPollMs) && longPollMs >= 0
    ? Math.max(defaultTimeoutMs, longPollMs + 5_000)
    : defaultTimeoutMs
}

function readAttempts(configured: number | undefined): number {
  if (configured === undefined || !Number.isFinite(configured)) return 3
  return Math.min(5, Math.max(1, Math.floor(configured)))
}

async function retryDelay(baseMs: number, attempt: number, headers?: Headers): Promise<void> {
  const retryAfter = headers?.get('retry-after')
  const retryAfterMs =
    retryAfter === null || retryAfter === undefined ? NaN : Number(retryAfter) * 1_000
  const delayMs = Number.isFinite(retryAfterMs)
    ? Math.min(Math.max(0, retryAfterMs), 5_000)
    : Math.max(0, baseMs) * 2 ** (attempt - 1)
  if (delayMs > 0) await new Promise((resolve) => setTimeout(resolve, delayMs))
}

function parseRemoteInfo(payload: Partial<RemoteInfoPayload>): RemoteVaultInfo {
  return {
    authRequired: payload.authRequired === true,
    mode: payload.mode === 'write' ? 'write' : 'read',
    fileName: parseLabel(payload.fileName),
    computerName: parseLabel(payload.computerName)
  }
}

export function normalizeRemoteEndpoint(host: string): string {
  // IPC payloads are untrusted: a missing host must not become `http://undefined`.
  if (!host?.trim()) throw createNaiVaultError('invalid_vault', 'Server address is required')
  const withScheme = /^[a-z][a-z\d+.-]*:\/\//i.test(host) ? host : `http://${host}`
  const url = new URL(withScheme)
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw createNaiVaultError('invalid_vault', 'Server address must use HTTP or HTTPS')
  }
  url.pathname = ''
  url.search = ''
  url.hash = ''
  return url.toString().replace(/\/$/, '')
}

/**
 * Diagnostic context for a fetch that never got an HTTP answer: the endpoint
 * plus the OS errno when available, e.g. `http://192.168.1.10:47474: ECONNREFUSED`.
 */
function unreachableCause(endpoint: string, error: Error): string {
  // Node's undici wraps the errno as `cause.code` on socket-level failures.
  const errno =
    error.cause instanceof Object && 'code' in error.cause ? String(error.cause.code) : undefined
  const detail = errno ?? (error instanceof RequestTimeoutError ? error.message : undefined)
  return [endpoint, detail].filter(Boolean).join(': ')
}

function mapCategory(row: RemoteCategory): Category {
  return { id: row.id, title: row.title, imageCount: row.image_count }
}

function mapCaption(row: RemoteCaption): Caption {
  return {
    id: row.id,
    imageId: row.image_id,
    text: row.text,
    normalizedText: row.text.trim().toLowerCase(),
    type: row.caption_type
  }
}

/**
 * Expands `/v1/items` rows into gallery thumbnails. `primaryCaption` and
 * `searchText` are derived exactly as the store's summary rows did: the first
 * generic caption (else the first caption), and the lowercase captions then
 * category titles, one per line. Rows of one page share category objects.
 */
function mapItems(page: RemoteItemPage): ThumbnailPage['items'] {
  const categories = new Map<string, Category>()
  for (const [id, title] of Object.entries(page.categories)) categories.set(id, { id, title })
  return page.items.map(([id, createdAt, runs, categoryIds]) => {
    const captions = runs.flatMap(([type, texts]) => texts.map((text) => ({ type, text })))
    const itemCategories = categoryIds.map(
      (categoryId) => categories.get(categoryId) ?? { id: categoryId, title: '' }
    )
    const primary = captions.find((caption) => caption.type === 'generic') ?? captions[0]
    return {
      imageId: id,
      createdAt: new Date(createdAt * 1000).toISOString(),
      primaryCaption: primary?.text,
      searchText: [
        ...captions.map((caption) => caption.text.toLowerCase()),
        ...itemCategories.map((category) => category.title.toLowerCase())
      ].join('\n'),
      captions,
      categories: itemCategories
    }
  })
}

function thumbnailMatchesFilters(
  item: ThumbnailPage['items'][number],
  filters: Partial<GalleryFilters>
): boolean {
  const search = filters.search?.trim().toLowerCase()
  if (search && !item.searchText?.includes(search)) return false
  const caption = filters.captionText?.trim().toLowerCase()
  if (caption && !item.searchText?.includes(caption)) return false
  const cutoff = createdWithinCutoff(filters.createdWithin)
  if (cutoff && new Date(item.createdAt).getTime() < cutoff) return false
  const categoryIds = filters.categoryIds ?? []
  const itemCategoryIds = new Set(item.categories.map((category) => category.id))
  if (filters.categoryMode === 'categorized' && item.categories.length === 0) return false
  if (filters.categoryMode === 'uncategorized' && item.categories.length > 0) return false
  if (filters.categoryMode === 'selected_any' && !categoryIds.some((id) => itemCategoryIds.has(id)))
    return false
  if (
    filters.categoryMode === 'selected_all' &&
    (categoryIds.length === 0 || !categoryIds.every((id) => itemCategoryIds.has(id)))
  )
    return false
  return true
}

/** What `/v1/items` can filter and page itself; see `loadThumbnailPage`. */
function canFilterOnServer(filters: Partial<GalleryFilters>): boolean {
  const sort = filters.sort ?? 'newest'
  return (
    (sort === 'newest' || sort === 'oldest') &&
    !filters.search?.trim() &&
    !filters.captionType?.trim() === !filters.captionText?.trim()
  )
}

function compareThumbnails(
  left: ThumbnailPage['items'][number],
  right: ThumbnailPage['items'][number],
  sort: GalleryFilters['sort'] | undefined
): number {
  if (sort === 'oldest')
    return new Date(left.createdAt).getTime() - new Date(right.createdAt).getTime()
  if (sort === 'caption_asc')
    return (left.primaryCaption ?? '').localeCompare(right.primaryCaption ?? '')
  if (sort === 'caption_desc')
    return (right.primaryCaption ?? '').localeCompare(left.primaryCaption ?? '')
  return new Date(right.createdAt).getTime() - new Date(left.createdAt).getTime()
}

function createdWithinCutoff(
  createdWithin: GalleryFilters['createdWithin'] | undefined
): number | null {
  const now = Date.now()
  if (createdWithin === '24h') return now - 86_400_000
  if (createdWithin === '7d') return now - 604_800_000
  if (createdWithin === '30d') return now - 2_592_000_000
  if (createdWithin === '365d') return now - 31_536_000_000
  return null
}
