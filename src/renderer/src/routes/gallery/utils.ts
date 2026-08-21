import type { GalleryFilters, Thumbnail } from '../../../../shared'
import { defaultGalleryFilters } from '../../stores/gallery-cache'
import type { FullImageLoadPriority, FullImageSource } from './types'

export const GRID_GAP = 12
export const GRID_ROW_GAP = 20
export const GRID_PADDING = 12
export const TILE_PADDING = 8
export const TILE_GAP = 8
export const TILE_TEXT_HEIGHT = 16
export const GRID_TILE_MIN_WIDTH = 172
export const GRID_TILE_WIDTH = GRID_TILE_MIN_WIDTH
export const GRID_TILE_HEIGHT = estimateGridTileHeight(GRID_TILE_WIDTH)
export const GRID_ROW_HEIGHT = GRID_TILE_HEIGHT + GRID_ROW_GAP
export const STRIP_THUMB_SIZE = 96
export const PRIVATE_THUMBNAIL_IMAGE_CLASS =
  'scale-110 blur-2xl brightness-75 saturate-50 contrast-75'
export const PRIVATE_FULL_IMAGE_CLASS = 'scale-110 blur-3xl brightness-75 saturate-50 contrast-75'

export function hasActiveFilters(filters: GalleryFilters): boolean {
  return (
    filters.sort !== defaultGalleryFilters.sort ||
    filters.createdWithin !== defaultGalleryFilters.createdWithin ||
    filters.categoryMode !== defaultGalleryFilters.categoryMode ||
    filters.categoryIds.length > 0
  )
}

export function sortLabel(sort: GalleryFilters['sort']): string {
  if (sort === 'oldest') return 'Oldest first'
  if (sort === 'caption_asc') return 'Caption A-Z'
  if (sort === 'caption_desc') return 'Caption Z-A'
  return 'Newest first'
}

export function createdWithinLabel(createdWithin: GalleryFilters['createdWithin']): string {
  if (createdWithin === '24h') return 'Last 24 hours'
  if (createdWithin === '7d') return 'Last 7 days'
  if (createdWithin === '30d') return 'Last 30 days'
  if (createdWithin === '365d') return 'Last 365 days'
  return 'Any time'
}

export function categoryModeLabel(categoryMode: GalleryFilters['categoryMode']): string {
  if (categoryMode === 'categorized') return 'Categorized only'
  if (categoryMode === 'uncategorized') return 'Uncategorized only'
  if (categoryMode === 'selected_any') return 'In selected any'
  if (categoryMode === 'selected_all') return 'In selected all'
  return 'Any category'
}

export function selectionRange(items: Thumbnail[], anchorId: string, imageId: string): Set<string> {
  const anchorIndex = items.findIndex((item) => item.imageId === anchorId)
  const nextIndex = items.findIndex((item) => item.imageId === imageId)
  if (anchorIndex < 0 || nextIndex < 0) return new Set([imageId])
  const [start, end] = anchorIndex < nextIndex ? [anchorIndex, nextIndex] : [nextIndex, anchorIndex]
  return new Set(items.slice(start, end + 1).map((item) => item.imageId))
}

export function thumbnailLabel(item: Thumbnail): string {
  return primaryCaption(item) ?? `Image ${item.imageId}`
}

export function primaryCaption(item: Thumbnail): string | null {
  return item.primaryCaption ?? item.captions.at(0)?.text ?? null
}

export function estimateGridColumnCount(containerWidth: number): number {
  const availableWidth = Math.max(1, containerWidth) - GRID_PADDING * 2
  return Math.max(1, Math.floor((availableWidth + GRID_GAP) / (GRID_TILE_MIN_WIDTH + GRID_GAP)))
}

export function estimateGridTileWidth(containerWidth: number, columnCount: number): number {
  const availableWidth = Math.max(1, containerWidth) - GRID_PADDING * 2
  const gapWidth = GRID_GAP * Math.max(0, columnCount - 1)
  return Math.max(GRID_TILE_MIN_WIDTH, Math.floor((availableWidth - gapWidth) / columnCount))
}

export function estimateGridTileHeight(tileWidth: number): number {
  return tileWidth - TILE_PADDING * 2 + TILE_GAP * 2 + TILE_TEXT_HEIGHT * 2 + TILE_PADDING * 2
}

export function estimateGridRowHeight(tileWidth = GRID_TILE_WIDTH): number {
  return estimateGridTileHeight(tileWidth) + GRID_ROW_GAP
}

export class BoundedFullImageSourceCache {
  private entries = new Map<string, FullImageSource>()
  private inflight = new Map<string, PendingFullImageSourceLoad>()
  private queue: PendingFullImageSourceLoad[] = []
  private activeLoads = 0
  private sequence = 0
  private generation = 0

  constructor(
    private readonly maxEntries: number,
    private readonly maxConcurrentLoads = 1
  ) {}

  get(imageId: string): FullImageSource | null {
    const source = this.entries.get(imageId)
    if (!source) return null
    this.entries.delete(imageId)
    this.entries.set(imageId, source)
    return source
  }

  set(imageId: string, source: FullImageSource): void {
    this.entries.set(imageId, source)
    this.evict()
  }

  load(
    imageId: string,
    loader: () => Promise<FullImageSource>,
    priority: FullImageLoadPriority = 'primary'
  ): Promise<FullImageSource> {
    const cached = this.get(imageId)
    if (cached) return Promise.resolve(cached)

    const pending = this.inflight.get(imageId)
    if (pending) {
      if (priorityRank(priority) > priorityRank(pending.priority)) {
        pending.priority = priority
        this.sortQueue()
      }
      return pending.promise
    }

    const requestGeneration = this.generation
    let resolvePromise: (source: FullImageSource) => void = () => undefined
    let rejectPromise: (error: Error) => void = () => undefined
    const promise = new Promise<FullImageSource>((resolve, reject) => {
      resolvePromise = resolve
      rejectPromise = reject
    })
    const request: PendingFullImageSourceLoad = {
      imageId,
      loader,
      priority,
      sequence: this.sequence,
      generation: requestGeneration,
      promise,
      resolve: resolvePromise,
      reject: rejectPromise
    }
    this.sequence += 1

    this.inflight.set(imageId, request)
    this.queue.push(request)
    this.sortQueue()
    this.pump()
    return promise
  }

  clear(): void {
    this.generation += 1
    this.entries.clear()
    for (const request of this.queue) {
      request.reject(new Error('full image source load cancelled'))
      this.inflight.delete(request.imageId)
    }
    this.queue = []
    this.inflight.clear()
  }

  cancelQueuedPrefetchesExcept(keepIds: Set<string>): void {
    const keptQueue: PendingFullImageSourceLoad[] = []
    for (const request of this.queue) {
      if (request.priority === 'primary' || keepIds.has(request.imageId)) {
        keptQueue.push(request)
        continue
      }
      this.inflight.delete(request.imageId)
      request.reject(new Error('full image source prefetch cancelled'))
    }
    this.queue = keptQueue
  }

  pruneExcept(keepIds: Set<string>): void {
    for (const imageId of this.entries.keys()) {
      if (!keepIds.has(imageId)) this.entries.delete(imageId)
    }
  }

  private pump(): void {
    while (this.activeLoads < this.maxConcurrentLoads && this.queue.length > 0) {
      const request = this.queue.shift()
      if (!request || request.generation !== this.generation) continue
      this.activeLoads += 1
      request
        .loader()
        .then((source) => {
          if (request.generation === this.generation) {
            this.set(request.imageId, source)
          }
          request.resolve(source)
        })
        .catch((error) => {
          request.reject(error)
        })
        .finally(() => {
          this.activeLoads -= 1
          if (this.inflight.get(request.imageId) === request) {
            this.inflight.delete(request.imageId)
          }
          this.pump()
        })
    }
  }

  private sortQueue(): void {
    this.queue.sort(
      (a, b) => priorityRank(b.priority) - priorityRank(a.priority) || a.sequence - b.sequence
    )
  }

  private evict(): void {
    while (this.entries.size > this.maxEntries) {
      const oldest = this.entries.keys().next().value
      if (!oldest) return
      this.entries.delete(oldest)
    }
  }
}

interface PendingFullImageSourceLoad {
  imageId: string
  loader: () => Promise<FullImageSource>
  priority: FullImageLoadPriority
  sequence: number
  generation: number
  promise: Promise<FullImageSource>
  resolve: (source: FullImageSource) => void
  reject: (error: Error) => void
}

function priorityRank(priority: FullImageLoadPriority): number {
  return priority === 'primary' ? 1 : 0
}

export function thumbnailSourceUrl(sessionId: string, item: Thumbnail): string {
  const url = new URL('naivault-image://thumbnail')
  url.searchParams.set('sessionId', sessionId)
  url.searchParams.set('imageId', item.imageId)
  url.searchParams.set('v', item.createdAt)
  return url.toString()
}

function fullImageSourceUrl(sessionId: string, item: Thumbnail): string {
  const url = new URL('naivault-image://full')
  url.searchParams.set('sessionId', sessionId)
  url.searchParams.set('imageId', item.imageId)
  url.searchParams.set('v', item.createdAt)
  return url.toString()
}

export async function loadFullImageSource(
  sessionId: string,
  item: Thumbnail
): Promise<FullImageSource> {
  const source = { imageId: item.imageId, src: fullImageSourceUrl(sessionId, item) }
  await decodeImageSource(source.src)
  return source
}

function decodeImageSource(src: string): Promise<void> {
  if (!('Image' in globalThis)) return Promise.resolve()
  const image = new Image()
  image.decoding = 'async'
  if (image.decode instanceof Function) {
    image.src = src
    return image.decode()
  }
  return new Promise((resolve, reject) => {
    image.onload = () => resolve()
    image.onerror = () => reject(new Error('full image failed to load'))
    image.src = src
  })
}

// Formatters are expensive to build; construct once per locale resolution at module load.
const dateTimeFormatter = new Intl.DateTimeFormat(undefined, {
  dateStyle: 'medium',
  timeStyle: 'short'
})
const relativeTimeFormatter = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' })

export function formatDate(value: string): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return dateTimeFormatter.format(date)
}

export function relativeTime(value: string): string {
  const then = new Date(value).getTime()
  if (Number.isNaN(then)) return 'Unknown relative time'
  const seconds = Math.round((then - Date.now()) / 1000)
  const divisions: Array<[Intl.RelativeTimeFormatUnit, number]> = [
    ['year', 365 * 24 * 60 * 60],
    ['month', 30 * 24 * 60 * 60],
    ['day', 24 * 60 * 60],
    ['hour', 60 * 60],
    ['minute', 60],
    ['second', 1]
  ]
  const formatter = relativeTimeFormatter
  for (const [unit, amount] of divisions) {
    if (Math.abs(seconds) >= amount || unit === 'second') {
      return formatter.format(Math.round(seconds / amount), unit)
    }
  }
  return formatter.format(0, 'second')
}
