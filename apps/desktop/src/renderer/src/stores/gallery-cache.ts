import { create } from 'zustand'
import type {
  Category,
  GalleryFilters,
  Thumbnail,
  ThumbnailPage,
  ThumbnailPageRequest
} from '../../../shared'
import { onTabClosed } from './tabs'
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
  /** What the in-flight `promise` is doing; a parked revalidation must rerun on return. */
  mode: HydrationMode | null
  hydrationPauseCount: number
  hydrationResumeListeners: Set<() => void>
}

/**
 * One gallery on screen: its route, the user's filters and search, and the ids they match.
 * Each shell tab has its own view over the vault's shared items, so two tabs can filter the
 * same vault differently.
 */
interface GalleryViewState {
  routeKey: string
  filters: GalleryFilters
  search: string
  routeFilter: GalleryRouteFilter
  visibleImageIds: string[]
}

/** The view galleries use outside the tabbed shell. */
export const DEFAULT_GALLERY_VIEW = 'default'

interface GalleryStoreState {
  sessionId: string | null
  items: Thumbnail[]
  byId: Map<string, Thumbnail>
  views: Record<string, GalleryViewState>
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

/**
 * Hydration request ids come from one counter for the renderer's lifetime. Resetting
 * it with the store let a page still in flight from a locked vault match the next
 * vault's first request id and overwrite its gallery.
 */
let requestSequence = 0
const nextRequestId = (): number => ++requestSequence

const initialControl = (): HydrationControl => ({
  requestId: nextRequestId(),
  promise: null,
  mode: null,
  hydrationPauseCount: 0,
  hydrationResumeListeners: new Set()
})

const initialState = (): GalleryStoreState => ({
  sessionId: null,
  items: [],
  byId: new Map(),
  views: {},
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

/**
 * Galleries of open vaults that are not showing, most recently used last. The store holds
 * one live gallery (the active vault's); switching parks it here whole (items, filters,
 * search, route, paging progress) and restores the incoming vault's, so switching back is
 * instant. A parked gallery never fetches; a vault change marks it stale instead.
 */
interface ParkedGallery {
  state: GalleryStoreState
  stale: boolean
}

const parkedGalleries = new Map<string, ParkedGallery>()
const PARKED_GALLERY_LIMIT = 6

export function useGalleryCache(sessionId: string): GalleryCacheSnapshot {
  return useGalleryStore((state) =>
    state.sessionId === sessionId ? state.snapshot : emptySnapshot
  )
}

const noItems: Thumbnail[] = []

/**
 * Subscribes to the loaded items only. Unlike {@link useGalleryCache} this does not
 * re-render on loading/search/filter publishes, which matters for always-mounted UI
 * such as the sidebar counts.
 */
export function useGalleryItems(sessionId: string): Thumbnail[] {
  return useGalleryStore((state) => (state.sessionId === sessionId ? state.items : noItems))
}

const noIds: string[] = []

export function useGalleryFilters(viewId = DEFAULT_GALLERY_VIEW): GalleryFilters {
  return useGalleryStore((state) => state.views[viewId]?.filters ?? defaultGalleryFilters)
}

export function useGallerySearch(viewId = DEFAULT_GALLERY_VIEW): string {
  return useGalleryStore((state) => state.views[viewId]?.search ?? '')
}

export function useVisibleGalleryImageIds(viewId = DEFAULT_GALLERY_VIEW): string[] {
  return useGalleryStore((state) => state.views[viewId]?.visibleImageIds ?? noIds)
}

export function useGalleryThumbnailById(): Map<string, Thumbnail> {
  return useGalleryStore((state) => state.byId)
}

export function configureGallerySession(
  sessionId: string,
  options: GalleryRouteFilter & { initialFilters?: Partial<GalleryFilters> } = {},
  viewId = DEFAULT_GALLERY_VIEW
): void {
  const routeKey = galleryRouteKey(sessionId, options)
  const state = useGalleryStore.getState()
  if (state.sessionId === sessionId && state.views[viewId]?.routeKey === routeKey) return

  const nextFilters = {
    ...defaultGalleryFilters,
    ...options.initialFilters
  }
  const nextRouteFilter = normalizeRouteFilter(options)

  if (state.sessionId !== sessionId) {
    activateGallerySession(sessionId)
    if (useGalleryStore.getState().views[viewId]?.routeKey === routeKey) return
  }

  useGalleryStore.setState((current) =>
    publish(
      withView(current, viewId, {
        routeKey,
        filters: nextFilters,
        search: '',
        routeFilter: nextRouteFilter,
        visibleImageIds: filterThumbnails(current.items, nextFilters, '', nextRouteFilter)
      })
    )
  )
}

export function setGallerySearch(search: string, viewId = DEFAULT_GALLERY_VIEW): void {
  useGalleryStore.setState((state) => {
    const view = state.views[viewId] ?? emptyView()
    return publish(
      withView(state, viewId, {
        ...view,
        search,
        visibleImageIds: filterThumbnails(state.items, view.filters, search, view.routeFilter)
      })
    )
  })
}

export function setGalleryFilters(filters: GalleryFilters, viewId = DEFAULT_GALLERY_VIEW): void {
  useGalleryStore.setState((state) => {
    const view = state.views[viewId] ?? emptyView()
    return publish(
      withView(state, viewId, {
        ...view,
        filters,
        visibleImageIds: filterThumbnails(state.items, filters, view.search, view.routeFilter)
      })
    )
  })
}

export function patchGalleryFilters(
  patch: Partial<GalleryFilters>,
  viewId = DEFAULT_GALLERY_VIEW
): void {
  const filters = useGalleryStore.getState().views[viewId]?.filters ?? defaultGalleryFilters
  setGalleryFilters({ ...filters, ...patch }, viewId)
}

/** Drops a view whose tab closed, from the live gallery and every parked one. */
export function forgetGalleryView(viewId: string): void {
  for (const parked of parkedGalleries.values()) {
    if (viewId in parked.state.views) parked.state = withoutView(parked.state, viewId)
  }
  const state = useGalleryStore.getState()
  if (viewId in state.views) useGalleryStore.setState(withoutView(state, viewId))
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
  const request = options.request
    ? {
        limit: options.request.limit ?? HYDRATE_PAGE_SIZE,
        categoryId: options.request.categoryId,
        imageIds: options.request.imageIds,
        filters: options.request.filters
      }
    : (state.request ?? { limit: HYDRATE_PAGE_SIZE })
  // A route whose images the cache may not hold (another tag's, or the whole vault after a
  // tag's) loads afresh; any route can filter a cache that holds the whole vault.
  const covered = coversRequest(state.request, request)
  if (control.promise && !options.force && covered) return control.promise
  if (state.complete && !options.force && covered) return Promise.resolve()

  const requestId = nextRequestId()
  control.requestId = requestId

  // A forced reload of a populated cache revalidates in the background: the current
  // items stay on screen (keeping scroll position and selection) and the fresh result
  // replaces them in one publish. Clearing first would unmount the grid on every edit.
  const mode: HydrationMode = !covered
    ? 'replace'
    : !options.force
      ? 'append'
      : state.items.length > 0 && sameRouteRequest(state.request, request)
        ? 'revalidate'
        : 'replace'

  useGalleryStore.setState((current) => {
    const next =
      mode === 'replace'
        ? {
            ...current,
            items: [],
            byId: new Map(),
            views: mapViews(current.views, (view) => ({ ...view, visibleImageIds: [] })),
            total: null,
            nextOffset: null,
            complete: false
          }
        : current
    return publish({
      ...next,
      request,
      // A background revalidation keeps whatever progress indicator was already showing.
      loading: mode === 'revalidate' ? current.loading : true,
      error: null
    })
  })

  const offset = mode === 'append' ? (state.nextOffset ?? state.items.length) : 0
  const promise = hydrateThumbnailCache(requestId, { sessionId, ...request, offset }, mode)
  control.promise = promise
  control.mode = mode
  return promise
}

/**
 * Hydrates every thumbnail in the vault (the All Items request), for UI outside the
 * gallery routes such as image pickers. A cache scoped to a subset (a tag's image ids)
 * is replaced; one that already covers the vault is reused as is.
 */
export function ensureAllGalleryItems(sessionId: string): Promise<void> {
  const state = useGalleryStore.getState()
  const scoped =
    state.sessionId === sessionId &&
    (state.request?.imageIds !== undefined || state.request?.categoryId !== undefined)
  return ensureGalleryCache(sessionId, {
    force: scoped,
    request: { sessionId, limit: HYDRATE_PAGE_SIZE }
  })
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

/**
 * Drops one vault's gallery, live or parked (it closed, or its data was rewritten), or
 * every gallery when no id is given.
 */
export function clearGalleryCache(sessionId?: string): void {
  if (sessionId) parkedGalleries.delete(sessionId)
  else parkedGalleries.clear()
  const state = useGalleryStore.getState()
  if (sessionId && state.sessionId !== sessionId) return

  abandonHydration(state.control)
  useGalleryStore.setState(initialState(), true)
}

/**
 * Makes `sessionId` the live gallery: the outgoing one is parked with its in-flight pages
 * abandoned (their request id no longer matches, so they cannot land in any gallery), and
 * the incoming one is restored as it was left. A parked gallery that went stale revalidates
 * in the background with its items still on screen. `null` parks the live gallery only.
 */
export function activateGallerySession(sessionId: string | null): void {
  const live = useGalleryStore.getState()
  if (live.sessionId === sessionId) return
  if (live.sessionId) parkLiveGallery(live)

  const parked = sessionId ? parkedGalleries.get(sessionId) : undefined
  if (!sessionId) {
    useGalleryStore.setState(initialState(), true)
    return
  }
  if (!parked) {
    const fresh: GalleryStoreState = { ...initialState(), sessionId }
    fresh.snapshot = buildSnapshot(fresh)
    useGalleryStore.setState(fresh, true)
    return
  }

  parkedGalleries.delete(sessionId)
  useGalleryStore.setState(publish({ ...parked.state, control: initialControl() }), true)
  if (parked.stale && (parked.state.items.length > 0 || parked.state.complete)) {
    void ensureGalleryCache(sessionId, { force: true })
  }
}

/** A vault that is not showing changed: refetch when it is shown again, not now. */
export function markGallerySessionStale(sessionId: string): void {
  const parked = parkedGalleries.get(sessionId)
  if (parked) parked.stale = true
}

function parkLiveGallery(live: GalleryStoreState): void {
  if (!live.sessionId) return
  const interruptedRevalidation =
    live.control.promise !== null && live.control.mode === 'revalidate'
  abandonHydration(live.control)
  const previous = parkedGalleries.get(live.sessionId)
  parkedGalleries.delete(live.sessionId)
  parkedGalleries.set(live.sessionId, {
    // An interrupted append resumes from `nextOffset` on return; only the loading flag goes.
    state: { ...live, loading: false },
    stale: interruptedRevalidation || Boolean(previous?.stale)
  })
  while (parkedGalleries.size > PARKED_GALLERY_LIMIT) {
    const oldest = parkedGalleries.keys().next().value
    if (oldest === undefined) break
    parkedGalleries.delete(oldest)
  }
}

function abandonHydration(control: HydrationControl): void {
  control.requestId = nextRequestId()
  control.promise = null
  control.mode = null
  resumeHydrationWaiters(control)
}

export function pauseGalleryCacheHydration(sessionId: string): () => void {
  if (useGalleryStore.getState().sessionId !== sessionId) configureGallerySession(sessionId)
  // Pausing holds the running hydration loop at its next page boundary instead of
  // abandoning it; abandoning left partially loaded caches stuck until a scroll to the end.
  const control = useGalleryStore.getState().control
  control.hydrationPauseCount += 1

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
      views: refilterViews(current.views, nextItems),
      total: current.total === null ? null : Math.max(0, current.total - removedIds.size)
    })
  )
  invalidateTagsCache(sessionId)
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
      views: refilterViews(current.views, nextItems)
    })
  )
}

type HydrationMode = 'append' | 'replace' | 'revalidate'

async function hydrateThumbnailCache(
  requestId: number,
  request: ThumbnailPageRequest,
  mode: HydrationMode
): Promise<void> {
  if (mode === 'revalidate') return revalidateThumbnailCache(requestId, request)
  try {
    let offset = request.offset ?? 0
    let replaceNextPage = mode === 'replace'

    while (useGalleryStore.getState().control.requestId === requestId) {
      await waitForHydrationResume(requestId)
      if (useGalleryStore.getState().control.requestId !== requestId) return

      const page = await window.naivault.loadThumbnailPage({
        sessionId: request.sessionId,
        limit: request.limit || HYDRATE_PAGE_SIZE,
        offset,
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
        const views = mapViews(current.views, (view) => {
          const visibleImageIds =
            complete && view.filters.sort !== 'newest'
              ? filterThumbnails(merged.items, view.filters, view.search, view.routeFilter)
              : appendMatchingIds(
                  replaceNextPage ? [] : view.visibleImageIds,
                  newItems,
                  view.filters,
                  view.search,
                  view.routeFilter
                )
          return { ...view, visibleImageIds }
        })
        return publish({
          ...current,
          items: merged.items,
          byId: merged.byId,
          views,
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

/**
 * Re-reads every page of the active route into a private buffer, then swaps it in
 * with a single publish. Superseded requests (a newer refresh, a route change, a
 * lock) drop their buffer without touching the store.
 */
async function revalidateThumbnailCache(
  requestId: number,
  request: ThumbnailPageRequest
): Promise<void> {
  const isCurrent = (): boolean => useGalleryStore.getState().control.requestId === requestId
  try {
    let items: Thumbnail[] = []
    let byId = new Map<string, Thumbnail>()
    let total: number | null = null
    let offset: number | null = 0

    while (offset !== null) {
      await waitForHydrationResume(requestId)
      if (!isCurrent()) return
      const page = await window.naivault.loadThumbnailPage({
        sessionId: request.sessionId,
        limit: request.limit || HYDRATE_PAGE_SIZE,
        offset,
        categoryId: request.categoryId,
        imageIds: request.imageIds,
        filters: request.filters
      })
      if (!isCurrent()) return
      const merged = mergeItems(items, byId, page)
      items = merged.items
      byId = merged.byId
      total = page.total ?? total
      offset = resolveNextOffset(page)
    }

    useGalleryStore.setState((current) => {
      current.control.promise = null
      return publish({
        ...current,
        items: preserveUnchangedItems(current.byId, items, byId),
        byId,
        views: refilterViews(current.views, items),
        total: total ?? items.length,
        nextOffset: null,
        complete: true,
        loading: false,
        error: null
      })
    })
  } catch (error) {
    if (!isCurrent()) return
    // Keep showing the last good items; the next change or reload retries.
    useGalleryStore.setState((current) => {
      current.control.promise = null
      return publish({ ...current, loading: false })
    })
    console.warn('Gallery refresh failed', error)
  }
}

/**
 * Keeps object identity for items whose content did not change across a refresh so
 * memoized tiles and derived lists do not re-render for untouched images.
 */
function preserveUnchangedItems(
  previousById: Map<string, Thumbnail>,
  items: Thumbnail[],
  byId: Map<string, Thumbnail>
): Thumbnail[] {
  if (previousById.size === 0) return items
  for (let index = 0; index < items.length; index += 1) {
    const item = items[index]
    const previous = previousById.get(item.imageId)
    if (previous && previous !== item && sameThumbnail(previous, item)) {
      items[index] = previous
      byId.set(item.imageId, previous)
    }
  }
  return items
}

function sameThumbnail(a: Thumbnail, b: Thumbnail): boolean {
  if (
    a.imageId !== b.imageId ||
    a.createdAt !== b.createdAt ||
    a.primaryCaption !== b.primaryCaption ||
    a.searchText !== b.searchText ||
    a.categories.length !== b.categories.length
  ) {
    return false
  }
  for (let index = 0; index < a.categories.length; index += 1) {
    if (
      a.categories[index].id !== b.categories[index].id ||
      a.categories[index].title !== b.categories[index].title
    ) {
      return false
    }
  }
  return true
}

/** Whether a cache loaded for `current` holds every image `next` can show. */
function coversRequest(
  current: GalleryStoreState['request'],
  next: NonNullable<GalleryStoreState['request']>
): boolean {
  if (!current) return true
  const wholeVault =
    current.categoryId === undefined &&
    current.imageIds === undefined &&
    current.filters === undefined
  return wholeVault || sameRouteRequest(current, next)
}

function sameRouteRequest(
  current: GalleryStoreState['request'],
  next: NonNullable<GalleryStoreState['request']>
): boolean {
  if (!current) return true
  return current.categoryId === next.categoryId && sameIds(current.imageIds, next.imageIds)
}

/** A tag's ids arrive as a new array on every reload; only a different list is a new route. */
function sameIds(left: string[] | undefined, right: string[] | undefined): boolean {
  if (left === right) return true
  if (!left || !right || left.length !== right.length) return false
  return left.every((id, index) => id === right[index])
}

function emptyView(): GalleryViewState {
  return {
    routeKey: '',
    filters: defaultGalleryFilters,
    search: '',
    routeFilter: {},
    visibleImageIds: []
  }
}

function withView(
  state: GalleryStoreState,
  viewId: string,
  view: GalleryViewState
): GalleryStoreState {
  return { ...state, views: { ...state.views, [viewId]: view } }
}

function withoutView(state: GalleryStoreState, viewId: string): GalleryStoreState {
  const views = { ...state.views }
  delete views[viewId]
  return { ...state, views }
}

function mapViews(
  views: Record<string, GalleryViewState>,
  update: (view: GalleryViewState) => GalleryViewState
): Record<string, GalleryViewState> {
  const next: Record<string, GalleryViewState> = {}
  for (const [viewId, view] of Object.entries(views)) next[viewId] = update(view)
  return next
}

function refilterViews(
  views: Record<string, GalleryViewState>,
  items: Thumbnail[]
): Record<string, GalleryViewState> {
  return mapViews(views, (view) => ({
    ...view,
    visibleImageIds: filterThumbnails(items, view.filters, view.search, view.routeFilter)
  }))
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

  // Pages normally only add new images; index the loaded items only when one repeats.
  if (!page.items.some((item) => nextById.has(item.imageId))) {
    for (const item of page.items) {
      nextById.set(item.imageId, item)
      next.push(item)
    }
    return { items: next, byId: nextById }
  }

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

/** A tag route filters by its `imageIds`; its `tagFilter` only names the route. */
function normalizeRouteFilter(options: GalleryRouteFilter): GalleryRouteFilter {
  return {
    categoryId: options.categoryId,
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
  if (compiled.minimumCreatedAt !== null && createdAtMs(item) < compiled.minimumCreatedAt) {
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
  const compare = (a: Thumbnail, b: Thumbnail): number => compareThumbnails(a, b, filters.sort)
  // The vault returns newest-first, so the default order is usually already sorted.
  if (!isSorted(matched, compare)) matched.sort(compare)
  return matched.map((item) => item.imageId)
}

function isSorted(items: Thumbnail[], compare: (a: Thumbnail, b: Thumbnail) => number): boolean {
  for (let index = 1; index < items.length; index += 1) {
    if (compare(items[index - 1], items[index]) > 0) return false
  }
  return true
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
  if (item.searchText.includes(query)) return true
  if (item.imageId.toLowerCase().includes(query)) return true
  // Categories assigned since the last fetch are not in `searchText` yet.
  return item.categories.some((category) => category.title.toLowerCase().includes(query))
}

const captionCollator = new Intl.Collator()
const createdAtMsCache = new WeakMap<Thumbnail, number>()

function createdAtMs(item: Thumbnail): number {
  let value = createdAtMsCache.get(item)
  if (value === undefined) {
    value = new Date(item.createdAt).getTime()
    createdAtMsCache.set(item, value)
  }
  return value
}

function compareThumbnails(a: Thumbnail, b: Thumbnail, sort: GalleryFilters['sort']): number {
  if (sort === 'oldest') return createdAtMs(a) - createdAtMs(b)
  if (sort === 'caption_asc')
    return captionCollator.compare(a.primaryCaption ?? '', b.primaryCaption ?? '')
  if (sort === 'caption_desc')
    return captionCollator.compare(b.primaryCaption ?? '', a.primaryCaption ?? '')
  return createdAtMs(b) - createdAtMs(a)
}

function createdWithinCutoff(createdWithin: GalleryFilters['createdWithin']): number | null {
  const now = Date.now()
  if (createdWithin === '24h') return now - 24 * 60 * 60 * 1000
  if (createdWithin === '7d') return now - 7 * 24 * 60 * 60 * 1000
  if (createdWithin === '30d') return now - 30 * 24 * 60 * 60 * 1000
  if (createdWithin === '365d') return now - 365 * 24 * 60 * 60 * 1000
  return null
}

/**
 * Realtime cache invalidation: the main process long-polls the vault's change
 * feed and pushes `vaultChanged` when anything mutates — whether the write
 * came from this app or from a connected client over the network. Refreshes
 * are throttled: a change after a quiet spell refreshes at once, and changes
 * inside the following 250 ms coalesce into one trailing refresh, so single
 * edits show up instantly and a bulk import does not refetch once per image.
 */
function installVaultChangeListener(): void {
  if (!globalThis.window?.naivault?.onVaultChanged) return
  // Every open vault reports its own changes; throttle each one separately.
  const throttles = new Map<string, { trailing: boolean }>()
  const refresh = (sessionId: string): void => {
    // Each refresh opens the window later changes coalesce into.
    const throttle = { trailing: false }
    throttles.set(sessionId, throttle)
    setTimeout(() => {
      throttles.delete(sessionId)
      if (throttle.trailing) refresh(sessionId)
    }, 250)
    invalidateTagsCache(sessionId)
    if (useGalleryStore.getState().sessionId === sessionId) void refreshGalleryCache(sessionId)
    else markGallerySessionStale(sessionId)
  }
  window.naivault.onVaultChanged(({ sessionId }) => {
    const throttle = throttles.get(sessionId)
    if (throttle) throttle.trailing = true
    else refresh(sessionId)
  })
}

installVaultChangeListener()
onTabClosed(forgetGalleryView)
