import { useVirtualizer } from '@tanstack/react-virtual'
import { ChevronLeftIcon, ChevronRightIcon, ImageIcon, Loader2Icon } from 'lucide-react'
import {
  MouseEvent,
  PointerEvent,
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState
} from 'react'
import { flushSync } from 'react-dom'
import type { Thumbnail } from '../../../../shared'
import { cn } from '../../lib/utils'
import { useTabMemory } from '../../stores/tab-state'
import type { FullImageSource, FullImageStatus } from './types'
import {
  estimateGridColumnCount,
  estimateGridRowHeight,
  estimateGridTileHeight,
  estimateGridTileWidth,
  formatDate,
  GRID_PADDING,
  GRID_ROW_GAP,
  GRID_ROW_HEIGHT,
  GRID_TILE_WIDTH,
  PRIVATE_FULL_IMAGE_CLASS,
  PRIVATE_THUMBNAIL_IMAGE_CLASS,
  primaryCaption,
  STRIP_THUMB_SIZE,
  thumbnailLabel,
  thumbnailSourceUrl
} from './utils'
import { PrivacyText } from '../../components/privacy-text'
import { Button } from '../../components/ui/button'
import { ContextMenu, ContextMenuTrigger } from '../../components/ui/context-menu'
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { Skeleton } from '../../components/ui/skeleton'

const GRID_REFLOW_ANIMATION_MS = 90
const GRID_REFLOW_ANIMATION_EASING = 'ease-out'
const GRID_ENTER_ANIMATION_MS = 70

function shouldAnimateGridReflow(): boolean {
  return !window.matchMedia('(prefers-reduced-motion: reduce)').matches
}

interface TilePosition {
  left: number
  top: number
}

/** A snapshot of rendered tile positions in scroll-content space, so scrolling never stales it. */
interface TileSnapshot {
  positions: Map<string, TilePosition>
  signature: string
  scrollTop: number
}

function collectVisibleTilePositions(element: HTMLElement): TileSnapshot {
  const positions = new Map<string, TilePosition>()
  const scrollTop = element.scrollTop
  for (const tile of element.querySelectorAll<HTMLElement>('[data-image-id]')) {
    const imageId = tile.dataset.imageId
    if (!imageId) continue
    const rect = tile.getBoundingClientRect()
    positions.set(imageId, { left: rect.left, top: rect.top + scrollTop })
  }
  return { positions, signature: Array.from(positions.keys()).join('\n'), scrollTop }
}

export const VirtualThumbnailGrid = memo(function VirtualThumbnailGrid({
  sessionId,
  items,
  selectedIds,
  onItemClick,
  onItemContextMenu,
  onColumnCountChange,
  loading,
  hasMore,
  onLoadMore,
  onItemOpen,
  onBackgroundClick,
  activeIndex,
  privacyMode,
  contextMenu,
  scrollMemoryKey
}: {
  sessionId: string
  items: Thumbnail[]
  selectedIds: Set<string>
  onItemClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
  onItemContextMenu: (item: Thumbnail) => void
  onColumnCountChange: (count: number) => void
  loading: boolean
  hasMore: boolean
  onLoadMore: () => void
  onItemOpen: (item: Thumbnail) => void
  onBackgroundClick: () => void
  /** Index of the primary selection; the grid keeps it scrolled into view. */
  activeIndex: number
  privacyMode: boolean
  contextMenu: React.JSX.Element
  /** Remembers the scroll position under this tab memory key, restored whenever it shows. */
  scrollMemoryKey?: string
}): React.JSX.Element {
  const parentRef = useRef<HTMLDivElement | null>(null)
  const scrollMemory = useTabMemory<number>(scrollMemoryKey)
  // The grid mounts where the user left this view, e.g. after switching vaults.
  const [initialScrollOffset] = useState(() => scrollMemory.recall() ?? 0)
  const lastColumnCountRef = useRef(4)
  const activeReflowAnimationsRef = useRef<Animation[]>([])
  const lastTileSnapshotRef = useRef<TileSnapshot | null>(null)
  const [gridMetrics, setGridMetrics] = useState({
    columnCount: 4,
    tileWidth: GRID_TILE_WIDTH,
    rowHeight: GRID_ROW_HEIGHT
  })
  const gridMetricsRef = useRef(gridMetrics)
  const { columnCount, rowHeight, tileWidth } = gridMetrics
  const tileHeight = estimateGridTileHeight(tileWidth)
  const rowCount = Math.ceil(items.length / columnCount)

  const requestMoreIfNearEnd = useCallback((): void => {
    const element = parentRef.current
    if (!element || loading || !hasMore) return
    const remaining = element.scrollHeight - element.scrollTop - element.clientHeight
    if (remaining <= rowHeight * 4) onLoadMore()
  }, [hasMore, loading, onLoadMore, rowHeight])

  // Scrolling only checks whether to fetch more (and records the offset). Tile snapshots for
  // the reflow animation are taken in content space when items or columns change, never per
  // scroll frame.
  const handleGridScroll = useCallback((): void => {
    requestMoreIfNearEnd()
    const element = parentRef.current
    // A hidden tab's grid has no box; its scroll offset there is not where the user left it.
    if (element && element.clientHeight > 0) scrollMemory.remember(element.scrollTop)
  }, [requestMoreIfNearEnd, scrollMemory])

  const handleGridPointerDown = useCallback(
    (event: PointerEvent<HTMLDivElement>): void => {
      if (!(event.target instanceof Element)) return
      if (event.target.closest('[data-image-id]')) return
      onBackgroundClick()
    },
    [onBackgroundClick]
  )

  const cancelReflowAnimations = useCallback((): void => {
    for (const animation of activeReflowAnimationsRef.current) animation.cancel()
    activeReflowAnimationsRef.current = []
  }, [])

  const animateVisibleReflow = useCallback(
    (before: TileSnapshot, after: TileSnapshot, animateNewTiles = false): void => {
      const element = parentRef.current
      if (!element) return
      cancelReflowAnimations()
      const animations: Animation[] = []
      for (const tile of element.querySelectorAll<HTMLElement>('[data-image-id]')) {
        if (!(tile.animate instanceof Function)) continue
        const imageId = tile.dataset.imageId
        const beforePosition = imageId ? before.positions.get(imageId) : undefined
        const afterPosition = imageId ? after.positions.get(imageId) : undefined
        if (!beforePosition || !afterPosition) {
          if (animateNewTiles) {
            animations.push(
              tile.animate(
                [
                  { opacity: 0.82, transform: 'scale(0.985)' },
                  { opacity: 1, transform: 'scale(1)' }
                ],
                {
                  duration: GRID_ENTER_ANIMATION_MS,
                  easing: GRID_REFLOW_ANIMATION_EASING
                }
              )
            )
          }
          continue
        }
        const deltaX = beforePosition.left - afterPosition.left
        const deltaY = beforePosition.top - afterPosition.top
        if (Math.abs(deltaX) < 0.5 && Math.abs(deltaY) < 0.5) continue
        animations.push(
          tile.animate(
            [
              { transform: `translate(${deltaX * 0.6}px, ${deltaY * 0.6}px)` },
              { transform: 'translate(0, 0)' }
            ],
            {
              duration: GRID_REFLOW_ANIMATION_MS,
              easing: GRID_REFLOW_ANIMATION_EASING
            }
          )
        )
      }
      activeReflowAnimationsRef.current = animations
    },
    [cancelReflowAnimations]
  )

  useEffect(() => cancelReflowAnimations, [cancelReflowAnimations])

  useLayoutEffect(() => {
    const element = parentRef.current
    if (!element) return

    const readGridMetrics = (): typeof gridMetricsRef.current => {
      const width = element.clientWidth || 960
      const columnCount = estimateGridColumnCount(width)
      const tileWidth = estimateGridTileWidth(width, columnCount)
      return {
        columnCount,
        tileWidth,
        rowHeight: estimateGridRowHeight(tileWidth)
      }
    }
    const commitGridMetrics = (nextMetrics: typeof gridMetricsRef.current): void => {
      gridMetricsRef.current = nextMetrics
      setGridMetrics(nextMetrics)
      if (lastColumnCountRef.current !== nextMetrics.columnCount) {
        lastColumnCountRef.current = nextMetrics.columnCount
        onColumnCountChange(nextMetrics.columnCount)
      }
    }
    const applyColumns = (): void => {
      const nextMetrics = readGridMetrics()
      const currentMetrics = gridMetricsRef.current
      if (
        currentMetrics.columnCount === nextMetrics.columnCount &&
        currentMetrics.tileWidth === nextMetrics.tileWidth &&
        currentMetrics.rowHeight === nextMetrics.rowHeight
      ) {
        return
      }
      commitGridMetrics(nextMetrics)
    }
    const applyColumnsBeforePaint = (): void => {
      const nextMetrics = readGridMetrics()
      const currentMetrics = gridMetricsRef.current
      if (
        currentMetrics.columnCount === nextMetrics.columnCount &&
        currentMetrics.tileWidth === nextMetrics.tileWidth &&
        currentMetrics.rowHeight === nextMetrics.rowHeight
      ) {
        return
      }
      const before =
        currentMetrics.columnCount !== nextMetrics.columnCount && shouldAnimateGridReflow()
          ? collectVisibleTilePositions(element)
          : null
      flushSync(() => commitGridMetrics(nextMetrics))
      if (before) {
        const after = collectVisibleTilePositions(element)
        lastTileSnapshotRef.current = after
        animateVisibleReflow(before, after)
      }
    }

    applyColumns()
    const observer = new ResizeObserver(applyColumnsBeforePaint)
    observer.observe(element)
    return () => observer.disconnect()
  }, [animateVisibleReflow, onColumnCountChange])

  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual returns imperative instance methods that React Compiler cannot memoize.
  const rowVirtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => parentRef.current,
    estimateSize: () => rowHeight,
    observeElementRect: (instance, callback) => {
      const element = instance.scrollElement
      if (!element) return undefined
      let lastWidthBucket = 0
      let lastHeight = 0
      const measure = (): void => {
        const width = element.clientWidth || 960
        const height = element.clientHeight || 720
        const widthBucket = estimateGridColumnCount(width)
        if (widthBucket === lastWidthBucket && height === lastHeight) return
        lastWidthBucket = widthBucket
        lastHeight = height
        callback({
          width: width,
          height
        })
      }
      measure()
      const observer = new ResizeObserver(measure)
      observer.observe(element)
      return () => observer.disconnect()
    },
    observeElementOffset: (instance, callback) => {
      const element = instance.scrollElement
      if (!element) return undefined
      const measure = (): void => callback(element.scrollTop, false)
      measure()
      element.addEventListener('scroll', measure, { passive: true })
      return () => element.removeEventListener('scroll', measure)
    },
    overscan: 2,
    initialRect: { width: 960, height: 720 },
    initialOffset: initialScrollOffset
  })

  // On mount, and each time the tab shows again: a frozen tab's grid loses its offset.
  useLayoutEffect(() => {
    const element = parentRef.current
    const offset = scrollMemory.recall() ?? 0
    if (element && offset > 0 && element.scrollTop !== offset) element.scrollTop = offset
  }, [scrollMemory])

  useLayoutEffect(() => {
    rowVirtualizer.measure()
  }, [columnCount, rowHeight, rowVirtualizer, tileWidth])

  useEffect(() => {
    requestMoreIfNearEnd()
  }, [items.length, requestMoreIfNearEnd])

  useLayoutEffect(() => {
    const element = parentRef.current
    if (!element) return
    const current = collectVisibleTilePositions(element)
    const previous = lastTileSnapshotRef.current

    if (previous && previous.signature !== current.signature && shouldAnimateGridReflow()) {
      // Tiles that only scrolled into view since the last snapshot are not "new" items.
      const scrolled = Math.abs(previous.scrollTop - current.scrollTop) > 1
      animateVisibleReflow(previous, current, !scrolled)
    }

    lastTileSnapshotRef.current = current
  }, [animateVisibleReflow, columnCount, items])

  // Keep the primary selection visible: keyboard moves, returning from the viewer, and
  // refreshes that re-sort the list all land with the selected tile on screen.
  const hasRevealedRef = useRef(false)
  useLayoutEffect(() => {
    if (activeIndex < 0) return
    const rowIndex = Math.floor(activeIndex / columnCount)
    if (rowIndex >= rowCount) return
    rowVirtualizer.scrollToIndex(rowIndex, { align: hasRevealedRef.current ? 'auto' : 'center' })
    hasRevealedRef.current = true
  }, [activeIndex, columnCount, rowCount, rowVirtualizer])

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          ref={parentRef}
          role="grid"
          aria-label="Virtualized thumbnail grid"
          className="min-h-0 flex-1 overflow-auto rounded-item border bg-background"
          data-testid="virtual-thumbnail-grid"
          onScroll={handleGridScroll}
          onPointerDown={handleGridPointerDown}
        >
          <div
            className="relative"
            style={{
              height: `${
                rowCount > 0
                  ? rowVirtualizer.getTotalSize() - GRID_ROW_GAP + GRID_PADDING * 2
                  : GRID_PADDING * 2
              }px`
            }}
            data-testid="virtual-grid-spacer"
          >
            {rowVirtualizer.getVirtualItems().map((virtualRow) => {
              const rowItems = items.slice(
                virtualRow.index * columnCount,
                virtualRow.index * columnCount + columnCount
              )
              return (
                <div
                  key={virtualRow.key}
                  role="row"
                  className="absolute left-0 top-0 grid w-full gap-3 px-3"
                  style={{
                    gridTemplateColumns: `repeat(${columnCount}, ${tileWidth}px)`,
                    height: `${tileHeight}px`,
                    transform: `translateY(${virtualRow.start + GRID_PADDING}px)`
                  }}
                  data-testid="virtual-grid-row"
                >
                  {rowItems.map((item) => (
                    <ThumbnailTile
                      key={item.imageId}
                      sessionId={sessionId}
                      item={item}
                      selected={selectedIds.has(item.imageId)}
                      onClick={onItemClick}
                      onDoubleClick={onItemOpen}
                      onContextMenu={onItemContextMenu}
                      width={tileWidth}
                      height={tileHeight}
                      privacyMode={privacyMode}
                    />
                  ))}
                </div>
              )
            })}
          </div>
        </div>
      </ContextMenuTrigger>
      {contextMenu}
    </ContextMenu>
  )
})

/** Flags a decoded image so CSS can fade it in; no React state per tile. */
function markImageLoaded(event: React.SyntheticEvent<HTMLImageElement>): void {
  event.currentTarget.dataset.loaded = ''
}

const ThumbnailTile = memo(function ThumbnailTile({
  sessionId,
  item,
  selected,
  onClick,
  onDoubleClick,
  onContextMenu,
  width,
  height,
  privacyMode
}: {
  sessionId: string
  item: Thumbnail
  selected: boolean
  onClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
  onDoubleClick: (item: Thumbnail) => void
  onContextMenu: (item: Thumbnail) => void
  width: number
  height: number
  privacyMode: boolean
}): React.JSX.Element {
  return (
    <button
      type="button"
      role="gridcell"
      aria-selected={selected}
      aria-label={privacyMode ? 'Hidden image' : thumbnailLabel(item)}
      className={cn(
        'group flex min-w-0 flex-col gap-2 rounded-lg border bg-card p-2 text-left text-card-foreground transition-[background-color,border-color,box-shadow,transform] duration-200 ease-soft hover:-translate-y-px hover:bg-accent hover:shadow-[0_6px_16px_-8px_rgb(0_0_0/0.55)] focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-ring/50 active:translate-y-0 active:scale-[0.99]',
        selected && 'border-primary ring-2 ring-ring/40'
      )}
      onClick={(event) => onClick(event, item)}
      onDoubleClick={(event) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey) return
        onDoubleClick(item)
      }}
      onContextMenu={() => onContextMenu(item)}
      style={{ width, height }}
      data-image-id={item.imageId}
      data-app-shortcuts="allow"
      data-testid="thumbnail-tile"
    >
      <span className="relative aspect-square w-full overflow-hidden rounded-sm bg-muted">
        <img
          src={thumbnailSourceUrl(sessionId, item)}
          alt=""
          className={cn(
            'size-full object-cover transition-transform duration-300 ease-soft group-hover:scale-[1.02]',
            privacyMode && PRIVATE_THUMBNAIL_IMAGE_CLASS
          )}
          loading="lazy"
          decoding="async"
          fetchPriority="low"
          draggable={false}
          data-fade=""
          onLoad={markImageLoaded}
        />
        {privacyMode && <PrivacyImageNoise />}
      </span>
      <PrivacyText hidden={privacyMode} className="text-xs font-medium">
        {primaryCaption(item) ?? item.imageId}
      </PrivacyText>
      <PrivacyText hidden={privacyMode} className="text-xs text-muted-foreground">
        {formatDate(item.createdAt)}
      </PrivacyText>
    </button>
  )
})

export function FullImageGallery({
  sessionId,
  item,
  items,
  selectedIds,
  fullImageSource,
  status,
  error,
  onPrevious,
  onNext,
  onSelect,
  onHover,
  activeIndex,
  privacyMode
}: {
  sessionId: string
  item: Thumbnail
  items: Thumbnail[]
  selectedIds: Set<string>
  fullImageSource: FullImageSource | null
  status: FullImageStatus
  error: string | null
  onPrevious: () => void
  onNext: () => void
  onSelect: (item: Thumbnail) => void
  onHover: (item: Thumbnail) => void
  activeIndex: number
  privacyMode: boolean
}): React.JSX.Element {
  const fullImageMatchesSelection = status === 'ready' && fullImageSource?.imageId === item.imageId
  const [displayStack, setDisplayStack] = useState<{
    current: FullImageSource | null
    previous: FullImageSource | null
  }>({ current: null, previous: null })
  const [frontReadyImageId, setFrontReadyImageId] = useState<string | null>(null)
  const displayedImageIdRef = useRef<string | null>(null)

  useEffect(() => {
    if (!fullImageMatchesSelection || !fullImageSource) return
    if (displayedImageIdRef.current === fullImageSource.imageId) return
    displayedImageIdRef.current = fullImageSource.imageId
    setFrontReadyImageId(null)
    setDisplayStack((stack) => ({
      current: fullImageSource,
      previous: stack.current
    }))
  }, [fullImageMatchesSelection, fullImageSource])

  useEffect(() => {
    if (!displayStack.previous) return undefined
    const timeout = window.setTimeout(() => {
      setDisplayStack((stack) => ({ ...stack, previous: null }))
    }, 220)
    return () => window.clearTimeout(timeout)
  }, [displayStack.previous])

  const activeDisplay = displayStack.current?.imageId === item.imageId ? displayStack.current : null
  const waitingDisplay =
    !activeDisplay && displayStack.current ? displayStack.current : displayStack.previous
  const holdDisplay =
    activeDisplay && frontReadyImageId !== activeDisplay.imageId ? displayStack.previous : null
  const showThumbnailFallback = !waitingDisplay && !activeDisplay && status !== 'error'
  const showLoadingOverlay = status === 'loading' && !activeDisplay
  return (
    <div className="grid min-h-0 flex-1 grid-rows-[minmax(0,1fr)_auto] gap-3">
      <div className="relative flex min-h-0 items-center justify-center overflow-hidden rounded-item border bg-muted/40">
        <Button
          variant="outline"
          size="icon"
          className="absolute left-3 z-20"
          onClick={onPrevious}
          aria-label="Previous image"
          data-app-shortcuts="arrows"
        >
          <ChevronLeftIcon />
        </Button>
        {showThumbnailFallback && (
          <img
            src={thumbnailSourceUrl(sessionId, item)}
            alt={privacyMode ? 'Hidden image' : thumbnailLabel(item)}
            className={cn(
              'max-h-full max-w-full object-contain opacity-80',
              privacyMode && PRIVATE_FULL_IMAGE_CLASS
            )}
            draggable={false}
          />
        )}
        {waitingDisplay && (
          <img
            key={`waiting-${waitingDisplay.imageId}`}
            src={waitingDisplay.src}
            alt=""
            aria-hidden="true"
            className={cn(
              'absolute max-h-full max-w-full object-contain opacity-100',
              privacyMode && PRIVATE_FULL_IMAGE_CLASS
            )}
            draggable={false}
          />
        )}
        {displayStack.previous && activeDisplay && (
          <img
            key={`previous-${displayStack.previous.imageId}`}
            src={displayStack.previous.src}
            alt=""
            aria-hidden="true"
            className={cn(
              'absolute max-h-full max-w-full object-contain',
              privacyMode && PRIVATE_FULL_IMAGE_CLASS,
              holdDisplay ? 'opacity-100' : 'opacity-0'
            )}
            draggable={false}
          />
        )}
        {activeDisplay && (
          <img
            key={`active-${activeDisplay.imageId}`}
            src={activeDisplay.src}
            alt={privacyMode ? 'Hidden image' : thumbnailLabel(item)}
            className={cn(
              'absolute max-h-full max-w-full object-contain',
              privacyMode && PRIVATE_FULL_IMAGE_CLASS,
              frontReadyImageId === activeDisplay.imageId ? 'opacity-100' : 'opacity-0'
            )}
            draggable={false}
            onLoad={() => setFrontReadyImageId(activeDisplay.imageId)}
          />
        )}
        {showLoadingOverlay && (
          <div
            className="absolute inset-0 z-10 flex items-center justify-center bg-background/10"
            role="status"
            aria-live="polite"
          >
            <Loader2Icon
              className="size-8 animate-spin text-muted-foreground drop-shadow-sm"
              aria-label="Loading full image"
            />
          </div>
        )}
        {privacyMode && <PrivacyImageNoise className="z-10 rounded-sm" />}
        {status === 'error' && (
          <Empty className="min-h-80 flex-1 border-0 bg-transparent">
            <EmptyHeader>
              <EmptyMedia variant="icon">
                <ImageIcon />
              </EmptyMedia>
              <EmptyTitle>Unable to load full image</EmptyTitle>
              <EmptyDescription>
                {error ?? 'The selected image could not be opened.'}
              </EmptyDescription>
            </EmptyHeader>
          </Empty>
        )}
        <Button
          variant="outline"
          size="icon"
          className="absolute right-3 z-20"
          onClick={onNext}
          aria-label="Next image"
          data-app-shortcuts="arrows"
        >
          <ChevronRightIcon />
        </Button>
      </div>
      <GalleryStrip
        sessionId={sessionId}
        items={items}
        selectedIds={selectedIds}
        onSelect={onSelect}
        onHover={onHover}
        activeIndex={activeIndex}
        privacyMode={privacyMode}
      />
    </div>
  )
}

const GalleryStrip = memo(function GalleryStrip({
  sessionId,
  items,
  selectedIds,
  onSelect,
  onHover,
  activeIndex,
  privacyMode
}: {
  sessionId: string
  items: Thumbnail[]
  selectedIds: Set<string>
  onSelect: (item: Thumbnail) => void
  onHover: (item: Thumbnail) => void
  activeIndex: number
  privacyMode: boolean
}): React.JSX.Element {
  const parentRef = useRef<HTMLDivElement | null>(null)
  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual returns imperative instance methods that React Compiler cannot memoize.
  const columnVirtualizer = useVirtualizer({
    horizontal: true,
    count: items.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => STRIP_THUMB_SIZE + 8,
    overscan: 8,
    initialRect: { width: 800, height: 120 }
  })

  useLayoutEffect(() => {
    if (activeIndex < 0 || activeIndex >= items.length) return
    columnVirtualizer.scrollToIndex(activeIndex, { align: 'auto' })
  }, [activeIndex, columnVirtualizer, items.length])

  return (
    <div
      ref={parentRef}
      className="overflow-x-auto rounded-item border p-3"
      aria-label="Gallery strip"
    >
      <div
        className="relative"
        style={{
          width: `${columnVirtualizer.getTotalSize()}px`,
          height: `${STRIP_THUMB_SIZE}px`
        }}
      >
        {columnVirtualizer.getVirtualItems().map((virtualItem) => {
          const stripItem = items[virtualItem.index]
          if (!stripItem) return null
          const selected = selectedIds.has(stripItem.imageId)
          return (
            <button
              key={stripItem.imageId}
              type="button"
              aria-label={`Select ${privacyMode ? 'hidden image' : thumbnailLabel(stripItem)}`}
              aria-current={selected}
              style={{
                position: 'absolute',
                left: 0,
                top: 0,
                width: `${STRIP_THUMB_SIZE}px`,
                height: `${STRIP_THUMB_SIZE}px`,
                transform: `translateX(${virtualItem.start}px)`
              }}
              className={cn(
                'relative shrink-0 overflow-hidden rounded-md border bg-card focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-ring/50',
                selected && 'border-primary ring-2 ring-ring/40'
              )}
              onClick={() => onSelect(stripItem)}
              onMouseEnter={() => onHover(stripItem)}
              data-app-shortcuts="arrows"
            >
              <img
                src={thumbnailSourceUrl(sessionId, stripItem)}
                alt=""
                className={cn(
                  'size-full object-cover',
                  privacyMode && PRIVATE_THUMBNAIL_IMAGE_CLASS
                )}
                loading="lazy"
                decoding="async"
                fetchPriority="low"
                draggable={false}
                data-fade=""
                onLoad={markImageLoaded}
              />
              {privacyMode && <PrivacyImageNoise />}
            </button>
          )
        })}
      </div>
    </div>
  )
})

export function GalleryLoading(): React.JSX.Element {
  return (
    <div
      className="grid min-h-0 flex-1 grid-cols-1 gap-x-3 gap-y-5 overflow-hidden rounded-item border bg-background p-3 sm:grid-cols-2 xl:grid-cols-3"
      data-testid="gallery-loading-grid"
      role="status"
      aria-label="Loading thumbnail gallery"
    >
      {Array.from({ length: 9 }).map((_, index) => (
        <div
          key={index}
          className="flex min-w-0 flex-col gap-2 rounded-sm border bg-card p-2"
          data-testid="gallery-loading-tile"
        >
          <Skeleton className="aspect-square w-full rounded-md" aria-label="Loading thumbnails" />
          <Skeleton className="h-4 w-1/3 max-w-28" />
          <Skeleton className="h-3 w-2/3 max-w-48" />
        </div>
      ))}
    </div>
  )
}

export function PrivacyImageNoise({ className }: { className?: string }): React.JSX.Element {
  return (
    <span
      aria-hidden
      className={cn(
        'pointer-events-none absolute inset-0 bg-background/25 opacity-95',
        '[background-image:radial-gradient(circle_at_15%_20%,rgba(255,255,255,0.36)_0_1px,transparent_1.3px),radial-gradient(circle_at_70%_65%,rgba(0,0,0,0.28)_0_1px,transparent_1.4px),linear-gradient(135deg,rgba(255,255,255,0.16),rgba(0,0,0,0.18))]',
        '[background-size:7px_7px,11px_11px,100%_100%]',
        className
      )}
    />
  )
}
