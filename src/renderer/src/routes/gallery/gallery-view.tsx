/* eslint-disable react-hooks/set-state-in-effect */
import { ImageIcon, SearchIcon } from 'lucide-react'
import {
  KeyboardEvent,
  MouseEvent,
  PointerEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import { toast } from 'sonner'
import type { NovelAIMetadata, Thumbnail } from '../../../../shared'
import { shouldIgnoreAppShortcutTarget } from '../../lib/keyboard-shortcuts'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import { cn } from '../../lib/utils'
import {
  assignCachedCategory,
  configureGallerySession,
  defaultGalleryFilters,
  ensureGalleryCache,
  GALLERY_CONFIG,
  loadNextGalleryCachePage,
  pauseGalleryCacheHydration,
  setGalleryFilters,
  setGallerySearch,
  removeCachedThumbnails,
  useGalleryCache,
  useGalleryFilters,
  useGallerySearch,
  useGalleryThumbnailById,
  useVisibleGalleryImageIds
} from '../../stores/gallery-cache'
import { usePrivacyMode } from '../../stores/privacy-mode'
import { ensureTagsCache } from '../../stores/tags-cache'
import type {
  Direction,
  FullImageLoadPriority,
  FullImageSource,
  FullImageStatus,
  GalleryMode,
  GalleryViewProps
} from './types'
import {
  BoundedFullImageSourceCache,
  hasActiveFilters,
  loadFullImageSource,
  selectionRange
} from './utils'
import {
  GalleryActionsMenu,
  GalleryHeaderControls,
  GalleryToolbar,
  ThumbnailHydrationStatus
} from './gallery-toolbar'
import { FullImageGallery, GalleryLoading, VirtualThumbnailGrid } from './gallery-viewer'
import { InspectorPanel } from './inspector-panel'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle
} from '../../components/ui/alert-dialog'
import { Button } from '../../components/ui/button'
import { UiSlot } from '../../components/ui-slots'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'

const THUMBNAIL_HYDRATE_PAGE_SIZE = 1000
const FULL_IMAGE_CACHE_LIMIT = 8
const INSPECTOR_DEFAULT_WIDTH = 256
const INSPECTOR_MIN_WIDTH = 256
const INSPECTOR_MAX_RATIO = 0.7
const INSPECTOR_HANDLE_WIDTH = 8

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
  initialFilters,
  className
}: GalleryViewProps): React.JSX.Element {
  const filters = useGalleryFilters()
  const search = useGallerySearch()
  const setFilters = setGalleryFilters
  const setSearch = setGallerySearch
  const visibleImageIds = useVisibleGalleryImageIds()
  const thumbnailById = useGalleryThumbnailById()
  const thumbnailRequest = useMemo(
    () => ({
      sessionId,
      limit: THUMBNAIL_HYDRATE_PAGE_SIZE,
      imageIds
    }),
    [imageIds, sessionId]
  )
  const thumbnailCache = useGalleryCache(sessionId)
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
    () =>
      visibleImageIds.flatMap((imageId) => {
        const item = thumbnailById.get(imageId)
        return item ? [item] : []
      }),
    [thumbnailById, visibleImageIds]
  )
  const visibleIndexById = useMemo(() => {
    const indexById = new Map<string, number>()
    for (let index = 0; index < visibleImageIds.length; index += 1) {
      indexById.set(visibleImageIds[index], index)
    }
    return indexById
  }, [visibleImageIds])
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
  const hasSearch =
    search.trim().length > 0 || hasActiveFilters(filters) || Boolean(categoryId || tagFilter)
  const visibleTotal = thumbnailCache.complete
    ? visibleItems.length
    : Math.max(visibleItems.length, thumbnailCache.total ?? items.length)

  useEffect(() => {
    visibleItemsRef.current = visibleItems
  }, [visibleItems])

  useEffect(() => {
    primarySelectionIndexRef.current = primarySelectionIndex
  }, [primarySelectionIndex])

  useLayoutEffect(() => {
    configureGallerySession(sessionId, {
      categoryId,
      imageIds,
      tagFilter,
      initialFilters
    })
    // Route props are often inline objects; depend on their stable fields instead.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    categoryId,
    imageIds,
    initialFilters?.categoryIds,
    initialFilters?.categoryMode,
    initialFilters?.createdWithin,
    initialFilters?.sort,
    sessionId,
    tagFilter?.text,
    tagFilter?.type
  ])

  useEffect(() => {
    void ensureGalleryCache(sessionId, {
      force: reloadKey > 0,
      request: thumbnailRequest
    })
    void ensureTagsCache(sessionId)
  }, [reloadKey, sessionId, thumbnailRequest])

  useEffect(() => {
    if (visibleItems.length > 0) return
    if (items.length === 0) return
    if (thumbnailCache.loading || thumbnailCache.complete) return
    void loadNextGalleryCachePage(sessionId, thumbnailRequest)
  }, [
    items.length,
    sessionId,
    thumbnailCache.complete,
    thumbnailCache.loading,
    thumbnailRequest,
    visibleItems.length
  ])

  useEffect(() => {
    setSelectedIds(new Set())
    setAnchorId(null)
    primarySelectionIndexRef.current = -1
    setFullImageSource(null)
    setFullImageStatus('idle')
    fullImageCache.clear()
    metadataCache.clear()
  }, [fullImageCache, metadataCache, sessionId, categoryId, tagFilter?.text, tagFilter?.type])

  useEffect(() => {
    setSelectedIds((current) => {
      const next = new Set([...current].filter((id) => thumbnailById.has(id)))
      return next.size === current.size ? current : next
    })
  }, [thumbnailById])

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
    return pauseGalleryCacheHydration(sessionId)
  }, [mode, sessionId])

  // Load the selected full image. Keep full-image reads demand-driven; external HDD vaults are
  // noticeably slower when adjacent images are decoded speculatively.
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
      for (let offset = 1; offset <= GALLERY_CONFIG.PREFETCH_WINDOW; offset += 1) {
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
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        setFullImageError(errorMessage(loadError as CaughtError))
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

  const clearSelection = useCallback((): void => {
    setSelectedIds((current) => {
      if (current.size === 0) return current
      return new Set()
    })
    setAnchorId(null)
    primarySelectionIndexRef.current = -1
  }, [])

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
    const results = await Promise.allSettled(
      ids.map(async (imageId) => ({
        imageId,
        response: await window.naivault.deleteImage({
          sessionId,
          imageId
        })
      }))
    )
    const deletedIds = results.flatMap((result) =>
      result.status === 'fulfilled' && result.value.response.deleted ? [result.value.imageId] : []
    )
    const failedCount = ids.length - deletedIds.length

    if (deletedIds.length > 0) {
      toast.success(
        deletedIds.length === 1 ? 'Deleted image' : `Deleted ${deletedIds.length} images`
      )
      removeCachedThumbnails(sessionId, deletedIds)
      setSelectedIds((current) => {
        const next = new Set(current)
        for (const imageId of deletedIds) next.delete(imageId)
        return next
      })
      if (anchorId && deletedIds.includes(anchorId)) setAnchorId(null)
      primarySelectionIndexRef.current = -1
      await onCategoriesChanged?.()
    }
    if (failedCount > 0) {
      const firstFailure = results.find((result) => result.status === 'rejected')
      // SAFETY: allSettled rejection reasons here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(
        firstFailure?.status === 'rejected'
          ? errorMessage(firstFailure.reason as CaughtError)
          : `${failedCount} image${failedCount === 1 ? '' : 's'} could not be deleted`
      )
    }
  }, [anchorId, onCategoriesChanged, selectedIds, sessionId])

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
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(copyError as CaughtError))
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
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        toast.error(errorMessage(assignError as CaughtError))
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
      if (shouldIgnoreAppShortcutTarget(event.target)) return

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
        clearSelection()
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
      clearSelection,
      moveSelection,
      moveSelectionByRow,
      requestDelete,
      selectedIds.size,
      visibleItems
    ]
  )

  const handleGalleryHoverPrefetch = useCallback(
    (item: Thumbnail): void => {
      if (GALLERY_CONFIG.PREFETCH_WINDOW === 0) return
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
      }, 120)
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
      const wrapper = inspectorWrapperRef.current
      if (!wrapper) return

      const wrapperBounds = wrapper.getBoundingClientRect()
      const containerWidth =
        wrapper.parentElement?.getBoundingClientRect().width ?? wrapperBounds.width
      const maxWidth = Math.max(INSPECTOR_MIN_WIDTH, containerWidth * INSPECTOR_MAX_RATIO)
      let nextWidth = inspectorWidth

      const updateWidth = (clientX: number): void => {
        nextWidth = Math.min(maxWidth, Math.max(INSPECTOR_MIN_WIDTH, wrapperBounds.right - clientX))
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
    [inspectorWidth]
  )

  const handleLoadMore = useCallback((): void => {
    void loadNextGalleryCachePage(sessionId, thumbnailRequest)
  }, [sessionId, thumbnailRequest])

  const handlePrevious = useCallback((): void => {
    moveSelection(-1)
  }, [moveSelection])

  const handleNext = useCallback((): void => {
    moveSelection(1)
  }, [moveSelection])

  const handleCopySelection = useCallback((): void => {
    void copySelection()
  }, [copySelection])

  const handleAssignSelection = useCallback(
    (nextCategoryId: string): void => {
      void assignSelection(nextCategoryId)
    },
    [assignSelection]
  )

  const actionsMenu = useMemo((): React.JSX.Element => {
    return (
      <GalleryActionsMenu
        selectedCount={selectedIds.size}
        categories={categories}
        privacyMode={privacyMode}
        onCopy={handleCopySelection}
        onDelete={requestDelete}
        onAssign={handleAssignSelection}
        variant="context"
      />
    )
  }, [
    selectedIds.size,
    categories,
    privacyMode,
    handleCopySelection,
    requestDelete,
    handleAssignSelection
  ])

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
        onCopy={handleCopySelection}
        onDelete={requestDelete}
        onAssign={handleAssignSelection}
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
                void ensureGalleryCache(sessionId, {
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
      {items.length > 0 && visibleItems.length === 0 && thumbnailCache.complete && (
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
                setFilters(defaultGalleryFilters)
              }}
            >
              Clear filters
            </Button>
          </EmptyContent>
        </Empty>
      )}
      {visibleItems.length > 0 && mode === 'grid' && (
        <VirtualThumbnailGrid
          sessionId={sessionId}
          items={visibleItems}
          selectedIds={selectedIds}
          onItemClick={handleItemClick}
          onItemContextMenu={handleItemContextMenu}
          onColumnCountChange={setGridColumnCount}
          loading={thumbnailCache.loading}
          hasMore={!thumbnailCache.complete}
          onLoadMore={handleLoadMore}
          onBackgroundClick={clearSelection}
          privacyMode={privacyMode}
          contextMenu={actionsMenu}
        />
      )}
      {visibleItems.length > 0 && mode === 'gallery' && (
        <FullImageGallery
          sessionId={sessionId}
          item={primarySelection ?? visibleItems[0]}
          items={visibleItems}
          selectedIds={selectedIds}
          fullImageSource={fullImageSource}
          status={fullImageStatus}
          error={fullImageError}
          onPrevious={handlePrevious}
          onNext={handleNext}
          onSelect={selectOnly}
          onHover={handleGalleryHoverPrefetch}
          onBackgroundClick={clearSelection}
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
      className={cn(
        'flex h-full min-h-0 min-w-0 flex-col gap-3 outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
        className
      )}
      aria-label={`${title} gallery`}
      tabIndex={0}
      onKeyDown={handleKeyDown}
    >
      {galleryBody}
      <UiSlot name="inspector" id="gallery-inspector">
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
            <span className="h-8 w-1 rounded-sm bg-sidebar-border transition-colors group-hover:bg-sidebar-ring/60" />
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
        </div>
      </UiSlot>
    </section>
  )
}
