import {
  CopyIcon,
  EyeIcon,
  EyeOffIcon,
  FilterIcon,
  Grid2X2Icon,
  ImageIcon,
  MoreHorizontalIcon,
  PanelRightCloseIcon,
  PanelRightOpenIcon,
  SearchIcon,
  TagsIcon,
  Trash2Icon,
  XIcon
} from 'lucide-react'
import { memo, useEffect, useState, type ReactNode } from 'react'
import type { Category, GalleryFilters } from '../../../../shared'
import { PrivacyText } from '../../components/privacy-text'
import { SidebarToggleButton } from '../../components/sidebar-toggle'
import { defaultGalleryFilters } from '../../stores/gallery-cache'
import type { GalleryMode } from './types'
import { categoryModeLabel, createdWithinLabel, sortLabel } from './utils'
import { Badge } from '../../components/ui/badge'
import { Button } from '../../components/ui/button'
import {
  ContextMenuContent,
  ContextMenuGroup,
  ContextMenuItem,
  ContextMenuLabel,
  ContextMenuSeparator,
  ContextMenuSub,
  ContextMenuSubContent,
  ContextMenuSubTrigger
} from '../../components/ui/context-menu'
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
} from '../../components/ui/dropdown-menu'
import { Input } from '../../components/ui/input'
import { Popover, PopoverContent, PopoverTrigger } from '../../components/ui/popover'
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '../../components/ui/select'
import { ToggleGroup, ToggleGroupItem } from '../../components/ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from '../../components/ui/tooltip'

export function ThumbnailHydrationStatus({
  loadedCount,
  totalCount
}: {
  loadedCount: number
  totalCount: number | null
}): React.JSX.Element {
  return (
    <p className="text-xs text-muted-foreground" role="status" aria-live="polite">
      Loading thumbnails: {loadedCount}
      {totalCount !== null ? ` of ${totalCount}` : ''} loaded
    </p>
  )
}

export function GalleryToolbar({
  title,
  privacyTitle,
  titleBadge,
  showTitle = false,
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
  hasActiveFilters,
  viewControls
}: {
  title: string
  privacyTitle: boolean
  titleBadge?: ReactNode
  showTitle?: boolean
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
  /** Rendered at the end of the controls row. */
  viewControls?: ReactNode
}): React.JSX.Element {
  const [searchDraft, setSearchDraft] = useState(search)
  const [lastCommittedSearch, setLastCommittedSearch] = useState(search)

  // Reconcile an external reset before rendering the input. A pending local draft wins until its
  // debounced store update lands, while route/session resets replace the last committed value.
  if (search !== lastCommittedSearch) {
    setLastCommittedSearch(search)
    if (searchDraft === lastCommittedSearch) setSearchDraft(search)
  }

  // Filtering and sorting the hydrated gallery happens synchronously in the store. Keep the
  // input responsive while the user is typing, then apply the expensive work after a brief pause.
  useEffect(() => {
    if (searchDraft === search) return undefined
    const timer = window.setTimeout(() => setSearch(searchDraft), 120)
    return () => window.clearTimeout(timer)
  }, [search, searchDraft, setSearch])

  const clearSearch = (): void => {
    setSearchDraft('')
    if (search) setSearch('')
  }
  const updateFilters = (patch: Partial<GalleryFilters>): void =>
    setFilters({ ...filters, ...patch })
  const activeFilterCount = countActiveFilters(filters)
  const hasAnyActive = hasActiveFilters || Boolean(searchDraft.trim())

  return (
    <div className="@container/toolbar flex flex-col gap-2" data-app-shortcuts="ignore">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 shrink-0 items-center gap-2">
          {/* An embedded gallery (a tag's images) sits under its page's own toggle. */}
          {!showTitle && <SidebarToggleButton className="-ml-1" />}
          <div className="min-w-0">
            {/* The shell sidebar carries the page title; embedded galleries (a tag's images)
              name their own subject here. */}
            {showTitle && (
              <div className="flex flex-wrap items-center gap-2">
                <h2 className="truncate text-xl font-semibold">
                  <PrivacyText hidden={privacyMode && privacyTitle}>{title}</PrivacyText>
                </h2>
                {titleBadge}
              </div>
            )}
            <div className="flex h-7 flex-wrap items-center gap-2 text-sm text-muted-foreground">
              <span className="tabular-nums">
                {loadedCount < totalCount
                  ? `${loadedCount} of ${totalCount} loaded`
                  : `${totalCount} ${totalCount === 1 ? 'item' : 'items'}`}
              </span>
              {selectedCount > 0 && (
                <Badge
                  variant="secondary"
                  className="h-[26px] px-2.5 text-sm tabular-nums animate-in fade-in-0 zoom-in-90 duration-200"
                >
                  {selectedCount} selected
                </Badge>
              )}
            </div>
          </div>
        </div>
        <div className="flex min-w-0 flex-1 flex-wrap items-center justify-end gap-2 [&_[data-slot=button]]:h-[30px] [&_[data-slot=button]]:rounded-item">
          {/* Gives way first when the inspector narrows the page. */}
          <div className="relative min-w-32 max-w-76 flex-1">
            <SearchIcon className="pointer-events-none absolute left-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={searchDraft}
              onChange={(event) => setSearchDraft(event.target.value)}
              className="h-[30px] rounded-item pl-8 text-sm"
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
                    size="xs"
                    aria-label="Filter images"
                    className="justify-start @2xl/toolbar:min-w-26"
                    data-active={activeFilterCount > 0 ? 'true' : undefined}
                  >
                    <FilterIcon data-icon="inline-start" />
                    <span className="hidden @2xl/toolbar:inline">Filters</span>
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
                  clearSearch()
                  setFilters(defaultGalleryFilters)
                }}
              />
            </PopoverContent>
          </Popover>
          <DropdownMenu>
            <Tooltip>
              <TooltipTrigger asChild>
                <DropdownMenuTrigger asChild>
                  <Button variant="outline" size="icon-xs" aria-label="Gallery actions">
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
          {viewControls}
        </div>
      </div>
      <ActiveFilterBadges
        filters={filters}
        categories={categories}
        privacyMode={privacyMode}
        search={searchDraft}
        onClearSearch={clearSearch}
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
          <Button variant="ghost" size="sm" onClick={onReset}>
            Reset
          </Button>
        )}
      </div>
      <FilterField label="Sort">
        <Select
          value={filters.sort}
          onValueChange={(sort) => {
            // SAFETY: the select options above enumerate exactly the GalleryFilters['sort'] variants
            updateFilters({ sort: sort as GalleryFilters['sort'] })
          }}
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
          onValueChange={(createdWithin) => {
            // SAFETY: the select options above enumerate exactly the GalleryFilters['createdWithin'] variants
            updateFilters({ createdWithin: createdWithin as GalleryFilters['createdWithin'] })
          }}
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
          onValueChange={(categoryMode) => {
            // SAFETY: the select options above enumerate exactly the GalleryFilters['categoryMode'] variants
            updateFilters({ categoryMode: categoryMode as GalleryFilters['categoryMode'] })
          }}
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

/**
 * The gallery's view switches: grid or single-image mode, the privacy eye, and the inspector
 * toggle. They sit at the end of the gallery's own toolbar, the only place they apply.
 */
export const GalleryViewControls = memo(function GalleryViewControls({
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
}): React.JSX.Element {
  const InspectorToggleIcon = inspectorOpen ? PanelRightCloseIcon : PanelRightOpenIcon
  const privacyLabel = privacyMode ? 'Show private gallery details' : 'Hide private gallery details'
  return (
    <div className="flex items-center gap-1.5">
      <div aria-hidden role="separator" className="mx-0.5 h-5 w-px shrink-0 bg-border" />
      <ToggleGroup
        type="single"
        value={mode}
        onValueChange={(value) => {
          if (!value) return
          // SAFETY: the toggle items above enumerate exactly the GalleryMode variants
          setMode(value as GalleryMode)
        }}
        variant="outline"
        size="sm"
        aria-label="Gallery mode"
        className="h-[30px] overflow-hidden rounded-item [&_[data-slot=toggle-group-item]]:h-[30px]"
      >
        {/* Icons only while the toolbar is narrow. */}
        <ToggleGroupItem value="grid" aria-label="Grid mode">
          <Grid2X2Icon data-icon="inline-start" />
          <span className="hidden @3xl/toolbar:inline">Grid</span>
        </ToggleGroupItem>
        <ToggleGroupItem value="gallery" aria-label="Gallery mode">
          <ImageIcon data-icon="inline-start" />
          <span className="hidden @3xl/toolbar:inline">Gallery</span>
        </ToggleGroupItem>
      </ToggleGroup>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            variant={privacyMode ? 'secondary' : 'ghost'}
            size="icon-xs"
            className="w-[30px]"
            onClick={() => setPrivacyMode(!privacyMode)}
            aria-pressed={privacyMode}
            aria-label={privacyLabel}
          >
            {privacyMode ? <EyeOffIcon /> : <EyeIcon />}
          </Button>
        </TooltipTrigger>
        <TooltipContent>{privacyLabel}</TooltipContent>
      </Tooltip>
      <Tooltip>
        <TooltipTrigger asChild>
          <span>
            <Button
              variant={inspectorOpen ? 'secondary' : 'ghost'}
              size="icon-xs"
              className="w-[30px]"
              onClick={onInspect}
              disabled={inspectorDisabled}
              aria-pressed={inspectorOpen}
              aria-label="Inspector"
            >
              <InspectorToggleIcon />
            </Button>
          </span>
        </TooltipTrigger>
        <TooltipContent>
          {inspectorDisabled ? 'Select an image to inspect' : 'Toggle inspector'}
        </TooltipContent>
      </Tooltip>
    </div>
  )
})

function countActiveFilters(filters: GalleryFilters): number {
  let count = 0
  if (filters.sort !== defaultGalleryFilters.sort) count += 1
  if (filters.createdWithin !== defaultGalleryFilters.createdWithin) count += 1
  if (filters.categoryMode !== defaultGalleryFilters.categoryMode) count += 1
  if (filters.categoryIds.length > 0) count += filters.categoryIds.length
  return count
}

export function GalleryActionsMenu({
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
  const categoryTitles = new Map(categories.map((category) => [category.id, category.title]))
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
    const title = categoryTitles.get(categoryId) ?? categoryId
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
