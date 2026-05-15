/* eslint-disable react-hooks/set-state-in-effect */
import { useVirtualizer } from '@tanstack/react-virtual'
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  CopyIcon,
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
  ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState
} from 'react'
import { createPortal } from 'react-dom'
import { toast } from 'sonner'
import type {
  Category,
  FullImage,
  GalleryFilters,
  NovelAIMetadata,
  Thumbnail,
  ThumbnailPage
} from '../../../shared'
import { errorMessage } from '../lib/session-utils'
import { cn } from '../lib/utils'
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
import { ResizableHandle, ResizablePanel, ResizablePanelGroup } from './ui/resizable'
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

const PAGE_SIZE = 50
const GRID_ROW_HEIGHT = 190
const GRID_GAP = 12
const STRIP_THUMB_SIZE = 96
const PREFETCH_WINDOW = 2

type GalleryMode = 'grid' | 'gallery'
type GalleryStatus = 'idle' | 'loading' | 'ready' | 'error'
type FullImageStatus = 'idle' | 'loading' | 'ready' | 'error'

interface GalleryViewProps {
  title: string
  titleBadge?: ReactNode
  sessionId: string
  categoryId?: string
  tagFilter?: { type: string; text: string }
  reloadKey?: number
  categories: Category[]
  onCategoriesChanged?: () => Promise<void>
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
  tagFilter,
  reloadKey = 0,
  categories,
  onCategoriesChanged
}: GalleryViewProps): React.JSX.Element {
  const [items, setItems] = useState<Thumbnail[]>([])
  const [status, setStatus] = useState<GalleryStatus>('idle')
  const [error, setError] = useState<string | null>(null)
  const [nextOffset, setNextOffset] = useState<number | null>(0)
  const [total, setTotal] = useState<number | null>(null)
  const [mode, setMode] = useState<GalleryMode>('grid')
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set())
  const [anchorId, setAnchorId] = useState<string | null>(null)
  const [search, setSearch] = useState('')
  const [fullImage, setFullImage] = useState<FullImage | null>(null)
  const [fullImageStatus, setFullImageStatus] = useState<FullImageStatus>('idle')
  const [fullImageError, setFullImageError] = useState<string | null>(null)
  const [filters, setFilters] = useState<GalleryFilters>(defaultFilters)
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [deleteConfirm, setDeleteConfirm] = useState<{ count: number } | null>(null)

  const sectionRef = useRef<HTMLElement | null>(null)
  const fullImageCacheRef = useRef<Map<string, FullImage>>(new Map())

  const loadedIds = useMemo(() => new Set(items.map((item) => item.imageId)), [items])
  const selectedItems = useMemo(
    () => items.filter((item) => selectedIds.has(item.imageId)),
    [items, selectedIds]
  )
  const primarySelection =
    selectedItems.at(-1) ?? items.find((item) => selectedIds.has(item.imageId))
  const normalizedSearch = search.trim().toLowerCase()
  const visibleItems = useMemo(
    () => applyGalleryFilters(items, filters, normalizedSearch, tagFilter),
    [filters, items, normalizedSearch, tagFilter]
  )
  const hasSearch = normalizedSearch.length > 0 || hasActiveFilters(filters) || Boolean(tagFilter)
  const canLoadMore =
    nextOffset !== null &&
    status !== 'loading' &&
    (typeof total !== 'number' || items.length < total)

  const loadPage = useCallback(
    async (offset: number, replace = false): Promise<void> => {
      setStatus('loading')
      setError(null)
      try {
        const page = await window.naivault.loadThumbnailPage({
          sessionId,
          categoryId,
          limit: PAGE_SIZE,
          offset,
          filters: {
            sort: filters.sort,
            createdWithin: filters.createdWithin,
            categoryMode: filters.categoryMode,
            categoryIds: filters.categoryIds,
            captionType: tagFilter?.type,
            captionText: tagFilter?.text,
            search: normalizedSearch || undefined
          }
        })
        setItems((current) => mergePage(current, page, replace))
        setNextOffset(resolveNextOffset(page))
        setTotal(typeof page.total === 'number' ? page.total : null)
        setStatus('ready')
      } catch (loadError) {
        setError(errorMessage(loadError))
        setStatus('error')
      }
    },
    [categoryId, filters, normalizedSearch, sessionId, tagFilter]
  )

  useEffect(() => {
    setItems([])
    setSelectedIds(new Set())
    setAnchorId(null)
    setNextOffset(0)
    setTotal(null)
    setFullImage(null)
    setFullImageStatus('idle')
    fullImageCacheRef.current.clear()
    void loadPage(0, true)
  }, [loadPage, reloadKey])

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

  // Load primary image (cached) + prefetch ±N neighbors
  useEffect(() => {
    if (mode !== 'gallery' || !primarySelection) {
      setFullImage(null)
      setFullImageStatus('idle')
      setFullImageError(null)
      return
    }

    const cache = fullImageCacheRef.current
    const cached = cache.get(primarySelection.imageId)
    if (cached) {
      setFullImage(cached)
      setFullImageStatus('ready')
      setFullImageError(null)
    } else {
      setFullImageStatus('loading')
      setFullImageError(null)
    }

    let cancelled = false

    const ensureLoaded = async (imageId: string, primary: boolean): Promise<void> => {
      if (cache.has(imageId)) return
      try {
        const image = await window.naivault.loadFullImage({ sessionId, imageId })
        if (cancelled) return
        cache.set(imageId, image)
        if (primary) {
          setFullImage(image)
          setFullImageStatus('ready')
        }
      } catch (loadError) {
        if (cancelled || !primary) return
        setFullImageError(errorMessage(loadError))
        setFullImageStatus('error')
      }
    }

    void ensureLoaded(primarySelection.imageId, true)

    const currentIndex = visibleItems.findIndex((item) => item.imageId === primarySelection.imageId)
    for (let offset = 1; offset <= PREFETCH_WINDOW; offset += 1) {
      const before = visibleItems[currentIndex - offset]
      const after = visibleItems[currentIndex + offset]
      if (before) void ensureLoaded(before.imageId, false)
      if (after) void ensureLoaded(after.imageId, false)
    }

    return () => {
      cancelled = true
    }
  }, [mode, primarySelection, sessionId, visibleItems])

  const selectOnly = useCallback((item: Thumbnail): void => {
    setSelectedIds(new Set([item.imageId]))
    setAnchorId(item.imageId)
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
        setSelectedIds(selectionRange(items, anchorId, item.imageId))
        return
      }

      selectOnly(item)
    },
    [anchorId, items, mode, selectOnly]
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
      setSelectedIds(new Set())
      setAnchorId(null)
      await loadPage(0, true)
      await onCategoriesChanged?.()
    } catch (deleteError) {
      toast.error(errorMessage(deleteError))
    }
  }, [loadPage, onCategoriesChanged, selectedIds, sessionId])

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
        await loadPage(0, true)
        await onCategoriesChanged?.()
      } catch (assignError) {
        toast.error(errorMessage(assignError))
      }
    },
    [loadPage, onCategoriesChanged, selectedIds, sessionId]
  )

  const moveSelection = useCallback(
    (direction: -1 | 1): void => {
      const current = primarySelection
      if (!current) return
      const currentIndex = visibleItems.findIndex((item) => item.imageId === current.imageId)
      const nextItem = visibleItems[currentIndex + direction]
      if (nextItem) selectOnly(nextItem)
    },
    [primarySelection, selectOnly, visibleItems]
  )

  const moveSelectionByRow = useCallback(
    (direction: -1 | 1, columnCount: number): void => {
      const current = primarySelection
      if (!current) return
      const currentIndex = visibleItems.findIndex((item) => item.imageId === current.imageId)
      const nextItem = visibleItems[currentIndex + direction * columnCount]
      if (nextItem) selectOnly(nextItem)
    },
    [primarySelection, selectOnly, visibleItems]
  )

  const [gridColumnCount, setGridColumnCount] = useState(4)

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLElement>): void => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'a') {
        event.preventDefault()
        setSelectedIds(new Set(visibleItems.map((item) => item.imageId)))
        setAnchorId(visibleItems.at(0)?.imageId ?? null)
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
      moveSelection,
      moveSelectionByRow,
      requestDelete,
      selectedIds.size,
      visibleItems
    ]
  )

  const handleHoverPrefetch = useCallback(
    (imageId: string): void => {
      const cache = fullImageCacheRef.current
      if (cache.has(imageId)) return
      void window.naivault
        .loadFullImage({ sessionId, imageId })
        .then((image) => cache.set(imageId, image))
        .catch(() => undefined)
    },
    [sessionId]
  )

  const galleryBody = (
    <>
      <GalleryHeaderControls
        mode={mode}
        setMode={setMode}
        onInspect={() => setInspectorOpen((open) => !open)}
        inspectorDisabled={selectedIds.size === 0}
        inspectorOpen={inspectorOpen}
      />
      <GalleryToolbar
        title={title}
        titleBadge={titleBadge}
        search={search}
        setSearch={setSearch}
        selectedCount={selectedIds.size}
        totalCount={total ?? items.length}
        loadedCount={items.length}
        categories={categories}
        onCopy={() => void copySelection()}
        onDelete={requestDelete}
        onAssign={(nextCategoryId) => void assignSelection(nextCategoryId)}
        filters={filters}
        setFilters={setFilters}
        hasActiveFilters={hasActiveFilters(filters)}
      />

      {status === 'loading' && items.length === 0 && <GalleryLoading />}
      {status === 'error' && (
        <Empty className="min-h-80 flex-1 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ImageIcon />
            </EmptyMedia>
            <EmptyTitle>Unable to load thumbnails</EmptyTitle>
            <EmptyDescription>
              {error ?? 'The thumbnail page could not be loaded.'}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={() => void loadPage(0, true)}>Retry</Button>
          </EmptyContent>
        </Empty>
      )}
      {status === 'ready' && items.length === 0 && !hasSearch && (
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
          onItemHover={handleHoverPrefetch}
          onColumnCountChange={setGridColumnCount}
          contextMenu={
            <GalleryActionsMenu
              selectedCount={selectedIds.size}
              categories={categories}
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
          fullImage={fullImage}
          status={fullImageStatus}
          error={fullImageError}
          onPrevious={() => moveSelection(-1)}
          onNext={() => moveSelection(1)}
          onSelect={selectOnly}
          onHover={handleHoverPrefetch}
        />
      )}

      {visibleItems.length > 0 && (
        <InfiniteSentinel
          canLoadMore={canLoadMore}
          loading={status === 'loading'}
          loadedCount={items.length}
          totalCount={total}
          onLoadMore={() => nextOffset !== null && void loadPage(nextOffset)}
        />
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
      {inspectorOpen ? (
        <ResizablePanelGroup orientation="horizontal" className="flex min-h-0 flex-1 gap-0">
          <ResizablePanel
            defaultSize={68}
            minSize={40}
            className="flex min-w-0 flex-col gap-3 pr-1"
          >
            {galleryBody}
          </ResizablePanel>
          <ResizableHandle
            withHandle
            className="mx-0 w-1.5 bg-transparent transition-colors hover:bg-border data-[resize-handle-state=drag]:bg-primary/40 data-[resize-handle-state=hover]:bg-border"
          />
          <ResizablePanel defaultSize={32} minSize={22} maxSize={55} className="min-w-[18rem] pl-1">
            <InspectorPanel
              sessionId={sessionId}
              item={primarySelection ?? null}
              categories={categories}
              onClose={() => setInspectorOpen(false)}
              onAssigned={async () => {
                await loadPage(0, true)
                await onCategoriesChanged?.()
              }}
            />
          </ResizablePanel>
        </ResizablePanelGroup>
      ) : (
        galleryBody
      )}
    </section>
  )
}

function InfiniteSentinel({
  canLoadMore,
  loading,
  loadedCount,
  totalCount,
  onLoadMore
}: {
  canLoadMore: boolean
  loading: boolean
  loadedCount: number
  totalCount: number | null
  onLoadMore: () => void
}): React.JSX.Element {
  const ref = useRef<HTMLDivElement | null>(null)

  useEffect(() => {
    const element = ref.current
    if (!element || !canLoadMore) return
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          onLoadMore()
        }
      },
      { rootMargin: '200px 0px' }
    )
    observer.observe(element)
    return () => observer.disconnect()
  }, [canLoadMore, onLoadMore])

  return (
    <div ref={ref} className="flex items-center justify-between gap-3">
      <p className="text-xs text-muted-foreground">
        {loadedCount} loaded{typeof totalCount === 'number' ? ` of ${totalCount}` : ''}
      </p>
      <Button variant="outline" disabled={!canLoadMore} onClick={onLoadMore}>
        {loading ? 'Loading...' : 'Load more'}
      </Button>
    </div>
  )
}

function GalleryToolbar({
  title,
  titleBadge,
  search,
  setSearch,
  selectedCount,
  loadedCount,
  totalCount,
  categories,
  onCopy,
  onDelete,
  onAssign,
  filters,
  setFilters,
  hasActiveFilters
}: {
  title: string
  titleBadge?: ReactNode
  search: string
  setSearch: (search: string) => void
  selectedCount: number
  loadedCount: number
  totalCount: number
  categories: Category[]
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
            <h1 className="truncate text-xl font-semibold">{title}</h1>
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
  hasAnyActive,
  updateFilters,
  onReset
}: {
  filters: GalleryFilters
  categories: Category[]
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
  onInspect,
  inspectorDisabled,
  inspectorOpen
}: {
  mode: GalleryMode
  setMode: (mode: GalleryMode) => void
  onInspect: () => void
  inspectorDisabled: boolean
  inspectorOpen: boolean
}): React.JSX.Element | null {
  const container = typeof document === 'undefined'
    ? null
    : document.getElementById('naivault-header-right-slot')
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
      <div
        aria-hidden
        role="separator"
        className="my-auto h-6 w-px shrink-0 bg-sidebar-border"
      />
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
  onCopy,
  onDelete,
  onAssign,
  canDelete = selectedCount > 0,
  variant
}: {
  selectedCount: number
  categories: Category[]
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
  onChange
}: {
  categories: Category[]
  selectedIds: string[]
  onChange: (categoryIds: string[]) => void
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
              {category.title}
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
  onRemoveCategory
}: {
  filters: GalleryFilters
  categories: Category[]
  search: string
  onClearSearch: () => void
  onPatchFilters: (patch: Partial<GalleryFilters>) => void
  onRemoveCategory: (categoryId: string) => void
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
          <span className="select-text">{badge.label}</span>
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
  onAssign
}: {
  categories: Category[]
  disabled: boolean
  onAssign: (categoryId: string) => void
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
            {category.title}
          </DropdownMenuItem>
        ))}
      </DropdownMenuSubContent>
    </DropdownMenuSub>
  )
}

function ContextAssignSubmenu({
  categories,
  disabled,
  onAssign
}: {
  categories: Category[]
  disabled: boolean
  onAssign: (categoryId: string) => void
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
            {category.title}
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
  onItemHover,
  onColumnCountChange,
  contextMenu
}: {
  items: Thumbnail[]
  selectedIds: Set<string>
  onItemClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
  onItemContextMenu: (item: Thumbnail) => void
  onItemHover: (imageId: string) => void
  onColumnCountChange: (count: number) => void
  contextMenu: React.JSX.Element
}): React.JSX.Element {
  const parentRef = useRef<HTMLDivElement | null>(null)
  const [columnCount, setColumnCount] = useState(4)
  const rowCount = Math.ceil(items.length / columnCount)

  useEffect(() => {
    const element = parentRef.current
    if (!element) return

    const updateColumns = (): void => {
      const width = element.clientWidth || 960
      const next = Math.max(1, Math.floor((width + GRID_GAP) / 172))
      setColumnCount(next)
      onColumnCountChange(next)
    }

    updateColumns()
    const observer = new ResizeObserver(updateColumns)
    observer.observe(element)
    return () => observer.disconnect()
  }, [onColumnCountChange])

  const rowVirtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => parentRef.current,
    estimateSize: () => GRID_ROW_HEIGHT,
    observeElementRect: (instance, callback) => {
      const element = instance.scrollElement
      if (!element) return undefined
      const measure = (): void => {
        callback({
          width: element.clientWidth || 960,
          height: element.clientHeight || 720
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
    initialRect: { width: 960, height: 720 }
  })

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          ref={parentRef}
          role="grid"
          aria-label="Virtualized thumbnail grid"
          className="min-h-0 flex-1 overflow-auto rounded-lg border bg-background"
          data-testid="virtual-thumbnail-grid"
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
                    gridTemplateColumns: `repeat(${columnCount}, minmax(0, 1fr))`,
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
                      onMouseEnter={onItemHover}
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
  onMouseEnter
}: {
  item: Thumbnail
  selected: boolean
  onClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
  onContextMenu: (item: Thumbnail) => void
  onMouseEnter: (imageId: string) => void
}): React.JSX.Element {
  return (
    <button
      type="button"
      role="gridcell"
      aria-selected={selected}
      aria-label={thumbnailLabel(item)}
      className={cn(
        'group flex min-w-0 flex-col gap-2 rounded-lg border bg-card p-2 text-left text-card-foreground transition hover:bg-accent focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-ring/50',
        selected && 'border-primary ring-2 ring-ring/40'
      )}
      onClick={(event) => onClick(event, item)}
      onContextMenu={() => onContextMenu(item)}
      onMouseEnter={() => onMouseEnter(item.imageId)}
      data-testid="thumbnail-tile"
    >
      <img
        src={bytesToDataUrl(item.thumbnail, item.mimeType)}
        alt=""
        className="aspect-square w-full rounded-md bg-muted object-cover"
        draggable={false}
      />
      <span className="truncate text-xs font-medium">{primaryCaption(item) ?? item.imageId}</span>
      <span className="truncate text-xs text-muted-foreground">{formatDate(item.createdAt)}</span>
    </button>
  )
}

function FullImageGallery({
  item,
  items,
  selectedIds,
  fullImage,
  status,
  error,
  onPrevious,
  onNext,
  onSelect,
  onHover
}: {
  item: Thumbnail
  items: Thumbnail[]
  selectedIds: Set<string>
  fullImage: FullImage | null
  status: FullImageStatus
  error: string | null
  onPrevious: () => void
  onNext: () => void
  onSelect: (item: Thumbnail) => void
  onHover: (imageId: string) => void
}): React.JSX.Element {
  return (
    <div className="grid min-h-0 flex-1 grid-rows-[minmax(0,1fr)_auto] gap-3">
      <div className="relative flex min-h-0 items-center justify-center overflow-hidden rounded-lg border bg-muted/40">
        <Button
          variant="outline"
          size="icon"
          className="absolute left-3"
          onClick={onPrevious}
          aria-label="Previous image"
        >
          <ChevronLeftIcon />
        </Button>
        {status === 'loading' && (
          <Loader2Icon
            className="size-12 animate-spin text-muted-foreground"
            aria-label="Loading full image"
          />
        )}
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
        {status === 'ready' && fullImage && (
          <img
            src={bytesToDataUrl(fullImage.data, fullImage.mimeType)}
            alt={thumbnailLabel(item)}
            className="max-h-full max-w-full object-contain"
            draggable={false}
          />
        )}
        <Button
          variant="outline"
          size="icon"
          className="absolute right-3"
          onClick={onNext}
          aria-label="Next image"
        >
          <ChevronRightIcon />
        </Button>
      </div>
      <GalleryStrip items={items} selectedIds={selectedIds} onSelect={onSelect} onHover={onHover} />
    </div>
  )
}

function GalleryStrip({
  items,
  selectedIds,
  onSelect,
  onHover
}: {
  items: Thumbnail[]
  selectedIds: Set<string>
  onSelect: (item: Thumbnail) => void
  onHover: (imageId: string) => void
}): React.JSX.Element {
  const parentRef = useRef<HTMLDivElement | null>(null)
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
              aria-label={`Select ${thumbnailLabel(stripItem)}`}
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
                'shrink-0 overflow-hidden rounded-md border bg-card focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-ring/50',
                selected && 'border-primary ring-2 ring-ring/40'
              )}
              onClick={() => onSelect(stripItem)}
              onMouseEnter={() => onHover(stripItem.imageId)}
            >
              <img
                src={bytesToDataUrl(stripItem.thumbnail, stripItem.mimeType)}
                alt=""
                className="size-full object-cover"
                draggable={false}
              />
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

function InspectorPanel({
  sessionId,
  item,
  categories,
  onClose,
  onAssigned
}: {
  sessionId: string
  item: Thumbnail | null
  categories: Category[]
  onClose: () => void
  onAssigned: () => Promise<void>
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
    let cancelled = false
    setMetadataStatus('loading')
    window.naivault
      .loadImageMetadata({ sessionId, imageId: item.imageId })
      .then((nextMetadata) => {
        if (cancelled) return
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
  }, [item, sessionId])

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
      await onAssigned()
    } finally {
      setAssigningCategoryId(null)
    }
  }

  return (
    <aside
      className="flex h-full min-h-0 flex-col gap-3 overflow-y-auto border-l bg-background px-3 pb-4"
      aria-label="Inspector"
    >
      <header className="sticky top-0 z-10 -mx-3 flex items-center justify-between gap-2 border-b bg-background px-3 py-2">
        <div className="flex flex-col gap-0.5">
          <h2 className="text-base font-semibold leading-tight">Inspector</h2>
          <p className="select-text truncate text-xs text-muted-foreground">
            {item ? (primaryCaption(item) ?? item.imageId) : 'Select an image to inspect.'}
          </p>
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
      {item && (
        <div className="flex flex-col gap-3">
          <InspectorCard title="Created">
            <p className="text-sm">{formatDate(item.createdAt)}</p>
            <p className="text-xs text-muted-foreground">{relativeTime(item.createdAt)}</p>
          </InspectorCard>
          <InspectorCard title="Captions">
            <CaptionGroup label="Generic Tags" captions={item.captions} type="generic" />
            <CaptionGroup label="Character Tags" captions={item.captions} type="chara" />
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
            <Separator className="my-2" />
            <p className="text-xs font-medium text-muted-foreground">Assign</p>
            {availableCategories.length === 0 ? (
              <p className="text-xs text-muted-foreground">All categories are assigned.</p>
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
            {metadataStatus === 'loading' && <Skeleton className="h-20 rounded-md" />}
            {metadataStatus === 'error' && (
              <p className="text-sm text-muted-foreground">Metadata could not be loaded.</p>
            )}
            {metadataStatus === 'ready' && !metadata && (
              <p className="text-sm text-muted-foreground">No prompt metadata is available.</p>
            )}
            {metadata && (
              <div className="flex flex-col gap-3">
                <MetadataBlock label="Prompt" value={metadata.prompt} />
                <MetadataBlock
                  label="Negative prompt"
                  value={metadata.negativePrompt ?? metadata.uc}
                />
                <div className="grid grid-cols-2 gap-2 text-xs">
                  <MetadataValue label="Seed" value={metadata.seed} />
                  <MetadataValue label="Steps" value={metadata.steps} />
                  <MetadataValue label="Width" value={metadata.width ?? item.width} />
                  <MetadataValue label="Height" value={metadata.height ?? item.height} />
                  <MetadataValue label="Sampler" value={metadata.sampler} />
                  <MetadataValue label="CFG scale" value={metadata.cfgScale ?? metadata.scale} />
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
    <Card>
      <CardHeader className="pb-2">
        <CardTitle className="text-sm">{title}</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-2 pt-0">{children}</CardContent>
    </Card>
  )
}

function CaptionGroup({
  label,
  captions,
  type
}: {
  label: string
  captions: Thumbnail['captions']
  type: string
}): React.JSX.Element {
  const matches = captions.filter((caption) => caption.type === type)
  return (
    <div className="flex flex-col gap-1">
      <p className="text-xs font-medium text-muted-foreground">{label}</p>
      <div className="flex flex-wrap gap-1">
        {matches.length === 0 && <Badge variant="outline">None</Badge>}
        {matches.map((caption) => (
          <Badge key={`${caption.type}-${caption.text}`} variant="secondary" asChild>
            <span className="select-text">{caption.text}</span>
          </Badge>
        ))}
      </div>
    </div>
  )
}

function MetadataBlock({ label, value }: { label: string; value?: string }): React.JSX.Element {
  return (
    <div className="flex flex-col gap-1">
      <p className="text-xs font-medium text-muted-foreground">{label}</p>
      <p className="max-h-32 select-text overflow-auto rounded-md border bg-muted/30 p-2 text-xs">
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
      <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
        {label}
      </span>
      <span className="select-text truncate text-xs">
        {value !== undefined && value !== null && value !== '' ? String(value) : '—'}
      </span>
    </div>
  )
}

function mergePage(current: Thumbnail[], page: ThumbnailPage, replace: boolean): Thumbnail[] {
  if (replace) return page.items
  const ids = new Set(current.map((item) => item.imageId))
  return [...current, ...page.items.filter((item) => !ids.has(item.imageId))]
}

function applyGalleryFilters(
  items: Thumbnail[],
  filters: GalleryFilters,
  query: string,
  tagFilter?: { type: string; text: string }
): Thumbnail[] {
  const minimumCreatedAt = createdWithinCutoff(filters.createdWithin)
  const selectedCategoryIds = new Set(filters.categoryIds)
  const filtered = items.filter((item) => {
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

function resolveNextOffset(page: ThumbnailPage): number | null {
  if (typeof page.nextOffset === 'number') return page.nextOffset
  const nextOffset = page.offset + page.items.length
  if (page.items.length < page.limit) return null
  if (typeof page.total === 'number' && nextOffset >= page.total) return null
  return nextOffset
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

function bytesToDataUrl(bytes: Uint8Array, mimeType: string): string {
  const CHUNK = 8192
  let binary = ''
  for (let index = 0; index < bytes.length; index += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(index, index + CHUNK))
  }
  return `data:${mimeType};base64,${window.btoa(binary)}`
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
