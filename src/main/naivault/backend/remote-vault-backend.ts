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
  ThumbnailPage,
  ThumbnailPageRequest,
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

interface RemoteSummary {
  id: string
  created_at: number
  primary_caption?: string
  search_text: string
  categories: RemoteCategory[]
}

interface RemoteThumbnail extends RemoteSummary {
  thumbnail: Uint8Array
  captions: RemoteCaption[]
}

interface RemotePage<T> {
  items: T[]
  total: number
  next_offset?: number
}

interface RemoteResponse {
  headers: Headers
  body: Uint8Array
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
}

const PROTOCOL_VERSION = 2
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

  constructor(
    private readonly endpoint: string,
    private readonly transport: RemoteVaultTransportOptions = {}
  ) {}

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

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    if (request.filters) return this.loadFilteredThumbnailPage(request)
    const params = new URLSearchParams({
      limit: String(request.limit),
      offset: String(request.offset ?? 0)
    })
    if (request.categoryId) params.set('categoryId', request.categoryId)
    if (request.imageIds?.length) params.set('ids', request.imageIds.join(','))
    const includeBytes = request.includeThumbnailBytes !== false
    const page = await this.call<RemotePage<RemoteSummary | RemoteThumbnail>>(
      `/v1/${includeBytes ? 'thumbnails' : 'summaries'}?${params}`
    )
    return {
      items: page.items.map((item) => mapThumbnail(item, includeBytes)),
      limit: request.limit,
      offset: request.offset ?? 0,
      total: page.total,
      nextOffset: page.next_offset ?? undefined
    }
  }

  private async loadFilteredThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    if (canFilterOnServer(request.filters ?? {})) {
      return this.loadServerFilteredThumbnailPage(request)
    }
    const summaries = await this.loadAllSummaries(request.categoryId)
    const filtered: ThumbnailPage['items'] = []
    for (const summary of summaries) {
      const item = mapThumbnail(summary, false)
      if (thumbnailMatchesFilters(item, request.filters ?? {})) filtered.push(item)
    }
    filtered.sort((left, right) =>
      compareThumbnails(left, right, request.filters?.sort ?? 'newest')
    )
    const offset = request.offset ?? 0
    const selected = filtered.slice(offset, offset + request.limit)
    const includeBytes = request.includeThumbnailBytes !== false
    const items = await this.hydrateSummaries(selected, includeBytes)
    const nextOffset = offset + items.length
    return {
      items,
      limit: request.limit,
      offset,
      total: filtered.length,
      nextOffset: nextOffset < filtered.length ? nextOffset : undefined
    }
  }

  private async loadServerFilteredThumbnailPage(
    request: ThumbnailPageRequest
  ): Promise<ThumbnailPage> {
    const filters = request.filters ?? {}
    const offset = request.offset ?? 0
    const params = new URLSearchParams({
      limit: String(request.limit),
      offset: String(offset),
      sort: filters.sort ?? 'newest',
      categoryMode: filters.categoryMode ?? 'any'
    })
    if (request.categoryId) params.set('categoryId', request.categoryId)
    if (filters.categoryIds?.length) params.set('categoryIds', filters.categoryIds.join(','))
    const cutoff = createdWithinCutoff(filters.createdWithin)
    if (cutoff) params.set('minCreatedAt', String(Math.ceil(cutoff / 1000)))
    const captionType = filters.captionType?.trim()
    const captionText = filters.captionText?.trim()
    if (captionType && captionText) {
      params.set('captionType', captionType)
      params.set('captionText', captionText)
    }
    const page = await this.call<RemotePage<RemoteSummary>>(`/v1/filtered-summaries?${params}`)
    const selected = page.items.map((item) => mapThumbnail(item, false))
    const items = await this.hydrateSummaries(selected, request.includeThumbnailBytes !== false)
    return {
      items,
      limit: request.limit,
      offset,
      total: page.total,
      nextOffset: page.next_offset ?? undefined
    }
  }

  private async hydrateSummaries(
    selected: ThumbnailPage['items'],
    includeBytes: boolean
  ): Promise<ThumbnailPage['items']> {
    if (!includeBytes || selected.length === 0) return selected
    const params = new URLSearchParams({
      limit: String(selected.length),
      ids: selected.map((item) => item.imageId).join(',')
    })
    const page = await this.call<RemotePage<RemoteThumbnail>>(`/v1/thumbnails?${params}`)
    const byId = new Map(page.items.map((item) => [item.id, mapThumbnail(item, true)]))
    return selected.map((item) => byId.get(item.imageId) ?? item)
  }

  private async loadAllSummaries(categoryId?: string): Promise<RemoteSummary[]> {
    const items: RemoteSummary[] = []
    let offset = 0
    for (;;) {
      const params = new URLSearchParams({ limit: '1000', offset: String(offset) })
      if (categoryId) params.set('categoryId', categoryId)
      const page = await this.call<RemotePage<RemoteSummary>>(`/v1/summaries?${params}`)
      items.push(...page.items)
      if (page.next_offset == null) return items
      offset = page.next_offset
    }
  }

  async loadCaptions(): Promise<Caption[]> {
    return (await this.call<RemoteCaption[]>('/v1/captions')).map((caption) => mapCaption(caption))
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
    const generation = this.connectionGeneration
    let lastRejection: Error | undefined

    for (let attempt = 1; attempt <= attempts; attempt += 1) {
      if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
      let response: RemoteResponse
      try {
        response = await this.fetchWithTimeout(url, { ...init, headers }, timeoutMs)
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

function mapCaption(row: RemoteCaption, imageId = row.image_id): Caption {
  return {
    id: row.id,
    imageId,
    text: row.text,
    normalizedText: row.text.trim().toLowerCase(),
    type: row.caption_type
  }
}

function mapThumbnail(
  row: RemoteSummary | RemoteThumbnail,
  includeBytes: boolean
): ThumbnailPage['items'][number] {
  const thumbnail = 'thumbnail' in row ? new Uint8Array(row.thumbnail) : new Uint8Array()
  const captions =
    'captions' in row ? row.captions.map((caption) => mapCaption(caption, row.id)) : []
  return {
    id: row.id,
    imageId: row.id,
    mimeType: 'image/png',
    width: 0,
    height: 0,
    thumbnail: includeBytes ? thumbnail : new Uint8Array(),
    createdAt: new Date(row.created_at * 1000).toISOString(),
    primaryCaption: row.primary_caption,
    searchText: row.search_text,
    captions,
    categories: row.categories.map(mapCategory)
  }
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

/**
 * The server pages date sorts and exact caption matches itself; free-text
 * search, caption sorts and a caption type or text on its own stay client-side.
 */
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
