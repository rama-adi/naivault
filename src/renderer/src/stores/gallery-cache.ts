import { useSyncExternalStore } from 'react'
import type {
  Category,
  GalleryFilters,
  Thumbnail,
  ThumbnailPage,
  ThumbnailPageRequest
} from '../../../shared'

const HYDRATE_PAGE_SIZE = 24
const CACHE_KEY_DELIMITER = '\u001f'
const MAX_CACHE_SCOPES = 1
const MAX_CACHE_BYTES = 64 * 1024 * 1024

export interface GalleryCacheSnapshot {
  items: Thumbnail[]
  total: number | null
  complete: boolean
  loading: boolean
  error: string | null
  generation: number
  nextOffset: number | null
}

interface GalleryCacheState {
  items: Thumbnail[]
  byId: Map<string, Thumbnail>
  total: number | null
  nextOffset: number | null
  complete: boolean
  loading: boolean
  error: string | null
  generation: number
  requestId: number
  promise: Promise<void> | null
  snapshot: GalleryCacheSnapshot
  listeners: Set<() => void>
  hydrationPauseCount: number
  hydrationResumeListeners: Set<() => void>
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

const caches = new Map<string, GalleryCacheState>()

export function useGalleryCache(sessionId: string): GalleryCacheSnapshot {
  return useSyncExternalStore(
    (listener) => subscribeGalleryCache(sessionId, listener),
    () => getGalleryCacheSnapshot(sessionId),
    () => emptySnapshot
  )
}

export function getGalleryCacheSnapshot(sessionId: string): GalleryCacheSnapshot {
  return caches.get(sessionId)?.snapshot ?? emptySnapshot
}

export function createGalleryCacheKey(
  sessionId: string,
  scope: {
    categoryId?: string | null
    filters?: Partial<GalleryFilters> | null
    imageIds?: string[] | null
  } = {}
): string {
  return [
    sessionId,
    scope.categoryId ? `category:${scope.categoryId}` : 'all',
    scope.filters ? stableFilterKey(scope.filters) : 'unfiltered',
    scope.imageIds ? `ids:${scope.imageIds.join(',')}` : 'all-ids'
  ].join(CACHE_KEY_DELIMITER)
}

export function ensureGalleryCache(
  cacheKey: string,
  options: { force?: boolean; request?: ThumbnailPageRequest } = {}
): Promise<void> {
  const cache = getOrCreateCache(cacheKey)
  if (cache.promise && !options.force) return cache.promise
  if (cache.complete && !options.force) return Promise.resolve()
  if (cache.items.length > 0 && !options.force) return Promise.resolve()

  const requestId = cache.requestId + 1
  cache.requestId = requestId
  cache.loading = true
  cache.error = null
  if (options.force) {
    cache.complete = false
    cache.items = []
    cache.byId = new Map()
    cache.total = null
    cache.nextOffset = null
  }
  publish(cache)

  const request = {
    sessionId: sessionIdFromCacheKey(cacheKey),
    ...options.request,
    limit: options.request?.limit ?? HYDRATE_PAGE_SIZE
  }
  const promise = loadThumbnailPage(cache, requestId, { ...request, offset: 0 }, true)
  cache.promise = promise
  return promise
}

export function loadNextGalleryCachePage(
  cacheKey: string,
  request: ThumbnailPageRequest
): Promise<void> {
  const cache = getOrCreateCache(cacheKey)
  if (cache.promise) return cache.promise
  if (cache.complete) return Promise.resolve()
  if (cache.items.length === 0) return ensureGalleryCache(cacheKey, { request })

  const requestId = cache.requestId + 1
  cache.requestId = requestId
  cache.loading = true
  cache.error = null
  publish(cache)

  const offset = cache.nextOffset ?? cache.items.length
  const promise = loadThumbnailPage(
    cache,
    requestId,
    { ...request, limit: request.limit || HYDRATE_PAGE_SIZE, offset },
    false
  )
  cache.promise = promise
  return promise
}

export function clearGalleryCache(sessionIdOrKey?: string): void {
  if (sessionIdOrKey) {
    const matching = [...caches.entries()].filter(
      ([key]) => key === sessionIdOrKey || cacheKeyBelongsToSession(key, sessionIdOrKey)
    )
    if (matching.length === 0) return
    for (const [, cache] of matching) {
      cache.requestId += 1
      resumeHydrationWaiters(cache)
    }
    for (const [key, cache] of matching) {
      caches.delete(key)
      for (const listener of cache.listeners) listener()
    }
    return
  }
  for (const cache of caches.values()) {
    cache.requestId += 1
    resumeHydrationWaiters(cache)
    for (const listener of cache.listeners) listener()
  }
  caches.clear()
}

export function pauseGalleryCacheHydration(sessionId: string): () => void {
  const cache = getOrCreateCache(sessionId)
  cache.hydrationPauseCount += 1
  cache.requestId += 1
  cache.promise = null
  cache.loading = false
  cache.error = null
  resumeHydrationWaiters(cache)
  publish(cache)

  let released = false
  return () => {
    if (released) return
    released = true
    cache.hydrationPauseCount = Math.max(0, cache.hydrationPauseCount - 1)
    if (cache.hydrationPauseCount === 0) {
      resumeHydrationWaiters(cache)
    }
  }
}

export function removeCachedThumbnails(sessionId: string, imageIds: string[]): void {
  if (imageIds.length === 0) return
  const removedIds = new Set(imageIds)
  for (const [cacheKey, cache] of caches) {
    if (!cacheKeyBelongsToSession(cacheKey, sessionId)) continue
    const nextItems = cache.items.filter((item) => !removedIds.has(item.imageId))
    if (nextItems.length === cache.items.length) continue
    cache.items = nextItems
    for (const imageId of removedIds) cache.byId.delete(imageId)
    if (typeof cache.total === 'number') cache.total = Math.max(0, cache.total - removedIds.size)
    publish(cache)
  }
}

export function assignCachedCategory(
  sessionId: string,
  imageIds: string[],
  category: Category
): void {
  if (imageIds.length === 0) return

  const targetIds = new Set(imageIds)
  for (const [cacheKey, cache] of caches) {
    if (!cacheKeyBelongsToSession(cacheKey, sessionId)) continue
    let changed = false
    const nextItems = cache.items.map((item) => {
      if (!targetIds.has(item.imageId)) return item
      if (item.categories.some((candidate) => candidate.id === category.id)) return item
      changed = true
      const next = { ...item, categories: [...item.categories, category] }
      cache.byId.set(item.imageId, next)
      return next
    })

    if (!changed) continue
    cache.items = nextItems
    publish(cache)
  }
}

function subscribeGalleryCache(sessionId: string, listener: () => void): () => void {
  const cache = getOrCreateCache(sessionId)
  cache.listeners.add(listener)
  return () => {
    cache.listeners.delete(listener)
  }
}

function getOrCreateCache(sessionId: string): GalleryCacheState {
  const existing = caches.get(sessionId)
  if (existing) return existing
  const cache: GalleryCacheState = {
    items: [],
    byId: new Map(),
    total: null,
    nextOffset: null,
    complete: false,
    loading: false,
    error: null,
    generation: 0,
    requestId: 0,
    promise: null,
    snapshot: emptySnapshot,
    listeners: new Set(),
    hydrationPauseCount: 0,
    hydrationResumeListeners: new Set()
  }
  publish(cache)
  caches.set(sessionId, cache)
  return cache
}

async function loadThumbnailPage(
  cache: GalleryCacheState,
  requestId: number,
  request: ThumbnailPageRequest,
  replace: boolean
): Promise<void> {
  try {
    await waitForHydrationResume(cache, requestId)
    if (cache.requestId !== requestId) return
    const page = await window.naivault.loadThumbnailPage({
      ...request,
      limit: request.limit || HYDRATE_PAGE_SIZE,
      offset: request.offset ?? 0
    })
    if (cache.requestId !== requestId) return

    const merged = mergeItems(replace ? [] : cache.items, replace ? new Map() : cache.byId, page)
    cache.items = merged.items
    cache.byId = merged.byId
    cache.total = typeof page.total === 'number' ? page.total : cache.total
    cache.nextOffset = resolveNextOffset(page)
    cache.complete = cache.nextOffset === null
    cache.loading = false
    cache.error = null
    cache.promise = null
    publish(cache)
    evictInactiveCaches()
  } catch (error) {
    if (cache.requestId !== requestId) return
    cache.loading = false
    cache.error = error instanceof Error ? error.message : String(error)
    cache.promise = null
    publish(cache)
  }
}

function mergeItems(
  current: Thumbnail[],
  byId: Map<string, Thumbnail>,
  page: ThumbnailPage
): { items: Thumbnail[]; byId: Map<string, Thumbnail> } {
  if (page.offset === 0 && current.length === 0) {
    for (const item of page.items) byId.set(item.imageId, item)
    return { items: page.items, byId }
  }

  const next = page.offset === 0 ? [] : [...current]
  if (page.offset === 0) byId.clear()

  for (const item of page.items) {
    const existing = byId.get(item.imageId)
    byId.set(item.imageId, item)
    if (!existing) {
      next.push(item)
      continue
    }
    const index = next.findIndex((candidate) => candidate.imageId === item.imageId)
    if (index >= 0) next[index] = item
  }

  return { items: next, byId }
}

function publish(cache: GalleryCacheState): void {
  cache.generation += 1
  cache.snapshot = {
    items: cache.items,
    total: cache.total,
    complete: cache.complete,
    loading: cache.loading,
    error: cache.error,
    generation: cache.generation,
    nextOffset: cache.nextOffset
  }
  for (const listener of cache.listeners) listener()
}

async function waitForHydrationResume(cache: GalleryCacheState, requestId: number): Promise<void> {
  while (cache.hydrationPauseCount > 0 && cache.requestId === requestId) {
    await new Promise<void>((resolve) => {
      cache.hydrationResumeListeners.add(resolve)
    })
  }
}

function resumeHydrationWaiters(cache: GalleryCacheState): void {
  const listeners = [...cache.hydrationResumeListeners]
  cache.hydrationResumeListeners.clear()
  for (const listener of listeners) listener()
}

function resolveNextOffset(page: ThumbnailPage): number | null {
  if (typeof page.nextOffset === 'number') return page.nextOffset
  const nextOffset = page.offset + page.items.length
  if (page.items.length < page.limit) return null
  if (typeof page.total === 'number' && nextOffset >= page.total) return null
  return nextOffset
}

function cacheKeyBelongsToSession(cacheKey: string, sessionId: string): boolean {
  return cacheKey === sessionId || cacheKey.startsWith(`${sessionId}${CACHE_KEY_DELIMITER}`)
}

function sessionIdFromCacheKey(cacheKey: string): string {
  return cacheKey.split(CACHE_KEY_DELIMITER)[0] ?? cacheKey
}

function stableFilterKey(filters: Partial<GalleryFilters>): string {
  return JSON.stringify({
    captionText: filters.captionText ?? '',
    captionType: filters.captionType ?? '',
    categoryIds: [...(filters.categoryIds ?? [])].sort(),
    categoryMode: filters.categoryMode ?? '',
    createdWithin: filters.createdWithin ?? '',
    search: filters.search ?? '',
    sort: filters.sort ?? ''
  })
}

function evictInactiveCaches(): void {
  while (caches.size > MAX_CACHE_SCOPES || totalCachedThumbnailBytes() > MAX_CACHE_BYTES) {
    const evictable = [...caches.entries()].find(([, cache]) => cache.listeners.size === 0)
    if (!evictable) return
    const [cacheKey, cache] = evictable
    cache.requestId += 1
    resumeHydrationWaiters(cache)
    caches.delete(cacheKey)
  }
}

function totalCachedThumbnailBytes(): number {
  let total = 0
  for (const cache of caches.values()) {
    for (const item of cache.items) total += item.thumbnail.byteLength
  }
  return total
}
