/* eslint-disable react-hooks/set-state-in-effect */
import { useVirtualizer } from '@tanstack/react-virtual'
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  CopyIcon,
  EyeIcon,
  EyeOffIcon,
  FilterIcon,
  Grid2X2Icon,
  ImageIcon,
  InfoIcon,
  Loader2Icon,
  MoreHorizontalIcon,
  PanelRightCloseIcon,
  PanelRightOpenIcon,
  PlusIcon,
  SearchIcon,
  TagsIcon,
  Trash2Icon,
  XIcon
} from 'lucide-react'
import {
  KeyboardEvent,
  MouseEvent,
  PointerEvent,
  ReactNode,
  useCallback,
  useDeferredValue,
  useEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import { createPortal } from 'react-dom'
import { toast } from 'sonner'
import type { Category, GalleryFilters, NovelAIMetadata, Thumbnail } from '../../../shared'
import { useInspectorSlot } from './inspector-slot'
import { PrivacyText } from './privacy-text'
import { errorMessage } from '../lib/session-utils'
import { cn } from '../lib/utils'
import {
  assignCachedCategory,
  createGalleryCacheKey,
  ensureGalleryCache,
  loadNextGalleryCachePage,
  pauseGalleryCacheHydration,
  removeCachedThumbnails,
  useGalleryCache
} from '../stores/gallery-cache'
import { usePrivacyMode } from '../stores/privacy-mode'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle
} from './ui/alert-dialog'
import { Badge } from './ui/badge'
import { Button } from './ui/button'
import { Card, CardContent, CardHeader, CardTitle } from './ui/card'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuGroup,
  ContextMenuItem,
  ContextMenuLabel,
  ContextMenuSeparator,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger,
  ContextMenuTrigger
} from './ui/context-menu'
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger
} from './ui/dropdown-menu'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from './ui/empty'
import { Input } from './ui/input'
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover'
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue
} from './ui/select'
import { Separator } from './ui/separator'
import { Skeleton } from './ui/skeleton'
import { ToggleGroup, ToggleGroupItem } from './ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip'

const GRID_GAP = 12
const GRID_PADDING = 12
const TILE_PADDING = 8
const TILE_GAP = 8
const TILE_TEXT_HEIGHT = 16
const GRID_TILE_WIDTH = 172
const GRID_TILE_HEIGHT =
  GRID_TILE_WIDTH - TILE_PADDING * 2 + TILE_GAP * 2 + TILE_TEXT_HEIGHT * 2 + TILE_PADDING * 2
const GRID_ROW_HEIGHT = GRID_TILE_HEIGHT + GRID_PADDING * 2
const GRID_RESIZE_SETTLE_MS = 80
const HOVER_PREFETCH_DELAY_MS = 120
const STRIP_THUMB_SIZE = 96
const PREFETCH_WINDOW = 2
const THUMBNAIL_OBJECT_URL_LIMIT = 1500
const THUMBNAIL_OBJECT_URL_BYTES = 96 * 1024 * 1024
const FULL_IMAGE_CACHE_LIMIT = 8
const INSPECTOR_DEFAULT_WIDTH = 256
const INSPECTOR_MIN_WIDTH = 256
const INSPECTOR_MAX_RATIO = 0.7
const INSPECTOR_HANDLE_WIDTH = 8
const PRIVATE_THUMBNAIL_IMAGE_CLASS = 'scale-110 blur-2xl brightness-75 saturate-50 contrast-75'
const PRIVATE_FULL_IMAGE_CLASS = 'scale-110 blur-3xl brightness-75 saturate-50 contrast-75'

type GalleryMode = 'grid' | 'gallery'
type FullImageStatus = 'idle' | 'loading' | 'ready' | 'error'
type Direction = -1 | 1
type FullImageLoadPriority = 'primary' | 'prefetch'

interface FullImageSource {
  imageId: string
  src: string
}

interface GalleryViewProps {
  title: string
  titleBadge?: ReactNode
  sessionId: string
  categoryId?: string
  imageIds?: string[]
  tagFilter?: { type: string; text: string }
  reloadKey?: number
  categories: Category[]
  onCategoriesChanged?: () => Promise<void>
  initialFilters?: Partial<GalleryFilters>
}

const defaultFilters: GalleryFilters = {
  sort: 'newest',
  createdWithin: 'any',
  categoryMode: 'any',
  categoryIds: []
}

export function GalleryView({
  title,
  titleBadge,
  sessionId,
  categoryId,
  imageIds,
  tagFilter,
  reloadKey = 0,
  categories,
  onCategoriesChanged,
  initialFilters
}: GalleryViewProps): React.JSX.Element {
  const [filters, setFilters] = useState<GalleryFilters>(() => ({
    ...defaultFilters,
    ...initialFilters
  }))
  const [search, setSearch] = useState('')
  const deferredSearch = useDeferredValue(search)
  const normalizedSearch = deferredSearch.trim().toLowerCase()
  const requestFilters = useMemo(
    () => galleryRequestFilters(filters, normalizedSearch, tagFilter),
    [filters, normalizedSearch, tagFilter]
  )
  const thumbnailRequest = useMemo(
    () => ({
      sessionId,
      limit: 24,
      categoryId,
      imageIds,
      filters: requestFilters
    }),
    [categoryId, imageIds, requestFilters, sessionId]
  )
  const thumbnailCacheKey = useMemo(
    () => createGalleryCacheKey(sessionId, { categoryId, filters: requestFilters, imageIds }),
    [categoryId, imageIds, requestFilters, sessionId]
  )
  const thumbnailCache = useGalleryCache(thumbnailCacheKey)
  const [privacyMode, setPrivacyMode] = usePrivacyMode()
  const [mode, setMode] = useState<GalleryMode>('grid')
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [anchorId, setAnchorId] = useState<string | null>(null)
  const [fullImageSource, setFullImageSource] = useState<FullImageSource | null>(null)
  const [fullImageStatus, setFullImageStatus] = useState<FullImageStatus>('idle')
  const [fullImageError, setFullImageError] = useState<string | null>(null)
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [inspectorWidth, setInspectorWidth] = useState(INSPECTOR_DEFAULT_WIDTH)
  const [inspectorResizing, setInspectorResizing] = useState(false)
  const [deleteConfirm, setDeleteConfirm] = useState<{ count: number } | null>(null)

  const sectionRef = useRef<HTMLElement | null>(null)
  const { target: inspectorSlotTarget } = useInspectorSlot()
  const [fullImageCache] = useState(() => new BoundedFullImageSourceCache(FULL_IMAGE_CACHE_LIMIT))
  const [metadataCache] = useState(() => new Map<string, NovelAIMetadata | null>())
  const fullImageRequestIdRef = useRef(0)
  const hoverPrefetchTimerRef = useRef<number | null>(null)
  const inspectorPanelRef = useRef<HTMLDivElement | null>(null)
  const inspectorWrapperRef = useRef<HTMLDivElement | null>(null)
  const primarySelectionIndexRef = useRef(-1)
  const visibleItemsRef = useRef<Thumbnail[]>([])
  const lastGalleryMoveDirectionRef = useRef<Direction>(1)

  const items = thumbnailCache.items
  const visibleItems = useMemo(
    () => applyGalleryFilters(items, filters, normalizedSearch, undefined, tagFilter),
    [filters, items, normalizedSearch, tagFilter]
  )
  const visibleIndexById = useMemo(() => {
    const indexById = new Map<string, number>()
    for (let index = 0; index < visibleItems.length; index += 1) {
      indexById.set(visibleItems[index].imageId, index)
    }
    return indexById
  }, [visibleItems])
  const loadedIds = useMemo(() => new Set(items.map((item) => item.imageId)), [items])
  const primarySelectionIndex = useMemo(() => {
    if (anchorId && selectedIds.has(anchorId)) {
      const anchorIndex = visibleIndexById.get(anchorId)
      if (anchorIndex !== undefined) return anchorIndex
    }
    for (const imageId of selectedIds) {
      const selectedIndex = visibleIndexById.get(imageId)
      if (selectedIndex !== undefined) return selectedIndex
    }
    return -1
  }, [anchorId, selectedIds, visibleIndexById])
  const primarySelection =
    primarySelectionIndex >= 0 ? visibleItems[primarySelectionIndex] : undefined
  const primarySelectionId = primarySelection?.imageId
  const hasSearch = normalizedSearch.length > 0 || hasActiveFilters(filters) || Boolean(tagFilter)
  const visibleTotal = thumbnailCache.complete
    ? visibleItems.length
    : Math.max(visibleItems.length, thumbnailCache.total ?? items.length)

  useEffect(() => {
    visibleItemsRef.current = visibleItems
  }, [visibleItems])

  useEffect(() => {
    primarySelectionIndexRef.current = primarySelectionIndex
  }, [primarySelectionIndex])

  useEffect(() => {
    void ensureGalleryCache(thumbnailCacheKey, {
      force: reloadKey > 0,
      request: thumbnailRequest
    })
  }, [reloadKey, thumbnailCacheKey, thumbnailRequest])

  useEffect(() => {
    setSelectedIds(new Set())
    setAnchorId(null)
    primarySelectionIndexRef.current = -1
    setFullImageSource(null)
    setFullImageStatus('idle')
    fullImageCache.clear()
    metadataCache.clear()
  }, [fullImageCache, metadataCache, sessionId, thumbnailCacheKey])

  useEffect(() => {
    setSelectedIds((current) => {
      const next = new Set([...current].filter((id) => loadedIds.has(id)))
      return next.size === current.size ? current : next
    })
  }, [loadedIds])

  useEffect(() => {
    if (mode !== 'gallery') return
    if (primarySelection || visibleItems.length === 0) return
    const nextItem = visibleItems[0]
    primarySelectionIndexRef.current = 0
    setSelectedIds(new Set([nextItem.imageId]))
    setAnchorId(nextItem.imageId)
  }, [mode, primarySelection, visibleItems])

  useEffect(() => {
    if (mode !== 'gallery') {
      sectionRef.current?.blur()
      return
    }
    sectionRef.current?.focus()
  }, [mode])

  useEffect(() => {
    if (mode !== 'gallery') return undefined
    return pauseGalleryCacheHydration(thumbnailCacheKey)
  }, [mode, thumbnailCacheKey])

  // Load primary image (cached) + prefetch ±N neighbors
  useEffect(() => {
    if (mode !== 'gallery' || !primarySelectionId) {
      setFullImageSource(null)
      setFullImageStatus('idle')
      setFullImageError(null)
      return
    }

    const cached = fullImageCache.get(primarySelectionId)
    if (cached) {
      setFullImageSource(cached)
      setFullImageStatus('ready')
      setFullImageError(null)
    } else {
      setFullImageStatus('loading')
      setFullImageError(null)
    }

    let cancelled = false
    const requestId = fullImageRequestIdRef.current + 1
    fullImageRequestIdRef.current = requestId

    const loadImage = async (
      item: Thumbnail,
      priority: FullImageLoadPriority
    ): Promise<FullImageSource> => {
      return fullImageCache.load(item.imageId, () => loadFullImageSource(sessionId, item), priority)
    }

    const prefetchImage = (item: Thumbnail): void => {
      void loadImage(item, 'prefetch').catch(() => undefined)
    }

    const itemAtOffset = (originIndex: number, offset: number): Thumbnail | undefined => {
      return visibleItemsRef.current[originIndex + offset]
    }

    const prefetchNeighbors = (): void => {
      if (cancelled || fullImageRequestIdRef.current !== requestId) return
      const originIndex = primarySelectionIndexRef.current
      if (originIndex < 0) return
      const keepIds = new Set<string>([primarySelectionId])
      const firstDirection = lastGalleryMoveDirectionRef.current
      const directions: Direction[] = firstDirection === -1 ? [-1, 1] : [1, -1]
      for (let offset = 1; offset <= PREFETCH_WINDOW; offset += 1) {
        for (const direction of directions) {
          const neighbor = itemAtOffset(originIndex, direction * offset)
          if (neighbor) keepIds.add(neighbor.imageId)
        }
      }
      fullImageCache.cancelQueuedPrefetchesExcept(keepIds)
      fullImageCache.pruneExcept(keepIds)
      for (const imageId of keepIds) {
        if (imageId === primarySelectionId) continue
        const neighbor = visibleItemsRef.current.find((item) => item.imageId === imageId)
        if (neighbor) prefetchImage(neighbor)
      }
    }

    const loadSelectedThenPrefetch = async (): Promise<void> => {
      try {
        const selectedItem = visibleItemsRef.current[primarySelectionIndexRef.current]
        prefetchNeighbors()
        const source =
          cached ?? (selectedItem ? await loadImage(selectedItem, 'primary') : undefined)
        if (!source) return
        if (cancelled || fullImageRequestIdRef.current !== requestId) return
        setFullImageSource(source)
        setFullImageStatus('ready')
        setFullImageError(null)
      } catch (loadError) {
        if (cancelled || fullImageRequestIdRef.current !== requestId) return
        setFullImageError(errorMessage(loadError))
        setFullImageStatus('error')
      }
    }

    void loadSelectedThenPrefetch()

    return () => {
      cancelled = true
    }
  }, [fullImageCache, mode, primarySelectionId, sessionId])

  const selectOnly = useCallback(
    (item: Thumbnail, index?: number): void => {
      primarySelectionIndexRef.current = index ?? visibleIndexById.get(item.imageId) ?? -1
      setSelectedIds(new Set([item.imageId]))
      setAnchorId(item.imageId)
    },
    [visibleIndexById]
  )

  const handleItemClick = useCallback(
    (event: MouseEvent<HTMLButtonElement>, item: Thumbnail): void => {
      if (mode === 'gallery') {
        selectOnly(item)
        return
      }

      if (event.metaKey || event.ctrlKey) {
        setSelectedIds((current) => {
          const next = new Set(current)
          if (next.has(item.imageId)) {
            next.delete(item.imageId)
          } else {
            next.add(item.imageId)
          }
          return next
        })
        setAnchorId(item.imageId)
        return
      }

      if (event.shiftKey && anchorId) {
        setSelectedIds(selectionRange(visibleItems, anchorId, item.imageId))
        return
      }

      selectOnly(item)
    },
    [anchorId, mode, selectOnly, visibleItems]
  )

  const handleItemContextMenu = useCallback(
    (item: Thumbnail): void => {
      if (selectedIds.has(item.imageId)) return
      selectOnly(item)
    },
    [selectOnly, selectedIds]
  )

  const performDelete = useCallback(async (): Promise<void> => {
    const ids = [...selectedIds]
    if (ids.length === 0) return
    try {
      await Promise.all(
        ids.map((imageId) =>
          window.naivault.deleteImage({
            sessionId,
            imageId
          })
        )
      )
      toast.success(ids.length === 1 ? 'Deleted image' : `Deleted ${ids.length} images`)
      removeCachedThumbnails(sessionId, ids)
      setSelectedIds(new Set())
      setAnchorId(null)
      primarySelectionIndexRef.current = -1
      await onCategoriesChanged?.()
    } catch (deleteError) {
      toast.error(errorMessage(deleteError))
    }
  }, [onCategoriesChanged, selectedIds, sessionId])

  const requestDelete = useCallback((): void => {
    const count = selectedIds.size
    if (count === 0) return
    if (count > 1) {
      setDeleteConfirm({ count })
      return
    }
    void performDelete()
  }, [performDelete, selectedIds.size])

  const copySelection = useCallback(async (): Promise<void> => {
    const ids = [...selectedIds]
    if (ids.length === 0) return
    try {
      for (const imageId of ids) {
        await window.naivault.copyFullImage({ sessionId, imageId })
      }
      toast.success(
        ids.length === 1 ? 'Copied full-size image' : `Copied ${ids.length} full-size images`
      )
    } catch (copyError) {
      toast.error(errorMessage(copyError))
    }
  }, [selectedIds, sessionId])

  const assignSelection = useCallback(
    async (nextCategoryId: string): Promise<void> => {
      const ids = [...selectedIds]
      if (ids.length === 0) return
      try {
        await Promise.all(
          ids.map((imageId) =>
            window.naivault.assignCategory({
              sessionId,
              imageId,
              categoryId: nextCategoryId
            })
          )
        )
        toast.success(ids.length === 1 ? 'Assigned category' : `Assigned ${ids.length} images`)
        const category = categories.find((candidate) => candidate.id === nextCategoryId)
        if (category) assignCachedCategory(sessionId, ids, category)
        await onCategoriesChanged?.()
      } catch (assignError) {
        toast.error(errorMessage(assignError))
      }
    },
    [categories, onCategoriesChanged, selectedIds, sessionId]
  )

  const moveSelection = useCallback(
    (direction: Direction): void => {
      const currentIndex = primarySelectionIndexRef.current
      if (currentIndex < 0) return
      const nextIndex = currentIndex + direction
      const nextItem = visibleItems[nextIndex]
      if (nextItem) {
        lastGalleryMoveDirectionRef.current = direction
        selectOnly(nextItem, nextIndex)
      }
    },
    [selectOnly, visibleItems]
  )

  const moveSelectionByRow = useCallback(
    (direction: Direction, columnCount: number): void => {
      const currentIndex = primarySelectionIndexRef.current
      if (currentIndex < 0) return
      const nextIndex = currentIndex + direction * columnCount
      const nextItem = visibleItems[nextIndex]
      if (nextItem) {
        lastGalleryMoveDirectionRef.current = direction
        selectOnly(nextItem, nextIndex)
      }
    },
    [selectOnly, visibleItems]
  )

  const [gridColumnCount, setGridColumnCount] = useState(4)

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLElement>): void => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'a') {
        event.preventDefault()
        setSelectedIds(new Set(visibleItems.map((item) => item.imageId)))
        setAnchorId(visibleItems.at(0)?.imageId ?? null)
        primarySelectionIndexRef.current = visibleItems.length > 0 ? 0 : -1
        return
      }

      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'c') {
        if (selectedIds.size === 0) return
        event.preventDefault()
        void copySelection()
        return
      }

      if ((event.metaKey || event.ctrlKey) && event.key === 'Backspace') {
        event.preventDefault()
        requestDelete()
        return
      }

      if (event.key === 'Escape' && selectedIds.size > 0) {
        event.preventDefault()
        setSelectedIds(new Set())
        setAnchorId(null)
        primarySelectionIndexRef.current = -1
        return
      }

      if (event.key === 'Enter' && selectedIds.size > 0) {
        event.preventDefault()
        if (mode === 'grid') {
          setMode('gallery')
        } else {
          setInspectorOpen((open) => !open)
        }
        return
      }

      if (event.key === 'ArrowLeft') {
        event.preventDefault()
        moveSelection(-1)
        return
      }
      if (event.key === 'ArrowRight') {
        event.preventDefault()
        moveSelection(1)
        return
      }
      if (event.key === 'ArrowUp' && mode === 'grid') {
        event.preventDefault()
        moveSelectionByRow(-1, gridColumnCount)
        return
      }
      if (event.key === 'ArrowDown' && mode === 'grid') {
        event.preventDefault()
        moveSelectionByRow(1, gridColumnCount)
      }
    },
    [
      gridColumnCount,
      mode,
      copySelection,
      moveSelection,
      moveSelectionByRow,
      requestDelete,
      selectedIds.size,
      visibleItems
    ]
  )

  const handleGalleryHoverPrefetch = useCallback(
    (item: Thumbnail): void => {
      if (item.imageId === primarySelectionId) return
      if (fullImageCache.get(item.imageId)) return
      if (hoverPrefetchTimerRef.current !== null) {
        window.clearTimeout(hoverPrefetchTimerRef.current)
      }
      hoverPrefetchTimerRef.current = window.setTimeout(() => {
        hoverPrefetchTimerRef.current = null
        if (fullImageCache.get(item.imageId)) return
        void fullImageCache
          .load(item.imageId, () => loadFullImageSource(sessionId, item), 'prefetch')
          .catch(() => undefined)
      }, HOVER_PREFETCH_DELAY_MS)
    },
    [fullImageCache, primarySelectionId, sessionId]
  )

  useEffect(() => {
    return () => {
      if (hoverPrefetchTimerRef.current !== null) {
        window.clearTimeout(hoverPrefetchTimerRef.current)
        hoverPrefetchTimerRef.current = null
      }
    }
  }, [sessionId])

  const startInspectorResize = useCallback(
    (event: PointerEvent<HTMLDivElement>): void => {
      event.preventDefault()
      const slot = inspectorSlotTarget
      if (!slot) return

      const slotBounds = slot.getBoundingClientRect()
      const containerWidth = slot.parentElement?.getBoundingClientRect().width ?? slotBounds.width
      const maxWidth = Math.max(INSPECTOR_MIN_WIDTH, containerWidth * INSPECTOR_MAX_RATIO)
      let nextWidth = inspectorWidth

      const updateWidth = (clientX: number): void => {
        nextWidth = Math.min(maxWidth, Math.max(INSPECTOR_MIN_WIDTH, slotBounds.right - clientX))
        if (inspectorPanelRef.current) {
          inspectorPanelRef.current.style.width = `${nextWidth}px`
        }
        if (inspectorWrapperRef.current) {
          inspectorWrapperRef.current.style.width = `${nextWidth + INSPECTOR_HANDLE_WIDTH}px`
        }
      }

      const handlePointerMove = (moveEvent: globalThis.PointerEvent): void => {
        updateWidth(moveEvent.clientX)
      }
      const handlePointerUp = (): void => {
        setInspectorWidth(nextWidth)
        setInspectorResizing(false)
        window.removeEventListener('pointermove', handlePointerMove)
        window.removeEventListener('pointerup', handlePointerUp)
      }

      setInspectorResizing(true)
      updateWidth(event.clientX)
      window.addEventListener('pointermove', handlePointerMove)
      window.addEventListener('pointerup', handlePointerUp, { once: true })
    },
    [inspectorSlotTarget, inspectorWidth]
  )

  const galleryBody = (
    <>
      <GalleryHeaderControls
        mode={mode}
        setMode={setMode}
        privacyMode={privacyMode}
        setPrivacyMode={setPrivacyMode}
        onInspect={() => setInspectorOpen((open) => !open)}
        inspectorDisabled={selectedIds.size === 0}
        inspectorOpen={inspectorOpen}
      />
      <GalleryToolbar
        title={title}
        privacyTitle={Boolean(categoryId || tagFilter)}
        titleBadge={titleBadge}
        search={search}
        setSearch={setSearch}
        selectedCount={selectedIds.size}
        totalCount={visibleTotal}
        loadedCount={visibleItems.length}
        categories={categories}
        privacyMode={privacyMode}
        onCopy={() => void copySelection()}
        onDelete={requestDelete}
        onAssign={(nextCategoryId) => void assignSelection(nextCategoryId)}
        filters={filters}
        setFilters={setFilters}
        hasActiveFilters={hasActiveFilters(filters)}
      />

      {thumbnailCache.loading && items.length === 0 && <GalleryLoading />}
      {thumbnailCache.error && items.length === 0 && (
        <Empty className="min-h-80 flex-1 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ImageIcon />
            </EmptyMedia>
            <EmptyTitle>Unable to load thumbnails</EmptyTitle>
            <EmptyDescription>
              {thumbnailCache.error || 'The thumbnail page could not be loaded.'}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button
              onClick={() =>
                void ensureGalleryCache(thumbnailCacheKey, {
                  force: true,
                  request: thumbnailRequest
                })
              }
            >
              Retry
            </Button>
          </EmptyContent>
        </Empty>
      )}
      {!thumbnailCache.loading && !thumbnailCache.error && items.length === 0 && !hasSearch && (
        <Empty className="min-h-80 flex-1 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ImageIcon />
            </EmptyMedia>
            <EmptyTitle>No images yet</EmptyTitle>
            <EmptyDescription>
              Imported images will appear here once this vault has items.
            </EmptyDescription>
          </EmptyHeader>
        </Empty>
      )}
      {items.length > 0 && visibleItems.length === 0 && (
        <Empty className="min-h-80 flex-1 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <SearchIcon />
            </EmptyMedia>
            <EmptyTitle>No matches</EmptyTitle>
            <EmptyDescription>No thumbnail matches the current filters.</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button
              variant="outline"
              onClick={() => {
                setSearch('')
                setFilters(defaultFilters)
              }}
            >
              Clear filters
            </Button>
          </EmptyContent>
        </Empty>
      )}
      {visibleItems.length > 0 && mode === 'grid' && (
        <VirtualThumbnailGrid
          items={visibleItems}
          selectedIds={selectedIds}
          onItemClick={handleItemClick}
          onItemContextMenu={handleItemContextMenu}
          onColumnCountChange={setGridColumnCount}
          loading={thumbnailCache.loading}
          hasMore={!thumbnailCache.complete}
          onLoadMore={() => void loadNextGalleryCachePage(thumbnailCacheKey, thumbnailRequest)}
          privacyMode={privacyMode}
          contextMenu={
            <GalleryActionsMenu
              selectedCount={selectedIds.size}
              categories={categories}
              privacyMode={privacyMode}
              onCopy={() => void copySelection()}
              onDelete={requestDelete}
              onAssign={(nextCategoryId) => void assignSelection(nextCategoryId)}
              variant="context"
            />
          }
        />
      )}
      {visibleItems.length > 0 && mode === 'gallery' && (
        <FullImageGallery
          item={primarySelection ?? visibleItems[0]}
          items={visibleItems}
          selectedIds={selectedIds}
          fullImageSource={fullImageSource}
          status={fullImageStatus}
          error={fullImageError}
          onPrevious={() => moveSelection(-1)}
          onNext={() => moveSelection(1)}
          onSelect={selectOnly}
          onHover={handleGalleryHoverPrefetch}
          privacyMode={privacyMode}
        />
      )}

      {visibleItems.length > 0 && thumbnailCache.loading && (
        <ThumbnailHydrationStatus loadedCount={items.length} totalCount={thumbnailCache.total} />
      )}

      <AlertDialog
        open={Boolean(deleteConfirm)}
        onOpenChange={(open) => !open && setDeleteConfirm(null)}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete {deleteConfirm?.count} images?</AlertDialogTitle>
            <AlertDialogDescription>
              This permanently removes the selected images from this vault. This cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              onClick={(event) => {
                event.preventDefault()
                setDeleteConfirm(null)
                void performDelete()
              }}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )

  return (
    <section
      ref={sectionRef}
      className="flex h-[calc(100svh-6rem)] min-w-0 flex-col gap-3 outline-none focus-visible:ring-2 focus-visible:ring-ring/40"
      aria-label={`${title} gallery`}
      tabIndex={0}
      onKeyDown={handleKeyDown}
    >
      {galleryBody}
      {inspectorSlotTarget &&
        createPortal(
          <div
            ref={inspectorWrapperRef}
            className={cn(
              'flex h-full min-w-0 overflow-hidden bg-background',
              !inspectorResizing && 'transition-[width] duration-200 ease-out',
              !inspectorOpen && 'pointer-events-none'
            )}
            style={{ width: inspectorOpen ? inspectorWidth + INSPECTOR_HANDLE_WIDTH : 0 }}
            aria-hidden={!inspectorOpen}
            inert={!inspectorOpen}
          >
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize inspector"
              aria-valuemin={INSPECTOR_MIN_WIDTH}
              aria-valuenow={Math.round(inspectorWidth)}
              className="group relative flex w-2 shrink-0 cursor-col-resize items-center justify-center bg-background"
              onPointerDown={startInspectorResize}
            >
              <span className="h-8 w-1 rounded-full bg-sidebar-border transition-colors group-hover:bg-sidebar-ring/60" />
            </div>
            <div
              ref={inspectorPanelRef}
              className="min-w-0 shrink-0 bg-background"
              style={{ width: inspectorWidth }}
            >
              <InspectorPanel
                sessionId={sessionId}
                item={primarySelection ?? null}
                categories={categories}
                privacyMode={privacyMode}
                onClose={() => setInspectorOpen(false)}
                onAssigned={async () => {
                  await onCategoriesChanged?.()
                }}
                metadataCache={metadataCache}
              />
            </div>
          </div>,
          inspectorSlotTarget
        )}
    </section>
  )
}

function ThumbnailHydrationStatus({
  loadedCount,
  totalCount
}: {
  loadedCount: number
  totalCount: number | null
}): React.JSX.Element {
  return (
    <p className="text-xs text-muted-foreground">
      Loading thumbnail page: {loadedCount}
      {typeof totalCount === 'number' ? ` of ${totalCount}` : ''} loaded
    </p>
  )
}

function GalleryToolbar({
  title,
  privacyTitle,
  titleBadge,
  search,
  setSearch,
  selectedCount,
  loadedCount,
  totalCount,
  categories,
  privacyMode,
  onCopy,
  onDelete,
  onAssign,
  filters,
  setFilters,
  hasActiveFilters
}: {
  title: string
  privacyTitle: boolean
  titleBadge?: ReactNode
  search: string
  setSearch: (search: string) => void
  selectedCount: number
  loadedCount: number
  totalCount: number
  categories: Category[]
  privacyMode: boolean
  onCopy: () => void
  onDelete: () => void
  onAssign: (categoryId: string) => void
  filters: GalleryFilters
  setFilters: (filters: GalleryFilters) => void
  hasActiveFilters: boolean
}): React.JSX.Element {
  const updateFilters = (patch: Partial<GalleryFilters>): void =>
    setFilters({ ...filters, ...patch })
  const activeFilterCount = countActiveFilters(filters)
  const hasAnyActive = hasActiveFilters || Boolean(search.trim())

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h1 className="truncate text-xl font-semibold">
              <PrivacyText hidden={privacyMode && privacyTitle}>{title}</PrivacyText>
            </h1>
            {titleBadge}
          </div>
          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <span>{loadedCount} loaded</span>
            <span>{totalCount} total</span>
            <Badge variant={selectedCount > 0 ? 'default' : 'secondary'}>
              {selectedCount} selected
            </Badge>
          </div>
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <div className="relative min-w-48">
            <SearchIcon className="pointer-events-none absolute left-2 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              className="pl-8"
              placeholder="Search captions"
              aria-label="Search captions"
            />
          </div>
          <Popover>
            <Tooltip>
              <TooltipTrigger asChild>
                <PopoverTrigger asChild>
                  <Button
                    variant="outline"
                    size="sm"
                    aria-label="Filter images"
                    data-active={activeFilterCount > 0 ? 'true' : undefined}
                  >
                    <FilterIcon data-icon="inline-start" />
                    Filters
                    {activeFilterCount > 0 && (
                      <Badge variant="secondary" className="ml-1 h-5 px-1.5 text-[10px]">
                        {activeFilterCount}
                      </Badge>
                    )}
                  </Button>
                </PopoverTrigger>
              </TooltipTrigger>
              <TooltipContent>Filter and sort</TooltipContent>
            </Tooltip>
            <PopoverContent align="end" className="w-80">
              <FilterPopoverContent
                filters={filters}
                categories={categories}
                privacyMode={privacyMode}
                hasAnyActive={hasAnyActive}
                updateFilters={updateFilters}
                onReset={() => {
                  setSearch('')
                  setFilters(defaultFilters)
                }}
              />
            </PopoverContent>
          </Popover>
          <DropdownMenu>
            <Tooltip>
              <TooltipTrigger asChild>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon" aria-label="Gallery actions">
                    <MoreHorizontalIcon />
                  </Button>
                </DropdownMenuTrigger>
              </TooltipTrigger>
              <TooltipContent>Gallery actions</TooltipContent>
            </Tooltip>
            <GalleryActionsMenu
              selectedCount={selectedCount}
              categories={categories}
              privacyMode={privacyMode}
              onCopy={onCopy}
              onDelete={onDelete}
              onAssign={onAssign}
              variant="dropdown"
            />
          </DropdownMenu>
        </div>
      </div>
      <ActiveFilterBadges
        filters={filters}
        categories={categories}
        privacyMode={privacyMode}
        search={search}
        onClearSearch={() => setSearch('')}
        onPatchFilters={updateFilters}
        onRemoveCategory={(removeId) =>
          updateFilters({
            categoryIds: filters.categoryIds.filter((id) => id !== removeId)
          })
        }
      />
    </div>
  )
}

function FilterPopoverContent({
  filters,
  categories,
  privacyMode,
  hasAnyActive,
  updateFilters,
  onReset
}: {
  filters: GalleryFilters
  categories: Category[]
  privacyMode: boolean
  hasAnyActive: boolean
  updateFilters: (patch: Partial<GalleryFilters>) => void
  onReset: () => void
}): React.JSX.Element {
  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between">
        <p className="text-sm font-semibold">Filters</p>
        {hasAnyActive && (
          <Button variant="ghost" size="sm" className="h-7 px-2" onClick={onReset}>
            Reset
          </Button>
        )}
      </div>
      <FilterField label="Sort">
        <Select
          value={filters.sort}
          onValueChange={(sort) => updateFilters({ sort: sort as GalleryFilters['sort'] })}
        >
          <SelectTrigger size="sm" aria-label="Sort images" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              <SelectItem value="newest">Newest first</SelectItem>
              <SelectItem value="oldest">Oldest first</SelectItem>
              <SelectItem value="caption_asc">Caption A-Z</SelectItem>
              <SelectItem value="caption_desc">Caption Z-A</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
      </FilterField>
      <FilterField label="Created within">
        <Select
          value={filters.createdWithin}
          onValueChange={(createdWithin) =>
            updateFilters({ createdWithin: createdWithin as GalleryFilters['createdWithin'] })
          }
        >
          <SelectTrigger size="sm" aria-label="Created within" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              <SelectItem value="any">Any time</SelectItem>
              <SelectItem value="24h">Last 24 hours</SelectItem>
              <SelectItem value="7d">Last 7 days</SelectItem>
              <SelectItem value="30d">Last 30 days</SelectItem>
              <SelectItem value="365d">Last 365 days</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
      </FilterField>
      <FilterField label="Category filter">
        <Select
          value={filters.categoryMode}
          onValueChange={(categoryMode) =>
            updateFilters({ categoryMode: categoryMode as GalleryFilters['categoryMode'] })
          }
        >
          <SelectTrigger size="sm" aria-label="Category mode" className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              <SelectItem value="any">Any category</SelectItem>
              <SelectItem value="categorized">Categorized only</SelectItem>
              <SelectItem value="uncategorized">Uncategorized only</SelectItem>
              <SelectItem value="selected_any">In selected any</SelectItem>
              <SelectItem value="selected_all">In selected all</SelectItem>
            </SelectGroup>
          </SelectContent>
        </Select>
      </FilterField>
      <FilterField label="Categories">
        <CategoryFilterMenu
          categories={categories}
          selectedIds={filters.categoryIds}
          privacyMode={privacyMode}
          onChange={(categoryIds) => updateFilters({ categoryIds })}
        />
      </FilterField>
    </div>
  )
}

function FilterField({
  label,
  children
}: {
  label: string
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <div className="flex flex-col gap-1.5">
      <span className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">
        {label}
      </span>
      {children}
    </div>
  )
}

function GalleryHeaderControls({
  mode,
  setMode,
  privacyMode,
  setPrivacyMode,
  onInspect,
  inspectorDisabled,
  inspectorOpen
}: {
  mode: GalleryMode
  setMode: (mode: GalleryMode) => void
  privacyMode: boolean
  setPrivacyMode: (enabled: boolean) => void
  onInspect: () => void
  inspectorDisabled: boolean
  inspectorOpen: boolean
}): React.JSX.Element | null {
  const container =
    typeof document === 'undefined' ? null : document.getElementById('naivault-header-right-slot')
  if (!container) return null
  const InspectorToggleIcon = inspectorOpen ? PanelRightCloseIcon : PanelRightOpenIcon
  return createPortal(
    <>
      <ToggleGroup
        type="single"
        value={mode}
        onValueChange={(value) => value && setMode(value as GalleryMode)}
        variant="outline"
        size="sm"
        aria-label="Gallery mode"
        className="h-8"
      >
        <ToggleGroupItem value="grid" aria-label="Grid mode">
          <Grid2X2Icon data-icon="inline-start" />
          Grid
        </ToggleGroupItem>
        <ToggleGroupItem value="gallery" aria-label="Gallery mode">
          <ImageIcon data-icon="inline-start" />
          Gallery
        </ToggleGroupItem>
      </ToggleGroup>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            variant={privacyMode ? 'secondary' : 'ghost'}
            size="icon"
            onClick={() => setPrivacyMode(!privacyMode)}
            aria-pressed={privacyMode}
            aria-label={
              privacyMode ? 'Show private gallery details' : 'Hide private gallery details'
            }
          >
            {privacyMode ? <EyeOffIcon /> : <EyeIcon />}
          </Button>
        </TooltipTrigger>
        <TooltipContent>
          {privacyMode ? 'Show private gallery details' : 'Hide private gallery details'}
        </TooltipContent>
      </Tooltip>
      <div aria-hidden role="separator" className="my-auto h-6 w-px shrink-0 bg-sidebar-border" />
      <Tooltip>
        <TooltipTrigger asChild>
          <span>
            <Button
              variant={inspectorOpen ? 'secondary' : 'ghost'}
              size="sm"
              onClick={onInspect}
              disabled={inspectorDisabled}
              aria-pressed={inspectorOpen}
              aria-label="Inspector"
            >
              <InspectorToggleIcon data-icon="inline-start" />
              Inspector
            </Button>
          </span>
        </TooltipTrigger>
        <TooltipContent>
          {inspectorDisabled ? 'Select an image to inspect' : 'Toggle inspector'}
        </TooltipContent>
      </Tooltip>
    </>,
    container
  )
}

function countActiveFilters(filters: GalleryFilters): number {
  let count = 0
  if (filters.sort !== defaultFilters.sort) count += 1
  if (filters.createdWithin !== defaultFilters.createdWithin) count += 1
  if (filters.categoryMode !== defaultFilters.categoryMode) count += 1
  if (filters.categoryIds.length > 0) count += filters.categoryIds.length
  return count
}

function GalleryActionsMenu({
  selectedCount,
  categories,
  privacyMode,
  onCopy,
  onDelete,
  onAssign,
  canDelete = selectedCount > 0,
  variant
}: {
  selectedCount: number
  categories: Category[]
  privacyMode: boolean
  onCopy: () => void
  onDelete: () => void
  onAssign: (categoryId: string) => void
  canDelete?: boolean
  variant: 'dropdown' | 'context'
}): React.JSX.Element {
  if (variant === 'context') {
    return (
      <ContextMenuContent>
        <ContextMenuLabel>{selectedCount} selected</ContextMenuLabel>
        <ContextMenuGroup>
          <ContextMenuItem onSelect={onCopy} disabled={selectedCount === 0}>
            <CopyIcon />
            Copy full-size image
          </ContextMenuItem>
          <ContextAssignSubmenu
            categories={categories}
            privacyMode={privacyMode}
            disabled={selectedCount === 0 || categories.length === 0}
            onAssign={onAssign}
          />
        </ContextMenuGroup>
        <ContextMenuSeparator />
        <ContextMenuItem onSelect={onDelete} disabled={!canDelete} variant="destructive">
          <Trash2Icon />
          Delete
        </ContextMenuItem>
      </ContextMenuContent>
    )
  }

  return (
    <DropdownMenuContent align="end">
      <DropdownMenuLabel>{selectedCount} selected</DropdownMenuLabel>
      <DropdownMenuGroup>
        <DropdownMenuItem onSelect={onCopy} disabled={selectedCount === 0}>
          <CopyIcon />
          Copy full-size image
        </DropdownMenuItem>
        <DropdownAssignSubmenu
          categories={categories}
          privacyMode={privacyMode}
          disabled={selectedCount === 0 || categories.length === 0}
          onAssign={onAssign}
        />
      </DropdownMenuGroup>
      <DropdownMenuSeparator />
      <DropdownMenuItem onSelect={onDelete} disabled={!canDelete} variant="destructive">
        <Trash2Icon />
        Delete
      </DropdownMenuItem>
    </DropdownMenuContent>
  )
}

function CategoryFilterMenu({
  categories,
  selectedIds,
  onChange,
  privacyMode = false
}: {
  categories: Category[]
  selectedIds: string[]
  onChange: (categoryIds: string[]) => void
  privacyMode?: boolean
}): React.JSX.Element {
  const selected = new Set(selectedIds)

  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="outline" size="sm">
          <TagsIcon data-icon="inline-start" />
          Categories
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="start" className="w-56">
        <DropdownMenuLabel>Selected categories</DropdownMenuLabel>
        <DropdownMenuGroup>
          {categories.length === 0 && <DropdownMenuItem disabled>No categories</DropdownMenuItem>}
          {categories.map((category) => (
            <DropdownMenuCheckboxItem
              key={category.id}
              checked={selected.has(category.id)}
              onCheckedChange={(checked) => {
                const next = new Set(selected)
                if (checked) next.add(category.id)
                else next.delete(category.id)
                onChange([...next])
              }}
              onSelect={(event) => event.preventDefault()}
            >
              <PrivacyText hidden={privacyMode}>{category.title}</PrivacyText>
            </DropdownMenuCheckboxItem>
          ))}
        </DropdownMenuGroup>
        {selectedIds.length > 0 && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuItem onSelect={() => onChange([])}>Clear all</DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

interface ActiveFilter {
  key: string
  label: string
  onRemove: () => void
}

function ActiveFilterBadges({
  filters,
  categories,
  search,
  onClearSearch,
  onPatchFilters,
  onRemoveCategory,
  privacyMode = false
}: {
  filters: GalleryFilters
  categories: Category[]
  search: string
  onClearSearch: () => void
  onPatchFilters: (patch: Partial<GalleryFilters>) => void
  onRemoveCategory: (categoryId: string) => void
  privacyMode?: boolean
}): React.JSX.Element | null {
  const badges: ActiveFilter[] = []
  if (search.trim()) {
    badges.push({ key: 'search', label: `Search: ${search.trim()}`, onRemove: onClearSearch })
  }
  if (filters.sort !== 'newest') {
    badges.push({
      key: `sort:${filters.sort}`,
      label: sortLabel(filters.sort),
      onRemove: () => onPatchFilters({ sort: 'newest' })
    })
  }
  if (filters.createdWithin !== 'any') {
    badges.push({
      key: `time:${filters.createdWithin}`,
      label: createdWithinLabel(filters.createdWithin),
      onRemove: () => onPatchFilters({ createdWithin: 'any' })
    })
  }
  if (filters.categoryMode !== 'any') {
    badges.push({
      key: `mode:${filters.categoryMode}`,
      label: categoryModeLabel(filters.categoryMode),
      onRemove: () => onPatchFilters({ categoryMode: 'any' })
    })
  }
  for (const categoryId of filters.categoryIds) {
    const title = categories.find((category) => category.id === categoryId)?.title ?? categoryId
    badges.push({
      key: `cat:${categoryId}`,
      label: title,
      onRemove: () => onRemoveCategory(categoryId)
    })
  }
  if (badges.length === 0) return null
  return (
    <div className="flex flex-wrap items-center gap-1">
      {badges.map((badge) => (
        <Badge key={badge.key} variant="secondary" className="pl-2 pr-1">
          <PrivacyText hidden={privacyMode && badge.key.startsWith('cat:')}>
            {badge.label}
          </PrivacyText>
          <button
            type="button"
            aria-label={`Remove filter ${badge.label}`}
            className="ml-1 inline-flex size-4 items-center justify-center rounded hover:bg-foreground/10"
            onClick={badge.onRemove}
          >
            <XIcon className="size-3" />
          </button>
        </Badge>
      ))}
    </div>
  )
}

function DropdownAssignSubmenu({
  categories,
  disabled,
  onAssign,
  privacyMode
}: {
  categories: Category[]
  disabled: boolean
  onAssign: (categoryId: string) => void
  privacyMode: boolean
}): React.JSX.Element {
  return (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger disabled={disabled}>
        <TagsIcon />
        Assign category
      </DropdownMenuSubTrigger>
      <DropdownMenuSubContent>
        {categories.map((category) => (
          <DropdownMenuItem key={category.id} onSelect={() => onAssign(category.id)}>
            <PrivacyText hidden={privacyMode}>{category.title}</PrivacyText>
          </DropdownMenuItem>
        ))}
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  )
}

function ContextAssignSubmenu({
  categories,
  disabled,
  onAssign,
  privacyMode
}: {
  categories: Category[]
  disabled: boolean
  onAssign: (categoryId: string) => void
  privacyMode: boolean
}): React.JSX.Element {
  return (
    <ContextMenuSub>
      <ContextMenuSubTrigger disabled={disabled}>
        <TagsIcon />
        Assign category
      </ContextMenuSubTrigger>
      <ContextMenuSubContent>
        {categories.map((category) => (
          <ContextMenuItem key={category.id} onSelect={() => onAssign(category.id)}>
            <PrivacyText hidden={privacyMode}>{category.title}</PrivacyText>
          </ContextMenuItem>
        ))}
      </ContextMenuSubContent>
    </ContextMenuSub>
  )
}

function VirtualThumbnailGrid({
  items,
  selectedIds,
  onItemClick,
  onItemContextMenu,
  onColumnCountChange,
  loading,
  hasMore,
  onLoadMore,
  privacyMode,
  contextMenu
}: {
  items: Thumbnail[]
  selectedIds: Set<string>
  onItemClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
  onItemContextMenu: (item: Thumbnail) => void
  onColumnCountChange: (count: number) => void
  loading: boolean
  hasMore: boolean
  onLoadMore: () => void
  privacyMode: boolean
  contextMenu: React.JSX.Element
}): React.JSX.Element {
  const parentRef = useRef<HTMLDivElement | null>(null)
  const lastColumnCountRef = useRef(4)
  const [gridMetrics, setGridMetrics] = useState({
    columnCount: 4,
    rowHeight: GRID_ROW_HEIGHT
  })
  const { columnCount, rowHeight } = gridMetrics
  const rowCount = Math.ceil(items.length / columnCount)

  const requestMoreIfNearEnd = useCallback((): void => {
    const element = parentRef.current
    if (!element || loading || !hasMore) return
    const remaining = element.scrollHeight - element.scrollTop - element.clientHeight
    if (remaining <= rowHeight * 4) onLoadMore()
  }, [hasMore, loading, onLoadMore, rowHeight])

  useEffect(() => {
    const element = parentRef.current
    if (!element) return

    let timer: number | null = null
    const updateColumns = (): void => {
      const width = element.clientWidth || 960
      const nextColumnCount = estimateGridColumnCount(width)
      const nextRowHeight = estimateGridRowHeight()
      setGridMetrics((current) =>
        current.columnCount === nextColumnCount && current.rowHeight === nextRowHeight
          ? current
          : {
              columnCount: nextColumnCount,
              rowHeight: nextRowHeight
            }
      )
      if (lastColumnCountRef.current !== nextColumnCount) {
        lastColumnCountRef.current = nextColumnCount
        onColumnCountChange(nextColumnCount)
      }
    }
    const scheduleUpdate = (): void => {
      if (timer !== null) window.clearTimeout(timer)
      timer = window.setTimeout(() => {
        timer = null
        updateColumns()
      }, GRID_RESIZE_SETTLE_MS)
    }

    updateColumns()
    const observer = new ResizeObserver(scheduleUpdate)
    observer.observe(element)
    return () => {
      if (timer !== null) window.clearTimeout(timer)
      observer.disconnect()
    }
  }, [onColumnCountChange])

  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual returns imperative instance methods that React Compiler cannot memoize.
  const rowVirtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => parentRef.current,
    estimateSize: () => rowHeight,
    observeElementRect: (instance, callback) => {
      const element = instance.scrollElement
      if (!element) return undefined
      let timer: number | null = null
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
          width: widthBucket * (GRID_TILE_WIDTH + GRID_GAP),
          height
        })
      }
      const scheduleMeasure = (): void => {
        if (timer !== null) window.clearTimeout(timer)
        timer = window.setTimeout(() => {
          timer = null
          measure()
        }, GRID_RESIZE_SETTLE_MS)
      }
      measure()
      const observer = new ResizeObserver(scheduleMeasure)
      observer.observe(element)
      return () => {
        if (timer !== null) window.clearTimeout(timer)
        observer.disconnect()
      }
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
    initialRect: { width: 960, height: 720 }
  })

  useEffect(() => {
    requestMoreIfNearEnd()
  }, [items.length, requestMoreIfNearEnd])

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          ref={parentRef}
          role="grid"
          aria-label="Virtualized thumbnail grid"
          className="min-h-0 flex-1 overflow-auto rounded-lg border bg-background"
          data-testid="virtual-thumbnail-grid"
          onScroll={requestMoreIfNearEnd}
        >
          <div
            className="relative"
            style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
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
                  className="absolute left-0 top-0 grid w-full gap-3 p-3"
                  style={{
                    gridTemplateColumns: `repeat(${columnCount}, ${GRID_TILE_WIDTH}px)`,
                    height: `${rowHeight}px`,
                    justifyContent: 'center',
                    transform: `translateY(${virtualRow.start}px)`
                  }}
                  data-testid="virtual-grid-row"
                >
                  {rowItems.map((item) => (
                    <ThumbnailTile
                      key={item.imageId}
                      item={item}
                      selected={selectedIds.has(item.imageId)}
                      onClick={onItemClick}
                      onContextMenu={onItemContextMenu}
                      width={GRID_TILE_WIDTH}
                      height={GRID_TILE_HEIGHT}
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
}

function ThumbnailTile({
  item,
  selected,
  onClick,
  onContextMenu,
  width,
  height,
  privacyMode
}: {
  item: Thumbnail
  selected: boolean
  onClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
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
        'group flex min-w-0 flex-col gap-2 rounded-lg border bg-card p-2 text-left text-card-foreground transition hover:bg-accent focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-ring/50',
        selected && 'border-primary ring-2 ring-ring/40'
      )}
      onClick={(event) => onClick(event, item)}
      onContextMenu={() => onContextMenu(item)}
      style={{ width, height }}
      data-testid="thumbnail-tile"
    >
      <span className="relative aspect-square w-full overflow-hidden rounded-md bg-muted">
        <img
          src={thumbnailObjectUrls.get(thumbnailUrlKey(item), item.thumbnail, item.mimeType)}
          alt=""
          className={cn('size-full object-cover', privacyMode && PRIVATE_THUMBNAIL_IMAGE_CLASS)}
          loading="lazy"
          decoding="async"
          fetchPriority="low"
          draggable={false}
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
}

function FullImageGallery({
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
  privacyMode
}: {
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
  privacyMode: boolean
}): React.JSX.Element {
  const fullImageMatchesSelection = status === 'ready' && fullImageSource?.imageId === item.imageId
  const [displayStack, setDisplayStack] = useState<{
    current: FullImageSource | null
    previous: FullImageSource | null
  }>({ current: null, previous: null })
  const [frontReadyImageId, setFrontReadyImageId] = useState<string | null>(null)

  useEffect(() => {
    if (!fullImageMatchesSelection || !fullImageSource) return
    setDisplayStack((stack) => {
      if (stack.current?.imageId === fullImageSource.imageId) return stack
      setFrontReadyImageId(null)
      return {
        current: fullImageSource,
        previous: stack.current
      }
    })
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
      <div className="relative flex min-h-0 items-center justify-center overflow-hidden rounded-lg border bg-muted/40">
        <Button
          variant="outline"
          size="icon"
          className="absolute left-3 z-20"
          onClick={onPrevious}
          aria-label="Previous image"
        >
          <ChevronLeftIcon />
        </Button>
        {showThumbnailFallback && (
          <img
            src={thumbnailObjectUrls.get(thumbnailUrlKey(item), item.thumbnail, item.mimeType)}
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
          <div className="absolute inset-0 z-10 flex items-center justify-center bg-background/10">
            <Loader2Icon
              className="size-8 animate-spin text-muted-foreground drop-shadow-sm"
              aria-label="Loading full image"
            />
          </div>
        )}
        {privacyMode && <PrivacyImageNoise className="z-10 rounded-lg" />}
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
        >
          <ChevronRightIcon />
        </Button>
      </div>
      <GalleryStrip
        items={items}
        selectedIds={selectedIds}
        onSelect={onSelect}
        onHover={onHover}
        privacyMode={privacyMode}
      />
    </div>
  )
}

function GalleryStrip({
  items,
  selectedIds,
  onSelect,
  onHover,
  privacyMode
}: {
  items: Thumbnail[]
  selectedIds: Set<string>
  onSelect: (item: Thumbnail) => void
  onHover: (item: Thumbnail) => void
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

  return (
    <div
      ref={parentRef}
      className="overflow-x-auto rounded-lg border p-3"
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
            >
              <img
                src={thumbnailObjectUrls.get(
                  thumbnailUrlKey(stripItem),
                  stripItem.thumbnail,
                  stripItem.mimeType
                )}
                alt=""
                className={cn(
                  'size-full object-cover',
                  privacyMode && PRIVATE_THUMBNAIL_IMAGE_CLASS
                )}
                loading="lazy"
                decoding="async"
                fetchPriority="low"
                draggable={false}
              />
              {privacyMode && <PrivacyImageNoise />}
            </button>
          )
        })}
      </div>
    </div>
  )
}

function GalleryLoading(): React.JSX.Element {
  return (
    <div className="grid flex-1 grid-cols-2 gap-3 rounded-lg border p-3 md:grid-cols-4">
      {Array.from({ length: 8 }).map((_, index) => (
        <div key={index} className="flex flex-col gap-2">
          <Skeleton className="aspect-square rounded-md" aria-label="Loading thumbnails" />
          <Skeleton className="h-4 w-3/4" />
          <Skeleton className="h-3 w-1/2" />
        </div>
      ))}
    </div>
  )
}

function PrivacyImageNoise({ className }: { className?: string }): React.JSX.Element {
  return (
    <span
      aria-hidden
      className={cn(
        'pointer-events-none absolute inset-0 bg-background/25 opacity-95 mix-blend-overlay backdrop-blur-[2px]',
        '[background-image:radial-gradient(circle_at_15%_20%,rgba(255,255,255,0.36)_0_1px,transparent_1.3px),radial-gradient(circle_at_70%_65%,rgba(0,0,0,0.28)_0_1px,transparent_1.4px),linear-gradient(135deg,rgba(255,255,255,0.16),rgba(0,0,0,0.18))]',
        '[background-size:7px_7px,11px_11px,100%_100%]',
        className
      )}
    />
  )
}

function InspectorPanel({
  sessionId,
  item,
  categories,
  privacyMode,
  onClose,
  onAssigned,
  metadataCache
}: {
  sessionId: string
  item: Thumbnail | null
  categories: Category[]
  privacyMode: boolean
  onClose: () => void
  onAssigned: () => Promise<void>
  metadataCache: Map<string, NovelAIMetadata | null>
}): React.JSX.Element {
  const [metadata, setMetadata] = useState<NovelAIMetadata | null>(null)
  const [metadataStatus, setMetadataStatus] = useState<'idle' | 'loading' | 'ready' | 'error'>(
    'idle'
  )
  const [assigningCategoryId, setAssigningCategoryId] = useState<string | null>(null)

  useEffect(() => {
    if (!item) {
      setMetadata(null)
      setMetadataStatus('idle')
      return
    }
    if (metadataCache.has(item.imageId)) {
      setMetadata(metadataCache.get(item.imageId) ?? null)
      setMetadataStatus('ready')
      return
    }
    let cancelled = false
    setMetadataStatus('loading')
    window.naivault
      .loadImageMetadata({ sessionId, imageId: item.imageId })
      .then((nextMetadata) => {
        if (cancelled) return
        metadataCache.set(item.imageId, nextMetadata)
        setMetadata(nextMetadata)
        setMetadataStatus('ready')
      })
      .catch(() => {
        if (cancelled) return
        setMetadata(null)
        setMetadataStatus('error')
      })
    return () => {
      cancelled = true
    }
  }, [item, metadataCache, sessionId])

  const captionFallback = useMemo(
    () => (item ? captionsToMetadata(item) : null),
    [item]
  )
  const displayMetadata = metadata ?? captionFallback
  const showLoadingSkeleton = metadataStatus === 'loading' && !displayMetadata
  const showEmptyState = metadataStatus !== 'loading' && !displayMetadata

  const assigned = new Set(item?.categories.map((category) => category.id) ?? [])
  const availableCategories = categories.filter((category) => !assigned.has(category.id))

  const assignSingle = async (categoryId: string): Promise<void> => {
    if (!item) return
    setAssigningCategoryId(categoryId)
    try {
      await window.naivault.assignCategory({
        sessionId,
        imageId: item.imageId,
        categoryId
      })
      const category = categories.find((candidate) => candidate.id === categoryId)
      if (category) assignCachedCategory(sessionId, [item.imageId], category)
      await onAssigned()
    } finally {
      setAssigningCategoryId(null)
    }
  }

  return (
    <aside
      className="flex h-full min-h-0 min-w-0 flex-col overflow-y-auto border-l border-sidebar-border bg-sidebar pb-2 text-sidebar-foreground"
      aria-label="Inspector"
    >
      <header className="sticky top-0 z-10 flex min-w-0 items-center justify-between gap-2 border-b border-sidebar-border bg-sidebar p-2">
        <div className="flex min-w-0 flex-col gap-0.5">
          <h2 className="text-sm font-medium leading-tight">Inspector</h2>
        </div>
        <Button variant="ghost" size="icon" aria-label="Close inspector" onClick={onClose}>
          <XIcon />
        </Button>
      </header>

      {!item && (
        <Empty className="min-h-40 flex-1 border-0">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <InfoIcon />
            </EmptyMedia>
            <EmptyTitle>No selection</EmptyTitle>
            <EmptyDescription>Select an image in the gallery to inspect details.</EmptyDescription>
          </EmptyHeader>
        </Empty>
      )}
      {item && privacyMode && (
        <div className="flex flex-1 items-center justify-center px-4 text-center text-sm text-sidebar-foreground/70">
          Inspector details are hidden.
        </div>
      )}
      {item && !privacyMode && (
        <div className="flex flex-col gap-2">
          <InspectorCard title="Created">
            <p className="text-sm">{formatDate(item.createdAt)}</p>
            <p className="text-xs text-sidebar-foreground/70">{relativeTime(item.createdAt)}</p>
          </InspectorCard>
          <InspectorCard title="Categories">
            <div className="flex flex-wrap gap-1">
              {item.categories.length === 0 && <Badge variant="outline">Uncategorized</Badge>}
              {item.categories.map((category) => (
                <Badge key={category.id} variant="secondary">
                  <span className="select-text">{category.title}</span>
                </Badge>
              ))}
            </div>
            <Separator className="my-2 bg-sidebar-border" />
            <p className="text-xs font-medium text-sidebar-foreground/70">Assign</p>
            {availableCategories.length === 0 ? (
              <p className="text-xs text-sidebar-foreground/70">All categories are assigned.</p>
            ) : (
              <div className="flex flex-col gap-1">
                {availableCategories.map((category) => {
                  const busy = assigningCategoryId === category.id
                  return (
                    <Button
                      key={category.id}
                      variant="ghost"
                      size="sm"
                      className="justify-start"
                      disabled={Boolean(assigningCategoryId)}
                      onClick={() => void assignSingle(category.id)}
                    >
                      {busy ? (
                        <Loader2Icon className="animate-spin" data-icon="inline-start" />
                      ) : (
                        <PlusIcon data-icon="inline-start" />
                      )}
                      {category.title}
                    </Button>
                  )
                })}
              </div>
            )}
          </InspectorCard>
          <InspectorCard title="NovelAI Metadata">
            {showLoadingSkeleton && <Skeleton className="h-20 rounded-md" />}
            {metadataStatus === 'error' && !displayMetadata && (
              <p className="text-sm text-sidebar-foreground/70">Metadata could not be loaded.</p>
            )}
            {showEmptyState && (
              <p className="text-sm text-sidebar-foreground/70">No prompt metadata is available.</p>
            )}
            {displayMetadata && (
              <div className="flex flex-col gap-3">
                <MetadataBlock label="Prompt" value={displayMetadata.prompt} />
                <MetadataBlock
                  label="Undesired content"
                  value={
                    displayMetadata.undesiredContent ??
                    displayMetadata.negativePrompt ??
                    displayMetadata.uc
                  }
                />
                {displayMetadata.characterPrompts &&
                  displayMetadata.characterPrompts.length > 0 && (
                    <div className="flex flex-col gap-2">
                      <p className="text-xs font-medium text-sidebar-foreground/70">Characters</p>
                      {displayMetadata.characterPrompts.map((character) => (
                        <div
                          key={character.index}
                          className="flex flex-col gap-1 rounded-md border border-sidebar-border bg-sidebar/60 p-2"
                        >
                          <p className="text-xs font-medium">Character {character.index + 1}</p>
                          <MetadataBlock label="Tags" value={character.prompt} />
                          <MetadataBlock
                            label="Undesired content"
                            value={character.undesiredContent}
                          />
                        </div>
                      ))}
                    </div>
                  )}
                <div className="grid grid-cols-2 gap-2 text-xs">
                  <MetadataValue label="Seed" value={displayMetadata.seed} />
                  <MetadataValue label="Steps" value={displayMetadata.steps} />
                  <MetadataValue label="Width" value={displayMetadata.width ?? item.width} />
                  <MetadataValue label="Height" value={displayMetadata.height ?? item.height} />
                  <MetadataValue label="Sampler" value={displayMetadata.sampler} />
                  <MetadataValue
                    label="CFG scale"
                    value={displayMetadata.cfgScale ?? displayMetadata.scale}
                  />
                </div>
              </div>
            )}
          </InspectorCard>
        </div>
      )}
    </aside>
  )
}

function InspectorCard({
  title,
  children
}: {
  title: string
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <section className="relative w-full min-w-0 px-2 py-2">
      <Card className="min-w-0 gap-0 overflow-hidden border-sidebar-border bg-sidebar-accent/35 py-2 text-sidebar-foreground shadow-none">
        <CardHeader className="px-2 pb-1">
          <CardTitle className="text-xs font-medium text-sidebar-foreground/70">{title}</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-2 px-2 pt-0">{children}</CardContent>
      </Card>
    </section>
  )
}

function captionsToMetadata(item: Thumbnail): NovelAIMetadata | null {
  if (item.captions.length === 0) return null
  const join = (type: string): string | undefined => {
    const matches = item.captions
      .filter((caption) => caption.type === type)
      .map((caption) => caption.text)
    return matches.length > 0 ? matches.join(', ') : undefined
  }
  const prompt = join('generic')
  const undesiredContent = join('undesired')
  const charaPrompt = join('chara')
  const charaUndesired = join('chara_undesired')
  const characterPrompts =
    charaPrompt !== undefined || charaUndesired !== undefined
      ? [{ index: 0, prompt: charaPrompt, undesiredContent: charaUndesired }]
      : undefined
  if (!prompt && !undesiredContent && !characterPrompts) return null
  return {
    prompt,
    undesiredContent,
    characterPrompts,
    extra: {}
  }
}

function MetadataBlock({ label, value }: { label: string; value?: string }): React.JSX.Element {
  return (
    <div className="flex flex-col gap-1">
      <p className="text-xs font-medium text-sidebar-foreground/70">{label}</p>
      <p className="max-h-32 select-text overflow-auto whitespace-pre-wrap break-words rounded-md border border-sidebar-border bg-sidebar p-2 text-xs">
        {value?.trim() || 'Empty'}
      </p>
    </div>
  )
}

function MetadataValue({
  label,
  value
}: {
  label: string
  value: string | number | undefined
}): React.JSX.Element {
  return (
    <div className="flex flex-col gap-0.5">
      <span className="text-[10px] font-medium uppercase tracking-wide text-sidebar-foreground/70">
        {label}
      </span>
      <span className="select-text truncate text-xs">
        {value !== undefined && value !== null && value !== '' ? String(value) : '—'}
      </span>
    </div>
  )
}

function applyGalleryFilters(
  items: Thumbnail[],
  filters: GalleryFilters,
  query: string,
  categoryId?: string,
  tagFilter?: { type: string; text: string }
): Thumbnail[] {
  const minimumCreatedAt = createdWithinCutoff(filters.createdWithin)
  const selectedCategoryIds = new Set(filters.categoryIds)
  const filtered = items.filter((item) => {
    if (categoryId && !item.categories.some((category) => category.id === categoryId)) return false
    if (query && !thumbnailMatches(item, query)) return false
    if (
      tagFilter &&
      !item.captions.some(
        (caption) =>
          caption.type === tagFilter.type &&
          caption.text.trim().toLowerCase() === tagFilter.text.trim().toLowerCase()
      )
    ) {
      return false
    }
    if (minimumCreatedAt && new Date(item.createdAt).getTime() < minimumCreatedAt) return false
    const itemCategoryIds = new Set(item.categories.map((category) => category.id))
    if (filters.categoryMode === 'categorized' && item.categories.length === 0) return false
    if (filters.categoryMode === 'uncategorized' && item.categories.length > 0) return false
    if (
      filters.categoryMode === 'selected_any' &&
      !filters.categoryIds.some((categoryId) => itemCategoryIds.has(categoryId))
    ) {
      return false
    }
    if (
      filters.categoryMode === 'selected_all' &&
      (filters.categoryIds.length === 0 ||
        ![...selectedCategoryIds].every((categoryId) => itemCategoryIds.has(categoryId)))
    ) {
      return false
    }
    return true
  })

  return [...filtered].sort((a, b) => compareThumbnails(a, b, filters.sort))
}

function galleryRequestFilters(
  filters: GalleryFilters,
  query: string,
  tagFilter?: { type: string; text: string }
): Partial<GalleryFilters> | undefined {
  if (!query && !tagFilter && !hasActiveFilters(filters)) return undefined
  return {
    sort: filters.sort,
    createdWithin: filters.createdWithin,
    categoryMode: filters.categoryMode,
    categoryIds: filters.categoryIds,
    search: query || undefined,
    captionType: tagFilter?.type,
    captionText: tagFilter?.text
  }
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

function hasActiveFilters(filters: GalleryFilters): boolean {
  return (
    filters.sort !== defaultFilters.sort ||
    filters.createdWithin !== defaultFilters.createdWithin ||
    filters.categoryMode !== defaultFilters.categoryMode ||
    filters.categoryIds.length > 0
  )
}

function sortLabel(sort: GalleryFilters['sort']): string {
  if (sort === 'oldest') return 'Oldest first'
  if (sort === 'caption_asc') return 'Caption A-Z'
  if (sort === 'caption_desc') return 'Caption Z-A'
  return 'Newest first'
}

function createdWithinLabel(createdWithin: GalleryFilters['createdWithin']): string {
  if (createdWithin === '24h') return 'Last 24 hours'
  if (createdWithin === '7d') return 'Last 7 days'
  if (createdWithin === '30d') return 'Last 30 days'
  if (createdWithin === '365d') return 'Last 365 days'
  return 'Any time'
}

function categoryModeLabel(categoryMode: GalleryFilters['categoryMode']): string {
  if (categoryMode === 'categorized') return 'Categorized only'
  if (categoryMode === 'uncategorized') return 'Uncategorized only'
  if (categoryMode === 'selected_any') return 'In selected any'
  if (categoryMode === 'selected_all') return 'In selected all'
  return 'Any category'
}

function selectionRange(items: Thumbnail[], anchorId: string, imageId: string): Set<string> {
  const anchorIndex = items.findIndex((item) => item.imageId === anchorId)
  const nextIndex = items.findIndex((item) => item.imageId === imageId)
  if (anchorIndex < 0 || nextIndex < 0) return new Set([imageId])
  const [start, end] = anchorIndex < nextIndex ? [anchorIndex, nextIndex] : [nextIndex, anchorIndex]
  return new Set(items.slice(start, end + 1).map((item) => item.imageId))
}

function thumbnailMatches(item: Thumbnail, query: string): boolean {
  return (
    item.imageId.toLowerCase().includes(query) ||
    item.categories.some((category) => category.title.toLowerCase().includes(query)) ||
    item.captions.some((caption) => caption.text.toLowerCase().includes(query))
  )
}

function thumbnailLabel(item: Thumbnail): string {
  return primaryCaption(item) ?? `Image ${item.imageId}`
}

function primaryCaption(item: Thumbnail): string | null {
  return item.captions.at(0)?.text ?? null
}

function estimateGridColumnCount(containerWidth: number): number {
  const availableWidth = Math.max(1, containerWidth) - GRID_PADDING * 2
  return Math.max(1, Math.floor((availableWidth + GRID_GAP) / (GRID_TILE_WIDTH + GRID_GAP)))
}

function estimateGridRowHeight(): number {
  return GRID_ROW_HEIGHT
}

function bytesToDataUrl(bytes: Uint8Array, mimeType: string): string {
  const CHUNK = 8192
  let binary = ''
  for (let index = 0; index < bytes.length; index += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(index, index + CHUNK))
  }
  return `data:${mimeType};base64,${window.btoa(binary)}`
}

function thumbnailUrlKey(item: Thumbnail): string {
  return `${item.imageId}:${item.thumbnail.byteLength}:${item.createdAt}`
}

class BinaryObjectUrlCache {
  private entries = new Map<string, { url: string; bytes: number }>()
  private totalBytes = 0

  constructor(
    private readonly maxEntries: number,
    private readonly maxBytes: number
  ) {}

  get(key: string, bytes: Uint8Array, mimeType: string): string {
    const cached = this.entries.get(key)
    if (cached) {
      this.entries.delete(key)
      this.entries.set(key, cached)
      return cached.url
    }

    if (typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function') {
      return bytesToDataUrl(bytes, mimeType)
    }

    const url = URL.createObjectURL(new Blob([toBlobPart(bytes)], { type: mimeType }))
    const cost = Math.max(1, bytes.byteLength)
    this.entries.set(key, { url, bytes: cost })
    this.totalBytes += cost
    this.evict()
    return url
  }

  private evict(): void {
    while (
      this.entries.size > this.maxEntries ||
      (this.totalBytes > this.maxBytes && this.entries.size > 1)
    ) {
      const oldest = this.entries.entries().next().value as
        | [string, { url: string; bytes: number }]
        | undefined
      if (!oldest) return
      const [key, entry] = oldest
      this.entries.delete(key)
      this.totalBytes -= entry.bytes
      URL.revokeObjectURL(entry.url)
    }
  }
}

function toBlobPart(bytes: Uint8Array): BlobPart {
  if (bytes.buffer instanceof ArrayBuffer) {
    return new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  }
  return bytes.slice()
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
    let rejectPromise: (error: unknown) => void = () => undefined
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
      const oldest = this.entries.keys().next().value as string | undefined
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
  reject: (error: unknown) => void
}

function priorityRank(priority: FullImageLoadPriority): number {
  return priority === 'primary' ? 1 : 0
}

const thumbnailObjectUrls = new BinaryObjectUrlCache(
  THUMBNAIL_OBJECT_URL_LIMIT,
  THUMBNAIL_OBJECT_URL_BYTES
)

function fullImageSourceUrl(sessionId: string, item: Thumbnail): string {
  const url = new URL('naivault-image://full')
  url.searchParams.set('sessionId', sessionId)
  url.searchParams.set('imageId', item.imageId)
  url.searchParams.set('v', `${item.createdAt}:${item.thumbnail.byteLength}`)
  return url.toString()
}

async function loadFullImageSource(sessionId: string, item: Thumbnail): Promise<FullImageSource> {
  const source = { imageId: item.imageId, src: fullImageSourceUrl(sessionId, item) }
  await decodeImageSource(source.src)
  return source
}

function decodeImageSource(src: string): Promise<void> {
  if (typeof Image === 'undefined') return Promise.resolve()
  const image = new Image()
  image.decoding = 'async'
  if (typeof image.decode === 'function') {
    image.src = src
    return image.decode()
  }
  return new Promise((resolve, reject) => {
    image.onload = () => resolve()
    image.onerror = () => reject(new Error('full image failed to load'))
    image.src = src
  })
}

function formatDate(value: string): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return value
  return new Intl.DateTimeFormat(undefined, {
    dateStyle: 'medium',
    timeStyle: 'short'
  }).format(date)
}

function relativeTime(value: string): string {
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
  const formatter = new Intl.RelativeTimeFormat(undefined, { numeric: 'auto' })
  for (const [unit, amount] of divisions) {
    if (Math.abs(seconds) >= amount || unit === 'second') {
      return formatter.format(Math.round(seconds / amount), unit)
    }
  }
  return formatter.format(0, 'second')
}
