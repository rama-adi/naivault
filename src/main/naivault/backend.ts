import { createRequire } from 'node:module'
import { existsSync } from 'node:fs'
import { join } from 'node:path'
import { randomUUID } from 'node:crypto'
import { createNaiVaultError, type NaiVaultErrorCode } from '../../shared/errors'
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
  NovelAIMetadata,
  OpenVaultRequest,
  ThumbnailPage,
  ThumbnailPageRequest,
  VaultSession
} from '../../shared/types'

export interface VaultBackend {
  createVault(request: CreateVaultRequest): Promise<VaultSession>
  openVault(request: OpenVaultRequest): Promise<VaultSession>
  closeVault(session: VaultSession): Promise<void>
  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage>
  loadCaptions(sessionId: string): Promise<Caption[]>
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

  async loadThumbnailPage(): Promise<ThumbnailPage> {
    throw createNaiVaultError('not_implemented')
  }

  async loadCaptions(): Promise<Caption[]> {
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
  loadThumbnailPage(limit: number, offset: number, categoryId?: string): NativeThumbnailPage
  loadCaptions(): NativeCaption[]
  loadCategories(): NativeCategory[]
  loadFullImage(imageId: string): NativeFullImage
  insertImage(
    imageId: string | undefined,
    metadataCommentJson: string,
    imageType: string,
    image: Uint8Array,
    thumbnail: Uint8Array,
    createdAt?: number
  ): string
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
  text: string
  captionType: string
}

interface NativeCategory {
  id: string
  title: string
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

interface NativeFullImage {
  imageId: string
  mimeType: string
  data: Uint8Array
  createdAt: number
}

const BACKEND_FULL_IMAGE_CACHE_LIMIT = 12
const BACKEND_FULL_IMAGE_CACHE_BYTES = 768 * 1024 * 1024

const requireNative = createRequire(import.meta.url)

export function loadNativeModule(): NativeModule {
  const configuredPath = process.env['NAIVAULT_NATIVE_MODULE']
  const candidates = configuredPath
    ? [configuredPath]
    : [
        join(process.cwd(), 'native/naivault-node'),
        ...packagedNativeModuleCandidates(process.resourcesPath)
      ]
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

export class NativeVaultBackend implements VaultBackend {
  private native: NativeVaultStore | null = null
  private readonly fullImageCache = new BackendFullImageCache(
    BACKEND_FULL_IMAGE_CACHE_LIMIT,
    BACKEND_FULL_IMAGE_CACHE_BYTES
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
      return createSession(request.vaultPath, request.lockMode)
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
      return createSession(request.vaultPath, request.password ? 'password' : 'open')
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async closeVault(): Promise<void> {
    this.closeCurrent()
  }

  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    try {
      const native = this.requireNative()
      const offset = request.offset ?? 0
      if (request.filters) {
        const items = loadAllNativeThumbnails(native, request.categoryId)
          .map(mapThumbnail)
          .filter((item) => thumbnailMatchesFilters(item, request.filters ?? {}))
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
      const page = native.loadThumbnailPage(request.limit, offset, request.categoryId)
      return {
        items: page.items.map(mapThumbnail),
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

  async loadCategories(): Promise<Category[]> {
    try {
      return this.requireNative().loadCategories().map(mapCategory)
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    try {
      const cached = this.fullImageCache.get(request.imageId)
      if (cached) return cached
      const full = this.requireNative().loadFullImage(request.imageId)
      const image = {
        imageId: full.imageId,
        mimeType: full.mimeType,
        data: toUint8Array(full.data)
      }
      this.fullImageCache.set(request.imageId, image)
      return image
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async loadImageMetadata(): Promise<NovelAIMetadata | null> {
    return null
  }

  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    try {
      const imageId = this.requireNative().insertImage(
        request.imageId,
        request.metadataCommentJson,
        request.imageType,
        request.image,
        request.thumbnail,
        request.createdAt
      )
      this.fullImageCache.delete(imageId)
      return { imageId }
    } catch (error) {
      throw mapNativeError(error)
    }
  }

  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    try {
      const deleted = this.requireNative().deleteImage(request.imageId)
      if (deleted) this.fullImageCache.delete(request.imageId)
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
    this.fullImageCache.clear()
    if (!this.native) return
    this.native.close()
    this.native = null
  }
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

function createSession(vaultPath: string, lockMode: VaultSession['lockMode']): VaultSession {
  return {
    id: randomUUID(),
    vaultPath,
    lockMode,
    openedAt: new Date().toISOString()
  }
}

function mapCaption(caption: NativeCaption, imageId = ''): Caption {
  return {
    id: caption.id,
    imageId,
    type: caption.captionType,
    text: caption.text,
    normalizedText: caption.text.trim().toLowerCase()
  }
}

function mapCategory(category: NativeCategory): Category {
  return {
    id: category.id,
    title: category.title
  }
}

function mapThumbnail(item: NativeThumbnail): ThumbnailPage['items'][number] {
  return {
    id: item.id,
    imageId: item.id,
    mimeType: 'image/png',
    width: 0,
    height: 0,
    thumbnail: toUint8Array(item.thumbnail),
    createdAt: unixSecondsToIso(item.createdAt),
    captions: item.captions.map((caption) => mapCaption(caption, item.id)),
    categories: item.categories.map(mapCategory)
  }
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

function thumbnailMatchesFilters(
  item: ThumbnailPage['items'][number],
  filters: Partial<GalleryFilters>
): boolean {
  const search = filters.search?.trim().toLowerCase()
  if (search && !thumbnailMatchesSearch(item, search)) return false
  if (filters.captionText) {
    const captionText = filters.captionText.trim().toLowerCase()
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
  return item.captions.at(0)?.text ?? null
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

function isNativeCode(error: unknown, code: NaiVaultErrorCode): boolean {
  return error instanceof Error && error.message.startsWith(`${code}:`)
}

function toUint8Array(value: Uint8Array): Uint8Array {
  return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
}

function unixSecondsToIso(value: number): string {
  return new Date(value * 1000).toISOString()
}
