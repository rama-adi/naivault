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
  MoreHorizontalIcon,
  SearchIcon,
  TagsIcon,
  Trash2Icon
} from 'lucide-react'
import { KeyboardEvent, MouseEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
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
import { Badge } from './ui/badge'
import { Button } from './ui/button'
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
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue
} from './ui/select'
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from './ui/sheet'
import { Skeleton } from './ui/skeleton'
import { ToggleGroup, ToggleGroupItem } from './ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip'

const PAGE_SIZE = 50
const GRID_ROW_HEIGHT = 190
const GRID_GAP = 12

type GalleryMode = 'grid' | 'gallery'
type GalleryStatus = 'idle' | 'loading' | 'ready' | 'error'
type FullImageStatus = 'idle' | 'loading' | 'ready' | 'error'

interface GalleryViewProps {
  title: string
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
  const [actionMessage, setActionMessage] = useState<string | null>(null)
  const [filters, setFilters] = useState<GalleryFilters>(defaultFilters)
  const [inspectorOpen, setInspectorOpen] = useState(false)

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

  const showActionMessage = useCallback((message: string): void => {
    setActionMessage(message)
    window.setTimeout(() => setActionMessage(null), 1800)
  }, [])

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
    if (mode !== 'gallery' || !primarySelection) {
      setFullImage(null)
      setFullImageStatus('idle')
      setFullImageError(null)
      return
    }

    let cancelled = false
    setFullImage(null)
    setFullImageStatus('loading')
    setFullImageError(null)
    window.naivault
      .loadFullImage({ sessionId, imageId: primarySelection.imageId })
      .then((image) => {
        if (cancelled) return
        setFullImage(image)
        setFullImageStatus('ready')
      })
      .catch((fullError: unknown) => {
        if (cancelled) return
        setFullImageError(errorMessage(fullError))
        setFullImageStatus('error')
      })

    return () => {
      cancelled = true
    }
  }, [mode, primarySelection, sessionId])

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

  const deleteSelection = useCallback(async (): Promise<void> => {
    const ids = [...selectedIds]
    if (ids.length === 0) return
    await Promise.all(
      ids.map((imageId) =>
        window.naivault.deleteImage({
          sessionId,
          imageId
        })
      )
    )
    showActionMessage(ids.length === 1 ? 'Deleted image' : `Deleted ${ids.length} images`)
    setSelectedIds(new Set())
    setAnchorId(null)
    await loadPage(0, true)
    await onCategoriesChanged?.()
  }, [loadPage, onCategoriesChanged, selectedIds, sessionId, showActionMessage])

  const copySelection = useCallback(async (): Promise<void> => {
    const imageId = primarySelection?.imageId ?? [...selectedIds][0]
    if (!imageId) return
    try {
      await window.naivault.copyFullImage({ sessionId, imageId })
      showActionMessage('Copied full-size image')
    } catch (copyError) {
      showActionMessage(errorMessage(copyError))
    }
  }, [primarySelection, selectedIds, sessionId, showActionMessage])

  const assignSelection = useCallback(
    async (nextCategoryId: string): Promise<void> => {
      const ids = [...selectedIds]
      if (ids.length === 0) return
      await Promise.all(
        ids.map((imageId) =>
          window.naivault.assignCategory({
            sessionId,
            imageId,
            categoryId: nextCategoryId
          })
        )
      )
      showActionMessage(ids.length === 1 ? 'Assigned category' : `Assigned ${ids.length} images`)
      await loadPage(0, true)
      await onCategoriesChanged?.()
    },
    [loadPage, onCategoriesChanged, selectedIds, sessionId, showActionMessage]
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

  const handleKeyDown = useCallback(
    (event: KeyboardEvent<HTMLDivElement>): void => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'a') {
        event.preventDefault()
        setSelectedIds(new Set(items.map((item) => item.imageId)))
        setAnchorId(items.at(0)?.imageId ?? null)
        return
      }

      if ((event.metaKey || event.ctrlKey) && event.key === 'Backspace') {
        event.preventDefault()
        void deleteSelection()
        return
      }

      if (mode === 'gallery' && event.key === 'ArrowLeft') {
        event.preventDefault()
        moveSelection(-1)
      }

      if (mode === 'gallery' && event.key === 'ArrowRight') {
        event.preventDefault()
        moveSelection(1)
      }
    },
    [deleteSelection, items, mode, moveSelection]
  )

  return (
    <section
      className="flex min-h-[calc(100svh-6rem)] flex-col gap-3"
      aria-label={`${title} gallery`}
      tabIndex={0}
      onKeyDown={handleKeyDown}
    >
      <GalleryToolbar
        title={title}
        mode={mode}
        setMode={setMode}
        search={search}
        setSearch={setSearch}
        selectedCount={selectedIds.size}
        totalCount={total ?? items.length}
        loadedCount={items.length}
        canDelete={selectedIds.size > 0}
        categories={categories}
        onCopy={() => void copySelection()}
        onDelete={() => void deleteSelection()}
        onAssign={(nextCategoryId) => void assignSelection(nextCategoryId)}
        onInspect={() => setInspectorOpen(true)}
        filters={filters}
        setFilters={setFilters}
        hasActiveFilters={hasActiveFilters(filters)}
      />

      {status === 'loading' && items.length === 0 && <GalleryLoading />}
      {status === 'error' && (
        <GalleryEmpty
          icon={ImageIcon}
          title="Unable to load thumbnails"
          description={error ?? 'The thumbnail page could not be loaded.'}
          action={<Button onClick={() => void loadPage(0, true)}>Retry</Button>}
        />
      )}
      {status === 'ready' && items.length === 0 && !hasSearch && (
        <GalleryEmpty
          icon={ImageIcon}
          title="No images yet"
          description="Imported images will appear here once this vault has items."
        />
      )}
      {items.length > 0 && visibleItems.length === 0 && (
        <GalleryEmpty
          icon={SearchIcon}
          title="No matches"
          description="No thumbnail matches the current filters."
          action={
            <Button
              variant="outline"
              onClick={() => {
                setSearch('')
                setFilters(defaultFilters)
              }}
            >
              Clear filters
            </Button>
          }
        />
      )}
      {visibleItems.length > 0 && mode === 'grid' && (
        <VirtualThumbnailGrid
          items={visibleItems}
          selectedIds={selectedIds}
          onItemClick={handleItemClick}
          contextMenu={
            <GalleryActionsMenu
              selectedCount={selectedIds.size}
              categories={categories}
              onCopy={() => void copySelection()}
              onDelete={() => void deleteSelection()}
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
        />
      )}

      {visibleItems.length > 0 && (
        <div className="flex items-center justify-between gap-3">
          <p className="text-xs text-muted-foreground">
            {items.length} loaded{typeof total === 'number' ? ` of ${total}` : ''}
          </p>
          <Button
            variant="outline"
            disabled={!canLoadMore}
            onClick={() => nextOffset !== null && void loadPage(nextOffset)}
          >
            {status === 'loading' ? 'Loading...' : 'Load more'}
          </Button>
        </div>
      )}

      <Sheet open={Boolean(actionMessage)} onOpenChange={() => setActionMessage(null)}>
        <SheetContent side="bottom" className="left-auto right-4 bottom-4 w-auto rounded-lg border">
          <SheetHeader>
            <SheetTitle>{actionMessage}</SheetTitle>
            <SheetDescription>Gallery state has been updated for the loaded page.</SheetDescription>
          </SheetHeader>
        </SheetContent>
      </Sheet>
      <InspectorSheet
        open={inspectorOpen}
        onOpenChange={setInspectorOpen}
        sessionId={sessionId}
        item={primarySelection ?? null}
        categories={categories}
        onAssigned={async () => {
          await loadPage(0, true)
          await onCategoriesChanged?.()
        }}
      />
    </section>
  )
}

function GalleryToolbar({
  title,
  mode,
  setMode,
  search,
  setSearch,
  selectedCount,
  loadedCount,
  totalCount,
  canDelete,
  categories,
  onCopy,
  onDelete,
  onAssign,
  onInspect,
  filters,
  setFilters,
  hasActiveFilters
}: {
  title: string
  mode: GalleryMode
  setMode: (mode: GalleryMode) => void
  search: string
  setSearch: (search: string) => void
  selectedCount: number
  loadedCount: number
  totalCount: number
  canDelete: boolean
  categories: Category[]
  onCopy: () => void
  onDelete: () => void
  onAssign: (categoryId: string) => void
  onInspect: () => void
  filters: GalleryFilters
  setFilters: (filters: GalleryFilters) => void
  hasActiveFilters: boolean
}): React.JSX.Element {
  const updateFilters = (patch: Partial<GalleryFilters>): void =>
    setFilters({ ...filters, ...patch })

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          <h1 className="truncate text-xl font-semibold">{title}</h1>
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
            <SearchIcon className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              className="pl-8"
              placeholder="Search captions"
              aria-label="Search captions"
            />
          </div>
          <ToggleGroup
            type="single"
            value={mode}
            onValueChange={(value) => value && setMode(value as GalleryMode)}
            variant="outline"
            size="sm"
            aria-label="Gallery mode"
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
          <Button variant="outline" size="sm" onClick={onInspect} disabled={selectedCount === 0}>
            <InfoIcon data-icon="inline-start" />
            Inspector
          </Button>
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
              canDelete={canDelete}
              variant="dropdown"
            />
          </DropdownMenu>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <FilterIcon className="text-muted-foreground" />
        <Select
          value={filters.sort}
          onValueChange={(sort) => updateFilters({ sort: sort as GalleryFilters['sort'] })}
        >
          <SelectTrigger size="sm" aria-label="Sort images">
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
        <Select
          value={filters.createdWithin}
          onValueChange={(createdWithin) =>
            updateFilters({ createdWithin: createdWithin as GalleryFilters['createdWithin'] })
          }
        >
          <SelectTrigger size="sm" aria-label="Created within">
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
        <Select
          value={filters.categoryMode}
          onValueChange={(categoryMode) =>
            updateFilters({ categoryMode: categoryMode as GalleryFilters['categoryMode'] })
          }
        >
          <SelectTrigger size="sm" aria-label="Category mode">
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
        <CategoryFilterMenu
          categories={categories}
          selectedIds={filters.categoryIds}
          onChange={(categoryIds) => updateFilters({ categoryIds })}
        />
        {(hasActiveFilters || search.trim()) && (
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              setSearch('')
              setFilters(defaultFilters)
            }}
          >
            Reset
          </Button>
        )}
        <ActiveFilterBadges filters={filters} categories={categories} search={search} />
      </div>
    </div>
  )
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
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

function ActiveFilterBadges({
  filters,
  categories,
  search
}: {
  filters: GalleryFilters
  categories: Category[]
  search: string
}): React.JSX.Element | null {
  const badges: string[] = []
  if (search.trim()) badges.push(`Search: ${search.trim()}`)
  if (filters.sort !== 'newest') badges.push(sortLabel(filters.sort))
  if (filters.createdWithin !== 'any') badges.push(createdWithinLabel(filters.createdWithin))
  if (filters.categoryMode !== 'any') badges.push(categoryModeLabel(filters.categoryMode))
  for (const categoryId of filters.categoryIds) {
    badges.push(categories.find((category) => category.id === categoryId)?.title ?? categoryId)
  }
  if (badges.length === 0) return null
  return (
    <div className="flex flex-wrap items-center gap-1">
      {badges.map((badge) => (
        <Badge key={badge} variant="secondary">
          {badge}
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
  contextMenu
}: {
  items: Thumbnail[]
  selectedIds: Set<string>
  onItemClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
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
      setColumnCount(Math.max(1, Math.floor((width + GRID_GAP) / 172)))
    }

    updateColumns()
    const observer = new ResizeObserver(updateColumns)
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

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
  onClick
}: {
  item: Thumbnail
  selected: boolean
  onClick: (event: MouseEvent<HTMLButtonElement>, item: Thumbnail) => void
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
  onSelect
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
          <div className="flex flex-col items-center gap-3">
            <Skeleton className="size-40 rounded-lg" />
            <p className="text-sm text-muted-foreground">Loading full image...</p>
          </div>
        )}
        {status === 'error' && (
          <GalleryEmpty
            icon={ImageIcon}
            title="Unable to load full image"
            description={error ?? 'The selected image could not be opened.'}
          />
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
      <div className="flex gap-2 overflow-x-auto rounded-lg border p-2" aria-label="Gallery strip">
        {items.map((stripItem) => (
          <button
            key={stripItem.imageId}
            type="button"
            aria-label={`Select ${thumbnailLabel(stripItem)}`}
            aria-current={selectedIds.has(stripItem.imageId)}
            className={cn(
              'size-16 shrink-0 overflow-hidden rounded-md border bg-card focus-visible:outline-none focus-visible:ring-3 focus-visible:ring-ring/50',
              selectedIds.has(stripItem.imageId) && 'border-primary ring-2 ring-ring/40'
            )}
            onClick={() => onSelect(stripItem)}
          >
            <img
              src={bytesToDataUrl(stripItem.thumbnail, stripItem.mimeType)}
              alt=""
              className="size-full object-cover"
              draggable={false}
            />
          </button>
        ))}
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

function GalleryEmpty({
  icon: Icon,
  title,
  description,
  action
}: {
  icon: typeof ImageIcon
  title: string
  description: string
  action?: React.ReactNode
}): React.JSX.Element {
  return (
    <Empty className="min-h-80 flex-1 border">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <Icon />
        </EmptyMedia>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{description}</EmptyDescription>
      </EmptyHeader>
      {action && <EmptyContent>{action}</EmptyContent>}
    </Empty>
  )
}

function InspectorSheet({
  open,
  onOpenChange,
  sessionId,
  item,
  categories,
  onAssigned
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  sessionId: string
  item: Thumbnail | null
  categories: Category[]
  onAssigned: () => Promise<void>
}): React.JSX.Element {
  const [metadata, setMetadata] = useState<NovelAIMetadata | null>(null)
  const [metadataStatus, setMetadataStatus] = useState<'idle' | 'loading' | 'ready' | 'error'>(
    'idle'
  )
  const [assigningCategoryId, setAssigningCategoryId] = useState<string | null>(null)
  const [selectedCategoryId, setSelectedCategoryId] = useState('')

  useEffect(() => {
    if (!open || !item) {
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
  }, [item, open, sessionId])

  useEffect(() => {
    setSelectedCategoryId(categories[0]?.id ?? '')
  }, [categories, item?.imageId])

  const assigned = new Set(item?.categories.map((category) => category.id) ?? [])
  const availableCategories = categories.filter((category) => !assigned.has(category.id))

  const assignFromInspector = async (): Promise<void> => {
    if (!selectedCategoryId || !item) return
    setAssigningCategoryId(selectedCategoryId)
    try {
      await window.naivault.assignCategory({
        sessionId,
        imageId: item.imageId,
        categoryId: selectedCategoryId
      })
      await onAssigned()
    } finally {
      setAssigningCategoryId(null)
    }
  }

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent side="right" className="w-full overflow-y-auto sm:max-w-md">
        <SheetHeader>
          <SheetTitle>Inspector</SheetTitle>
          <SheetDescription>
            {item ? (primaryCaption(item) ?? item.imageId) : 'Select an image to inspect.'}
          </SheetDescription>
        </SheetHeader>
        {!item && (
          <GalleryEmpty
            icon={InfoIcon}
            title="No selection"
            description="Select an image in the gallery to inspect details."
          />
        )}
        {item && (
          <div className="flex flex-col gap-5 py-4">
            <InspectorSection title="Created">
              <p className="text-sm">{formatDate(item.createdAt)}</p>
              <p className="text-xs text-muted-foreground">{relativeTime(item.createdAt)}</p>
            </InspectorSection>
            <InspectorSection title="Captions">
              <CaptionGroup label="Generic Tags" captions={item.captions} type="generic" />
              <CaptionGroup label="Character Tags" captions={item.captions} type="chara" />
            </InspectorSection>
            <InspectorSection title="Categories">
              <div className="flex flex-wrap gap-1">
                {item.categories.length === 0 && <Badge variant="outline">Uncategorized</Badge>}
                {item.categories.map((category) => (
                  <Badge key={category.id} variant="secondary">
                    {category.title}
                  </Badge>
                ))}
              </div>
              <div className="flex gap-2">
                <Select
                  value={selectedCategoryId}
                  onValueChange={setSelectedCategoryId}
                  disabled={availableCategories.length === 0 || Boolean(assigningCategoryId)}
                >
                  <SelectTrigger aria-label="Inspector category assignment">
                    <SelectValue placeholder="Assign category" />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {availableCategories.map((category) => (
                        <SelectItem key={category.id} value={category.id}>
                          {category.title}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
                <Button
                  onClick={() => void assignFromInspector()}
                  disabled={!selectedCategoryId || Boolean(assigningCategoryId)}
                >
                  {assigningCategoryId ? 'Assigning...' : 'Assign'}
                </Button>
              </div>
            </InspectorSection>
            <InspectorSection title="NovelAI Metadata">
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
                </div>
              )}
            </InspectorSection>
          </div>
        )}
      </SheetContent>
    </Sheet>
  )
}

function InspectorSection({
  title,
  children
}: {
  title: string
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <section className="flex flex-col gap-2">
      <h2 className="text-sm font-medium">{title}</h2>
      {children}
    </section>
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
          <Badge key={`${caption.type}-${caption.text}`} variant="secondary">
            {caption.text}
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
      <p className="max-h-32 overflow-auto rounded-md border bg-muted/30 p-2 text-xs">
        {value?.trim() || 'Empty'}
      </p>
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
  let binary = ''
  for (const byte of bytes) {
    binary += String.fromCharCode(byte)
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
