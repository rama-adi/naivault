import { useSyncExternalStore } from 'react'
import type { Category, Thumbnail, ThumbnailPage } from '../../../shared'

const HYDRATE_PAGE_SIZE = 128
const HYDRATE_PAGE_YIELD_MS = 16
const HYDRATE_PUBLISH_BATCH_SIZE = 512
const HYDRATE_PUBLISH_INTERVAL_MS = 250
const HYDRATE_SAFETY_CAP = 100_000

export interface GalleryCacheSnapshot {
  items: Thumbnail[]
  total: number | null
  complete: boolean
  loading: boolean
  error: string | null
  generation: number
}

interface GalleryCacheState {
  items: Thumbnail[]
  byId: Map<string, Thumbnail>
  total: number | null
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
  generation: 0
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

export function ensureGalleryCache(
  sessionId: string,
  options: { force?: boolean } = {}
): Promise<void> {
  const cache = getOrCreateCache(sessionId)
  if (cache.promise && !options.force) return cache.promise
  if (cache.complete && !options.force) return Promise.resolve()

  const requestId = cache.requestId + 1
  cache.requestId = requestId
  cache.loading = true
  cache.error = null
  if (options.force) {
    cache.complete = false
    cache.total = cache.items.length > 0 ? cache.items.length : null
  }
  publish(cache)

  const promise = hydrateThumbnails(sessionId, cache, requestId)
  cache.promise = promise
  return promise
}

export function clearGalleryCache(sessionId?: string): void {
  if (sessionId) {
    const cache = caches.get(sessionId)
    if (!cache) return
    cache.requestId += 1
    resumeHydrationWaiters(cache)
    caches.delete(sessionId)
    for (const listener of cache.listeners) listener()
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
      if (!cache.complete) void ensureGalleryCache(sessionId)
    }
  }
}

export function removeCachedThumbnails(sessionId: string, imageIds: string[]): void {
  const cache = caches.get(sessionId)
  if (!cache || imageIds.length === 0) return
  const removedIds = new Set(imageIds)
  const nextItems = cache.items.filter((item) => !removedIds.has(item.imageId))
  if (nextItems.length === cache.items.length) return
  cache.items = nextItems
  for (const imageId of removedIds) cache.byId.delete(imageId)
  if (typeof cache.total === 'number') cache.total = Math.max(0, cache.total - removedIds.size)
  publish(cache)
}

export function assignCachedCategory(
  sessionId: string,
  imageIds: string[],
  category: Category
): void {
  const cache = caches.get(sessionId)
  if (!cache || imageIds.length === 0) return

  const targetIds = new Set(imageIds)
  let changed = false
  const nextItems = cache.items.map((item) => {
    if (!targetIds.has(item.imageId)) return item
    if (item.categories.some((candidate) => candidate.id === category.id)) return item
    changed = true
    const next = { ...item, categories: [...item.categories, category] }
    cache.byId.set(item.imageId, next)
    return next
  })

  if (!changed) return
  cache.items = nextItems
  publish(cache)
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

async function hydrateThumbnails(
  sessionId: string,
  cache: GalleryCacheState,
  requestId: number
): Promise<void> {
  let offset = 0
  let total: number | null = null
  let items: Thumbnail[] = []
  const byId = new Map<string, Thumbnail>()
  let lastPublishedCount = 0
  let lastPublishedAt = 0

  try {
    for (let pageIndex = 0; pageIndex < HYDRATE_SAFETY_CAP; pageIndex += 1) {
      await waitForHydrationResume(cache, requestId)
      if (cache.requestId !== requestId) return

      const page = await window.naivault.loadThumbnailPage({
        sessionId,
        limit: HYDRATE_PAGE_SIZE,
        offset
      })
      if (cache.requestId !== requestId) return

      total = typeof page.total === 'number' ? page.total : total
      const merged = mergeItems(items, byId, page)
      items = merged.items

      const shouldPublishProgress =
        lastPublishedCount === 0 ||
        items.length - lastPublishedCount >= HYDRATE_PUBLISH_BATCH_SIZE ||
        Date.now() - lastPublishedAt >= HYDRATE_PUBLISH_INTERVAL_MS

      if (shouldPublishProgress) {
        cache.items = items
        cache.byId = byId
        cache.total = total
        cache.loading = true
        cache.error = null
        publish(cache)
        lastPublishedCount = items.length
        lastPublishedAt = Date.now()
      }

      const nextOffset = resolveNextOffset(page)
      if (nextOffset === null) break
      offset = nextOffset
      await yieldToInteractiveWork()
      await waitForHydrationResume(cache, requestId)
      if (cache.requestId !== requestId) return
    }

    if (cache.requestId !== requestId) return
    cache.items = items
    cache.byId = byId
    cache.total = total
    cache.complete = true
    cache.loading = false
    cache.error = null
    cache.promise = null
    publish(cache)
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
): { items: Thumbnail[] } {
  if (page.offset === 0 && current.length === 0) {
    for (const item of page.items) byId.set(item.imageId, item)
    return { items: page.items }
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

  return { items: next }
}

function publish(cache: GalleryCacheState): void {
  cache.generation += 1
  cache.snapshot = {
    items: cache.items,
    total: cache.total,
    complete: cache.complete,
    loading: cache.loading,
    error: cache.error,
    generation: cache.generation
  }
  for (const listener of cache.listeners) listener()
}

function yieldToInteractiveWork(): Promise<void> {
  return new Promise((resolve) => {
    globalThis.setTimeout(resolve, HYDRATE_PAGE_YIELD_MS)
  })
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
