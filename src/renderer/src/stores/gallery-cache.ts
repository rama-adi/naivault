import { create } from 'zustand'
import type {
  Category,
  GalleryFilters,
  Thumbnail,
  ThumbnailPage,
  ThumbnailPageRequest
} from '../../../shared'
import { invalidateTagsCache } from './tags-cache'

const HYDRATE_PAGE_SIZE = 1000

export const GALLERY_CONFIG = {
  PREFETCH_WINDOW: 0
}

export const defaultGalleryFilters: GalleryFilters = {
  sort: 'newest',
  createdWithin: 'any',
  categoryMode: 'any',
  categoryIds: []
}

export interface GalleryCacheSnapshot {
  items: Thumbnail[]
  total: number | null
  complete: boolean
  loading: boolean
  error: string | null
  generation: number
  nextOffset: number | null
}

interface GalleryRouteFilter {
  categoryId?: string
  tagFilter?: { type: string; text: string }
  imageIds?: string[]
}

interface HydrationControl {
  requestId: number
  promise: Promise<void> | null
  hydrationPauseCount: number
  hydrationResumeListeners: Set<() => void>
}

interface GalleryStoreState {
  sessionId: string | null
  routeKey: string
  items: Thumbnail[]
  byId: Map<string, Thumbnail>
  visibleImageIds: string[]
  filters: GalleryFilters
  search: string
  routeFilter: GalleryRouteFilter
  total: number | null
  nextOffset: number | null
  complete: boolean
  loading: boolean
  error: string | null
  generation: number
  control: HydrationControl
  request: Omit<ThumbnailPageRequest, 'sessionId' | 'offset'> | null
  snapshot: GalleryCacheSnapshot
}

const emptySnapshot: GalleryCacheSnapshot = {
  items: [],
  total: null,
  complete: false,
  loading: false,
  error: null,
  generation: 0,
  nextOffset: null
}

const initialControl = (): HydrationControl => ({
  requestId: 0,
  promise: null,
  hydrationPauseCount: 0,
  hydrationResumeListeners: new Set()
})

const initialState = (): GalleryStoreState => ({
  sessionId: null,
  routeKey: '',
  items: [],
  byId: new Map(),
  visibleImageIds: [],
  filters: defaultGalleryFilters,
  search: '',
  routeFilter: {},
  total: null,
  nextOffset: null,
  complete: false,
  loading: false,
  error: null,
  generation: 0,
  control: initialControl(),
  request: null,
  snapshot: emptySnapshot
})

const useGalleryStore = create<GalleryStoreState>(() => initialState())

export function useGalleryCache(sessionId: string): GalleryCacheSnapshot {
  return useGalleryStore((state) =>
    state.sessionId === sessionId ? state.snapshot : emptySnapshot
  )
}

export function useGalleryFilters(): GalleryFilters {
  return useGalleryStore((state) => state.filters)
}

export function useGallerySearch(): string {
  return useGalleryStore((state) => state.search)
}

export function useVisibleGalleryImageIds(): string[] {
  return useGalleryStore((state) => state.visibleImageIds)
}

export function useGalleryThumbnailById(): Map<string, Thumbnail> {
  return useGalleryStore((state) => state.byId)
}

export function configureGallerySession(
  sessionId: string,
  options: GalleryRouteFilter & { initialFilters?: Partial<GalleryFilters> } = {}
): void {
  const routeKey = galleryRouteKey(sessionId, options)
  const state = useGalleryStore.getState()
  if (state.sessionId === sessionId && state.routeKey === routeKey) return

  const nextFilters = {
    ...defaultGalleryFilters,
    ...options.initialFilters
  }
  const nextRouteFilter = normalizeRouteFilter(options)

  if (state.sessionId !== sessionId) {
    resumeHydrationWaiters(state.control)
    const nextState: GalleryStoreState = {
      ...initialState(),
      sessionId,
      routeKey,
      filters: nextFilters,
      routeFilter: nextRouteFilter
    }
    nextState.visibleImageIds = filterThumbnails(
      nextState.items,
      nextState.filters,
      '',
      nextState.routeFilter
    )
    nextState.snapshot = buildSnapshot(nextState)
    useGalleryStore.setState(nextState, true)
    return
  }

  useGalleryStore.setState((current) =>
    publish({
      ...current,
      routeKey,
      filters: nextFilters,
      search: '',
      routeFilter: nextRouteFilter,
      visibleImageIds: filterThumbnails(current.items, nextFilters, '', nextRouteFilter)
    })
  )
}

export function setGallerySearch(search: string): void {
  useGalleryStore.setState((state) =>
    publish({
      ...state,
      search,
      visibleImageIds: filterThumbnails(state.items, state.filters, search, state.routeFilter)
    })
  )
}

export function setGalleryFilters(filters: GalleryFilters): void {
  useGalleryStore.setState((state) =>
    publish({
      ...state,
      filters,
      visibleImageIds: filterThumbnails(state.items, filters, state.search, state.routeFilter)
    })
  )
}

export function patchGalleryFilters(patch: Partial<GalleryFilters>): void {
  const filters = useGalleryStore.getState().filters
  setGalleryFilters({ ...filters, ...patch })
}

export function getGalleryCacheSnapshot(sessionId: string): GalleryCacheSnapshot {
  const state = useGalleryStore.getState()
  return state.sessionId === sessionId ? state.snapshot : emptySnapshot
}

export function ensureGalleryCache(
  sessionId: string,
  options: { force?: boolean; request?: ThumbnailPageRequest } = {}
): Promise<void> {
  if (useGalleryStore.getState().sessionId !== sessionId) configureGallerySession(sessionId)
  const state = useGalleryStore.getState()
  const control = state.control
  if (control.promise && !options.force) return control.promise
  if (state.complete && !options.force) return Promise.resolve()

  const requestId = control.requestId + 1
  control.requestId = requestId

  const request = options.request
    ? {
        limit: options.request.limit ?? HYDRATE_PAGE_SIZE,
        includeThumbnailBytes: options.request.includeThumbnailBytes ?? false,
        categoryId: options.request.categoryId,
        imageIds: options.request.imageIds,
        filters: options.request.filters
      }
    : (state.request ?? {
        limit: HYDRATE_PAGE_SIZE,
        includeThumbnailBytes: false
      })

  useGalleryStore.setState((current) => {
    const next = options.force
      ? {
          ...current,
          items: [],
          byId: new Map(),
          visibleImageIds: [],
          total: null,
          nextOffset: null,
          complete: false
        }
      : current
    return publish({
      ...next,
      request,
      loading: true,
      error: null
    })
  })

  const replace = Boolean(options.force)
  const offset = replace ? 0 : (state.nextOffset ?? state.items.length)
  const promise = hydrateThumbnailCache(requestId, { sessionId, ...request, offset }, replace)
  control.promise = promise
  return promise
}

/**
 * Re-fetches the currently active gallery route after a vault mutation.
 * Incrementing the request id through `ensureGalleryCache(..., { force: true })`
 * makes any in-flight page from before the mutation unable to publish stale data.
 */
export function refreshGalleryCache(sessionId: string): Promise<void> {
  const state = useGalleryStore.getState()
  if (state.sessionId !== sessionId) return Promise.resolve()
  return ensureGalleryCache(sessionId, { force: true })
}

export function loadNextGalleryCachePage(
  sessionId: string,
  request: ThumbnailPageRequest
): Promise<void> {
  return ensureGalleryCache(sessionId, { request })
}

export function clearGalleryCache(sessionId?: string): void {
  const state = useGalleryStore.getState()
  if (sessionId && state.sessionId !== sessionId) return

  state.control.requestId += 1
  resumeHydrationWaiters(state.control)
  useGalleryStore.setState(initialState(), true)
}

export function pauseGalleryCacheHydration(sessionId: string): () => void {
  if (useGalleryStore.getState().sessionId !== sessionId) configureGallerySession(sessionId)
  const state = useGalleryStore.getState()
  const control = state.control
  control.hydrationPauseCount += 1
  control.requestId += 1
  control.promise = null
  resumeHydrationWaiters(control)
  useGalleryStore.setState((current) =>
    current.sessionId === sessionId
      ? publish({
          ...current,
          loading: false,
          error: null
        })
      : current
  )

  let released = false
  return () => {
    if (released) return
    released = true
    control.hydrationPauseCount = Math.max(0, control.hydrationPauseCount - 1)
    if (control.hydrationPauseCount === 0) {
      resumeHydrationWaiters(control)
    }
  }
}

export function removeCachedThumbnails(sessionId: string, imageIds: string[]): void {
  if (imageIds.length === 0) return
  const state = useGalleryStore.getState()
  if (state.sessionId !== sessionId) return

  const removedIds = new Set(imageIds)
  const nextItems = state.items.filter((item) => !removedIds.has(item.imageId))
  if (nextItems.length === state.items.length) return

  const nextById = new Map(state.byId)
  for (const imageId of removedIds) nextById.delete(imageId)

  useGalleryStore.setState((current) =>
    publish({
      ...current,
      items: nextItems,
      byId: nextById,
      visibleImageIds: filterThumbnails(
        nextItems,
        current.filters,
        current.search,
        current.routeFilter
      ),
      total: current.total === null ? null : Math.max(0, current.total - removedIds.size)
    })
  )
  invalidateTagsCache()
}

export function assignCachedCategory(
  sessionId: string,
  imageIds: string[],
  category: Category
): void {
  if (imageIds.length === 0) return
  const state = useGalleryStore.getState()
  if (state.sessionId !== sessionId) return

  const targetIds = new Set(imageIds)
  let changed = false
  const nextById = new Map(state.byId)
  const nextItems = state.items.map((item) => {
    if (!targetIds.has(item.imageId)) return item
    if (item.categories.some((candidate) => candidate.id === category.id)) return item
    changed = true
    const next = { ...item, categories: [...item.categories, category] }
    nextById.set(item.imageId, next)
    return next
  })

  if (!changed) return
  useGalleryStore.setState((current) =>
    publish({
      ...current,
      items: nextItems,
      byId: nextById,
      visibleImageIds: filterThumbnails(
        nextItems,
        current.filters,
        current.search,
        current.routeFilter
      )
    })
  )
}

async function hydrateThumbnailCache(
  requestId: number,
  request: ThumbnailPageRequest,
  replace: boolean
): Promise<void> {
  try {
    let offset = request.offset ?? 0
    let replaceNextPage = replace

    while (useGalleryStore.getState().control.requestId === requestId) {
      await waitForHydrationResume(requestId)
      if (useGalleryStore.getState().control.requestId !== requestId) return

      const page = await window.naivault.loadThumbnailPage({
        sessionId: request.sessionId,
        limit: request.limit || HYDRATE_PAGE_SIZE,
        offset,
        includeThumbnailBytes: request.includeThumbnailBytes,
        categoryId: request.categoryId,
        imageIds: request.imageIds,
        filters: request.filters
      })
      if (useGalleryStore.getState().control.requestId !== requestId) return

      useGalleryStore.setState((current) => {
        const merged = mergeItems(
          replaceNextPage ? [] : current.items,
          replaceNextPage ? new Map() : current.byId,
          page
        )
        const nextOffset = resolveNextOffset(page)
        const complete = nextOffset === null
        const newItems = merged.items.slice(replaceNextPage ? 0 : current.items.length)
        const baseVisible = replaceNextPage ? [] : current.visibleImageIds
        const incrementalVisible = appendMatchingIds(
          baseVisible,
          newItems,
          current.filters,
          current.search,
          current.routeFilter
        )
        const visibleImageIds =
          complete && current.filters.sort !== 'newest'
            ? filterThumbnails(merged.items, current.filters, current.search, current.routeFilter)
            : incrementalVisible
        return publish({
          ...current,
          items: merged.items,
          byId: merged.byId,
          visibleImageIds,
          total: page.total ?? current.total,
          nextOffset,
          complete,
          loading: !complete,
          error: null
        })
      })

      const current = useGalleryStore.getState()
      if (current.complete) break
      offset = current.nextOffset ?? current.items.length
      replaceNextPage = false
    }

    if (useGalleryStore.getState().control.requestId !== requestId) return
    useGalleryStore.setState((current) => {
      current.control.promise = null
      return publish({
        ...current,
        loading: false
      })
    })
  } catch (error) {
    if (useGalleryStore.getState().control.requestId !== requestId) return
    useGalleryStore.setState((current) => {
      current.control.promise = null
      return publish({
        ...current,
        loading: false,
        error: error instanceof Error ? error.message : String(error)
      })
    })
  }
}

interface MergedGalleryItems {
  items: Thumbnail[]
  byId: Map<string, Thumbnail>
}

function mergeItems(
  current: Thumbnail[],
  byId: Map<string, Thumbnail>,
  page: ThumbnailPage
): MergedGalleryItems {
  if (page.offset === 0 && current.length === 0) {
    const nextById = new Map<string, Thumbnail>()
    for (const item of page.items) nextById.set(item.imageId, item)
    return { items: page.items, byId: nextById }
  }

  const next = page.offset === 0 ? [] : [...current]
  const nextById = page.offset === 0 ? new Map<string, Thumbnail>() : new Map(byId)
  const indexById = new Map<string, number>()
  for (let index = 0; index < next.length; index += 1) {
    indexById.set(next[index].imageId, index)
  }

  for (const item of page.items) {
    const index = indexById.get(item.imageId)
    nextById.set(item.imageId, item)
    if (index === undefined) {
      indexById.set(item.imageId, next.length)
      next.push(item)
      continue
    }
    next[index] = item
  }

  return { items: next, byId: nextById }
}

function publish(state: GalleryStoreState): GalleryStoreState {
  const generation = state.generation + 1
  return {
    ...state,
    generation,
    snapshot: buildSnapshot({ ...state, generation })
  }
}

function buildSnapshot(state: GalleryStoreState): GalleryCacheSnapshot {
  return {
    items: state.items,
    total: state.total,
    complete: state.complete,
    loading: state.loading,
    error: state.error,
    generation: state.generation,
    nextOffset: state.nextOffset
  }
}

async function waitForHydrationResume(requestId: number): Promise<void> {
  while (true) {
    const control = useGalleryStore.getState().control
    if (control.hydrationPauseCount === 0 || control.requestId !== requestId) return
    await new Promise<void>((resolve) => {
      control.hydrationResumeListeners.add(resolve)
    })
  }
}

function resumeHydrationWaiters(control: HydrationControl): void {
  const listeners = [...control.hydrationResumeListeners]
  control.hydrationResumeListeners.clear()
  for (const listener of listeners) listener()
}

function resolveNextOffset(page: ThumbnailPage): number | null {
  if (page.nextOffset !== undefined) return page.nextOffset
  const nextOffset = page.offset + page.items.length
  if (page.items.length < page.limit) return null
  if (page.total !== undefined && nextOffset >= page.total) return null
  return nextOffset
}

function normalizeRouteFilter(options: GalleryRouteFilter): GalleryRouteFilter {
  return {
    categoryId: options.categoryId,
    tagFilter: options.tagFilter
      ? {
          type: options.tagFilter.type,
          text: options.tagFilter.text.trim().toLowerCase()
        }
      : undefined,
    imageIds: options.imageIds
  }
}

function galleryRouteKey(
  sessionId: string,
  options: GalleryRouteFilter & { initialFilters?: Partial<GalleryFilters> }
): string {
  const tag = options.tagFilter
    ? `${options.tagFilter.type}:${options.tagFilter.text.trim().toLowerCase()}`
    : ''
  const initialFilters = options.initialFilters
    ? [
        options.initialFilters.sort ?? '',
        options.initialFilters.createdWithin ?? '',
        options.initialFilters.categoryMode ?? '',
        options.initialFilters.categoryIds?.join('\0') ?? ''
      ].join('\x02')
    : ''
  return [
    sessionId,
    options.categoryId ?? '',
    tag,
    options.imageIds ? options.imageIds.join('\0') : '',
    initialFilters
  ].join('\x01')
}

interface CompiledFilter {
  minimumCreatedAt: number | null
  selectedCategoryIds: Set<string>
  selectedImageIds: Set<string> | null
  query: string
  tagType: string | null
  tagText: string | null
  routeCategoryId: string | null
  categoryMode: GalleryFilters['categoryMode']
}

function compileFilter(
  filters: GalleryFilters,
  search: string,
  routeFilter: GalleryRouteFilter
): CompiledFilter {
  return {
    minimumCreatedAt: createdWithinCutoff(filters.createdWithin),
    selectedCategoryIds: new Set(filters.categoryIds),
    selectedImageIds: routeFilter.imageIds ? new Set(routeFilter.imageIds) : null,
    query: search.trim().toLowerCase(),
    tagType: routeFilter.tagFilter?.type ?? null,
    tagText: routeFilter.tagFilter?.text ?? null,
    routeCategoryId: routeFilter.categoryId ?? null,
    categoryMode: filters.categoryMode
  }
}

function matchesCompiled(item: Thumbnail, compiled: CompiledFilter): boolean {
  if (compiled.selectedImageIds && !compiled.selectedImageIds.has(item.imageId)) return false
  if (
    compiled.routeCategoryId &&
    !item.categories.some((category) => category.id === compiled.routeCategoryId)
  ) {
    return false
  }
  if (compiled.query && !thumbnailMatchesQuery(item, compiled.query)) return false
  if (compiled.tagType !== null && compiled.tagText !== null) {
    if (compiled.selectedImageIds && item.captions.length === 0) return true
    const tagType = compiled.tagType
    const tagText = compiled.tagText
    if (
      !item.captions.some(
        (caption) =>
          caption.type === tagType &&
          (caption.normalizedText || caption.text.trim().toLowerCase()) === tagText
      )
    ) {
      return false
    }
  }
  if (
    compiled.minimumCreatedAt !== null &&
    new Date(item.createdAt).getTime() < compiled.minimumCreatedAt
  ) {
    return false
  }
  const categoryCount = item.categories.length
  if (compiled.categoryMode === 'categorized' && categoryCount === 0) return false
  if (compiled.categoryMode === 'uncategorized' && categoryCount > 0) return false
  if (compiled.categoryMode === 'selected_any') {
    if (!item.categories.some((category) => compiled.selectedCategoryIds.has(category.id))) {
      return false
    }
  }
  if (compiled.categoryMode === 'selected_all') {
    if (compiled.selectedCategoryIds.size === 0) return false
    for (const categoryId of compiled.selectedCategoryIds) {
      if (!item.categories.some((category) => category.id === categoryId)) return false
    }
  }
  return true
}

function filterThumbnails(
  items: Thumbnail[],
  filters: GalleryFilters,
  search: string,
  routeFilter: GalleryRouteFilter
): string[] {
  const compiled = compileFilter(filters, search, routeFilter)
  const matched: Thumbnail[] = []
  for (const item of items) {
    if (matchesCompiled(item, compiled)) matched.push(item)
  }
  matched.sort((a, b) => compareThumbnails(a, b, filters.sort))
  return matched.map((item) => item.imageId)
}

function appendMatchingIds(
  current: string[],
  newItems: Thumbnail[],
  filters: GalleryFilters,
  search: string,
  routeFilter: GalleryRouteFilter
): string[] {
  if (newItems.length === 0) return current
  const compiled = compileFilter(filters, search, routeFilter)
  const additions: string[] = []
  for (const item of newItems) {
    if (matchesCompiled(item, compiled)) additions.push(item.imageId)
  }
  if (additions.length === 0) return current
  return current.concat(additions)
}

function thumbnailMatchesQuery(item: Thumbnail, query: string): boolean {
  if (item.searchText?.includes(query)) return true
  if (item.imageId.toLowerCase().includes(query)) return true
  for (const category of item.categories) {
    if (category.title.toLowerCase().includes(query)) return true
  }
  for (const caption of item.captions) {
    const normalized = caption.normalizedText || caption.text.trim().toLowerCase()
    if (normalized.includes(query)) return true
  }
  return false
}

function compareThumbnails(a: Thumbnail, b: Thumbnail, sort: GalleryFilters['sort']): number {
  if (sort === 'oldest') return new Date(a.createdAt).getTime() - new Date(b.createdAt).getTime()
  if (sort === 'caption_asc')
    return (primaryCaption(a) ?? '').localeCompare(primaryCaption(b) ?? '')
  if (sort === 'caption_desc')
    return (primaryCaption(b) ?? '').localeCompare(primaryCaption(a) ?? '')
  return new Date(b.createdAt).getTime() - new Date(a.createdAt).getTime()
}

function createdWithinCutoff(createdWithin: GalleryFilters['createdWithin']): number | null {
  const now = Date.now()
  if (createdWithin === '24h') return now - 24 * 60 * 60 * 1000
  if (createdWithin === '7d') return now - 7 * 24 * 60 * 60 * 1000
  if (createdWithin === '30d') return now - 30 * 24 * 60 * 60 * 1000
  if (createdWithin === '365d') return now - 365 * 24 * 60 * 60 * 1000
  return null
}

function primaryCaption(item: Thumbnail): string | null {
  return item.primaryCaption ?? item.captions[0]?.text ?? null
}

/**
 * Realtime cache invalidation: the main process long-polls the vault's change
 * feed and pushes `vaultChanged` when anything mutates — whether the write
 * came from this app or from a connected client over the network. Refreshes
 * are debounced so a bulk import lands as one refetch, not one per image.
 */
function installVaultChangeListener(): void {
  if (typeof window === 'undefined' || !window.naivault?.onVaultChanged) return
  let pending: ReturnType<typeof setTimeout> | null = null
  window.naivault.onVaultChanged(({ sessionId }) => {
    if (pending) clearTimeout(pending)
    pending = setTimeout(() => {
      pending = null
      invalidateTagsCache()
      void refreshGalleryCache(sessionId)
    }, 250)
  })
}

installVaultChangeListener()
