import { randomUUID } from 'node:crypto'
import { decode } from 'cbor-x'
import { createNaiVaultError } from '../../../shared/errors'
import { attachNovelAiMetadataToPng, parseNovelAiMetadata, type JsonValue } from '../import-support'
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
  VaultSession
} from '../../../shared/types'
import type { VaultBackend } from './types'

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
  thumbnail: Uint8Array | number[]
  captions: RemoteCaption[]
}

interface RemotePage<T> {
  items: T[]
  total: number
  next_offset?: number
}

/** Body sent to `POST /v1/images`. */
interface RemoteInsertImagePayload {
  imageId?: string
  metadataCommentJson: string
  imageType: string
  imageBase64: string
  thumbnailBase64: string
  createdAt?: number
}

/** Body sent to `POST /v1/categories`. */
interface RemoteAddCategoryPayload {
  title: string
}

export class RemoteVaultBackend implements VaultBackend {
  private token: string | null = null
  private session: VaultSession | null = null

  constructor(private readonly endpoint: string) {}

  async connect(password?: string): Promise<VaultSession> {
    const info = await this.requestJson<{
      protocolVersion: number
      authRequired: boolean
      mode?: string
    }>('/v1/info', false)
    if (info.protocolVersion !== 1) throw createNaiVaultError('invalid_vault', 'Protocol mismatch')
    const authBody = JSON.stringify({ password })
    const auth = await this.requestJson<{ token: string }>('/v1/auth', false, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        // The compact Rust HTTP reader deliberately accepts fixed-length
        // requests only; explicit length also avoids fetch choosing chunked.
        'content-length': String(Buffer.byteLength(authBody))
      },
      body: authBody
    })
    this.token = auth.token
    this.session = {
      id: randomUUID(),
      vaultPath: this.endpoint,
      lockMode: info.authRequired ? 'password' : 'open',
      openedAt: new Date().toISOString(),
      source: 'remote',
      remoteHost: this.endpoint,
      remoteAccess: info.mode === 'write' ? 'write' : 'read'
    }
    return this.session
  }

  async createVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async openVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async closeVault(): Promise<void> {
    this.token = null
    this.session = null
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
    const page = await this.requestCbor<RemotePage<RemoteSummary | RemoteThumbnail>>(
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
    let items = selected
    if (includeBytes && selected.length > 0) {
      const params = new URLSearchParams({
        limit: String(selected.length),
        ids: selected.map((item) => item.imageId).join(',')
      })
      const page = await this.requestCbor<RemotePage<RemoteThumbnail>>(`/v1/thumbnails?${params}`)
      const byId = new Map(page.items.map((item) => [item.id, mapThumbnail(item, true)]))
      items = selected.map((item) => byId.get(item.imageId) ?? item)
    }
    const nextOffset = offset + items.length
    return {
      items,
      limit: request.limit,
      offset,
      total: filtered.length,
      nextOffset: nextOffset < filtered.length ? nextOffset : undefined
    }
  }

  private async loadAllSummaries(categoryId?: string): Promise<RemoteSummary[]> {
    const items: RemoteSummary[] = []
    let offset = 0
    for (;;) {
      const params = new URLSearchParams({ limit: '1000', offset: String(offset) })
      if (categoryId) params.set('categoryId', categoryId)
      const page = await this.requestCbor<RemotePage<RemoteSummary>>(`/v1/summaries?${params}`)
      items.push(...page.items)
      if (page.next_offset == null) return items
      offset = page.next_offset
    }
  }

  async loadCaptions(): Promise<Caption[]> {
    return (await this.requestJson<RemoteCaption[]>('/v1/captions')).map((caption) =>
      mapCaption(caption)
    )
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    const rows =
      await this.requestJson<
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
    return (await this.requestJson<RemoteCategory[]>('/v1/categories')).map(mapCategory)
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    const response = await this.request(`/v1/images/${encodeURIComponent(request.imageId)}/full`)
    const mimeType = response.headers.get('content-type') ?? 'application/octet-stream'
    const data = new Uint8Array(await response.arrayBuffer())
    if (!request.includeMetadata || mimeType !== 'image/png') {
      return { imageId: request.imageId, mimeType, data }
    }
    const metadata = await this.requestJson<Record<string, JsonValue> | null>(
      `/v1/images/${encodeURIComponent(request.imageId)}/metadata`
    )
    return {
      imageId: request.imageId,
      mimeType,
      data: metadata ? attachNovelAiMetadataToPng(data, JSON.stringify(metadata)) : data
    }
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    const metadata = await this.requestJson<Record<string, JsonValue> | null>(
      `/v1/images/${encodeURIComponent(request.imageId)}/metadata`
    )
    return metadata ? parseNovelAiMetadata(JSON.stringify(metadata)) : null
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
  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    return this.writeJson('/v1/images', {
      imageId: request.imageId,
      metadataCommentJson: request.metadataCommentJson,
      imageType: request.imageType,
      imageBase64: Buffer.from(request.image).toString('base64'),
      thumbnailBase64: Buffer.from(request.thumbnail).toString('base64'),
      createdAt: request.createdAt
    })
  }
  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    return this.requestJson(`/v1/images/${encodeURIComponent(request.imageId)}`, true, {
      method: 'DELETE'
    })
  }
  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    return this.writeJson('/v1/categories', { title: request.title })
  }
  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    return this.requestJson(`/v1/categories/${encodeURIComponent(request.categoryId)}`, true, {
      method: 'DELETE'
    })
  }
  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    return this.requestJson(`/v1/images/${encodeURIComponent(request.imageId)}/categories/`, true, {
      method: 'POST',
      body: request.categoryId,
      headers: { 'content-length': String(Buffer.byteLength(request.categoryId)) }
    })
  }
  async previewImport(): Promise<ImportPreview> {
    throw createNaiVaultError('not_implemented')
  }

  private async requestJson<T>(path: string, authenticated = true, init?: RequestInit): Promise<T> {
    const response = await this.request(path, authenticated, init)
    // SAFETY: callers pass the documented response contract for each endpoint
    // (RemotePage, RemoteCaption, Record<string, JsonValue>, ...); the server
    // replies with JSON bodies by protocol.
    return (await response.json()) as T
  }

  private async writeJson<T>(
    path: string,
    payload: RemoteInsertImagePayload | RemoteAddCategoryPayload
  ): Promise<T> {
    const body = JSON.stringify(payload)
    return this.requestJson(path, true, {
      method: 'POST',
      headers: {
        'content-type': 'application/json',
        'content-length': String(Buffer.byteLength(body))
      },
      body
    })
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
    return this.requestJson(`/v1/changes?${params}`, true)
  }

  private async requestCbor<T>(path: string): Promise<T> {
    const response = await this.request(path)
    // SAFETY: callers pass the documented CBOR contract for each endpoint;
    // cbor-x decode yields the plain data model those contracts describe.
    return decode(new Uint8Array(await response.arrayBuffer())) as T
  }

  private async request(
    path: string,
    authenticated = true,
    init: RequestInit = {}
  ): Promise<Response> {
    const headers = new Headers(init.headers)
    if (authenticated) {
      if (!this.token) throw createNaiVaultError('closed_session')
      headers.set('authorization', `Bearer ${this.token}`)
    }
    let response: Response
    try {
      response = await fetch(new URL(path, `${this.endpoint}/`), { ...init, headers })
    } catch (error) {
      // A rejected fetch means the address never answered at all (refused,
      // unreachable, timeout) — a different problem from the server saying
      // no, so it gets its own code with instructions instead of the generic
      // engine-failure message. The errno lands in `cause` for diagnostics.
      // SAFETY: fetch always rejects with an Error instance (WHATWG fetch);
      // anything else is stringified so diagnostics stay lossless.
      const rejection = error instanceof Error ? error : new Error(String(error))
      throw createNaiVaultError('unreachable_host', unreachableCause(this.endpoint, rejection))
    }
    if (response.ok) return response
    if (response.status === 401) throw createNaiVaultError('wrong_password')
    if (response.status === 403) {
      // The host's access policy rejects this action; the message tells the
      // user exactly which switch to change on the host machine.
      throw createNaiVaultError('access_denied')
    }
    if (response.status === 404) throw createNaiVaultError('invalid_vault')
    throw createNaiVaultError('native_failure', `Remote server returned ${response.status}`)
  }
}

export function normalizeRemoteEndpoint(host: string): string {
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
  return [endpoint, errno].filter(Boolean).join(': ')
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
