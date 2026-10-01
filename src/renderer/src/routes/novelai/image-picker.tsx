import { useVirtualizer } from '@tanstack/react-virtual'
import { CheckIcon, FolderOpenIcon, ImageIcon, Loader2Icon, SearchIcon } from 'lucide-react'
import { useEffect, useMemo, useRef, useState } from 'react'
import type { Category, TagSummary, Thumbnail } from '../../../../shared'
import { PrivacyText } from '../../components/privacy-text'
import { Button } from '../../components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '../../components/ui/dialog'
import { Input } from '../../components/ui/input'
import { ToggleGroup, ToggleGroupItem } from '../../components/ui/toggle-group'
import { cn } from '../../lib/utils'
import { ensureAllGalleryItems, useGalleryCache, useGalleryItems } from '../../stores/gallery-cache'
import { usePrivacyMode } from '../../stores/privacy-mode'
import { ensureTagsCache, useTagImageIds, useTagsCache } from '../../stores/tags-cache'
import { PRIVATE_THUMBNAIL_IMAGE_CLASS, thumbnailLabel, thumbnailSourceUrl } from '../gallery/utils'

const TILE_MIN_SIZE = 128
const TILE_GAP = 8
/** Long tag lists are cut here; searching narrows them instead of scrolling thousands. */
const MAX_LISTED_TAGS = 200

export interface ImagePickerProps {
  open: boolean
  sessionId: string
  categories: Category[]
  multiple: boolean
  title: string
  description: string
  /** The confirm button's verb, e.g. "Insert". */
  confirmLabel: string
  onPick: (imageIds: string[]) => void
  onCancel: () => void
  /** Offered when the operating system's file dialog is an alternative. */
  onBrowseSystem?: () => void
  /** Focus to restore on close; defaults to the element that was focused before. */
  onCloseAutoFocus?: (event: Event) => void
}

type ListMode = 'categories' | 'tags'

type Scope =
  | { kind: 'all' }
  | { kind: 'uncategorized' }
  | { kind: 'category'; id: string }
  | { kind: 'tag'; key: string; tag: TagSummary }

/**
 * A deliberately small vault browser, shown like a file picker: a category or tag list
 * on the left, a thumbnail grid on the right. Picking never changes the vault.
 */
export function ImagePicker({
  open,
  onCancel,
  onCloseAutoFocus,
  ...props
}: ImagePickerProps): React.JSX.Element {
  return (
    <Dialog open={open} onOpenChange={(next) => !next && onCancel()}>
      <DialogContent
        className="flex h-[min(760px,88vh)] w-[min(1080px,94vw)] max-w-none flex-col gap-0 overflow-hidden p-0 sm:max-w-none"
        onCloseAutoFocus={onCloseAutoFocus}
      >
        {/* Mounted per open, so every open starts with a fresh selection and search. */}
        {open && <PickerBody onCancel={onCancel} {...props} />}
      </DialogContent>
    </Dialog>
  )
}

function PickerBody({
  sessionId,
  categories,
  multiple,
  title,
  description,
  confirmLabel,
  onPick,
  onCancel,
  onBrowseSystem
}: Omit<ImagePickerProps, 'open' | 'onCloseAutoFocus'>): React.JSX.Element {
  const items = useGalleryItems(sessionId)
  const cache = useGalleryCache(sessionId)
  const [privacyMode] = usePrivacyMode()
  const [scope, setScope] = useState<Scope>({ kind: 'all' })
  const [selected, setSelected] = useState<string[]>([])

  useEffect(() => {
    void ensureAllGalleryItems(sessionId)
  }, [sessionId])

  // A tag's images load when it is picked; until then its scope shows as loading.
  const tagImages = useTagImageIds(sessionId, scope.kind === 'tag' ? scope.tag : null)
  const scopedItems = useMemo(
    () => filterByScope(items, scope, tagImages.imageIds),
    [items, scope, tagImages.imageIds]
  )
  // Selection survives moving between lists, but only items that still exist count.
  const selectedIds = useMemo(() => new Set(selected), [selected])

  const toggle = (item: Thumbnail): void => {
    setSelected((current) => {
      if (!multiple) return [item.imageId]
      return current.includes(item.imageId)
        ? current.filter((id) => id !== item.imageId)
        : [...current, item.imageId]
    })
  }
  const pick = (imageIds: string[]): void => {
    if (imageIds.length > 0) onPick(imageIds)
  }

  const count = selected.length
  const loadingFirstPage =
    (cache.loading && items.length === 0) ||
    (scope.kind === 'tag' && !tagImages.imageIds && !tagImages.error)

  return (
    <>
      <DialogHeader className="border-b px-5 py-4">
        <DialogTitle className="font-serif text-base">{title}</DialogTitle>
        <DialogDescription>{description}</DialogDescription>
      </DialogHeader>
      <div className="flex min-h-0 flex-1">
        <PickerSidebar
          sessionId={sessionId}
          items={items}
          categories={categories}
          scope={scope}
          onScopeChange={setScope}
          privacyMode={privacyMode}
        />
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          {loadingFirstPage ? (
            <div className="flex flex-1 items-center justify-center" role="status">
              <Loader2Icon className="size-5 animate-spin text-muted-foreground" aria-hidden />
              <span className="sr-only">Loading images</span>
            </div>
          ) : scopedItems.length === 0 ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 text-muted-foreground">
              <ImageIcon className="size-6" aria-hidden />
              <p className="text-sm">{cache.error ?? tagImages.error ?? 'No images here yet.'}</p>
            </div>
          ) : (
            <PickerGrid
              sessionId={sessionId}
              items={scopedItems}
              selectedIds={selectedIds}
              multiple={multiple}
              privacyMode={privacyMode}
              onToggle={toggle}
              onPick={(item) =>
                pick(multiple && selectedIds.has(item.imageId) ? selected : [item.imageId])
              }
              onConfirm={() => pick(selected)}
            />
          )}
        </div>
      </div>
      <DialogFooter className="m-0 items-center gap-2 rounded-none border-t px-5 py-3 sm:justify-between">
        {onBrowseSystem ? (
          <Button variant="ghost" onClick={onBrowseSystem}>
            <FolderOpenIcon data-icon="inline-start" />
            Browse your computer…
          </Button>
        ) : (
          <span />
        )}
        <div className="flex items-center gap-2">
          {multiple && count > 0 && (
            <span className="text-xs text-muted-foreground tabular-nums" aria-live="polite">
              {count} selected
            </span>
          )}
          <Button variant="outline" onClick={onCancel}>
            Cancel
          </Button>
          <Button onClick={() => pick(selected)} disabled={count === 0}>
            {count > 1 ? `${confirmLabel} ${count} images` : confirmLabel}
          </Button>
        </div>
      </DialogFooter>
    </>
  )
}

function PickerSidebar({
  sessionId,
  items,
  categories,
  scope,
  onScopeChange,
  privacyMode
}: {
  sessionId: string
  items: Thumbnail[]
  categories: Category[]
  scope: Scope
  onScopeChange: (scope: Scope) => void
  privacyMode: boolean
}): React.JSX.Element {
  const [mode, setMode] = useState<ListMode>('categories')
  const [query, setQuery] = useState('')
  const tags = useTagsCache(sessionId)
  const normalizedQuery = query.trim().toLowerCase()

  const counts = useMemo(() => countByCategory(items), [items])
  const listedCategories = useMemo(
    () => categories.filter((category) => category.title.toLowerCase().includes(normalizedQuery)),
    [categories, normalizedQuery]
  )
  const matchingTags = useMemo(
    () =>
      tags.tags
        .filter((tag) => tag.normalizedText.includes(normalizedQuery))
        .toSorted((first, second) => second.imageCount - first.imageCount),
    [normalizedQuery, tags.tags]
  )

  const switchMode = (next: string): void => {
    if (next !== 'categories' && next !== 'tags') return
    setMode(next)
    setQuery('')
    // Tags load on first use; the Categories list needs nothing beyond the session.
    if (next === 'tags') void ensureTagsCache(sessionId)
  }

  return (
    <nav
      className="flex w-60 shrink-0 flex-col gap-2 border-r bg-sidebar/40 p-3"
      aria-label="Browse images by"
    >
      <ToggleGroup
        type="single"
        value={mode}
        onValueChange={switchMode}
        variant="outline"
        size="sm"
        className="w-full"
        aria-label="List"
      >
        <ToggleGroupItem value="categories" className="flex-1">
          Categories
        </ToggleGroupItem>
        <ToggleGroupItem value="tags" className="flex-1">
          Tags
        </ToggleGroupItem>
      </ToggleGroup>
      <div className="relative">
        <SearchIcon
          className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground"
          aria-hidden
        />
        <Input
          type="search"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder={mode === 'tags' ? 'Search tags' : 'Search categories'}
          aria-label={mode === 'tags' ? 'Search tags' : 'Search categories'}
          className="h-8 pl-8"
        />
      </div>
      <ul className="-mx-1 flex min-h-0 flex-1 flex-col gap-px overflow-y-auto px-1">
        <ScopeRow
          label="All images"
          count={items.length}
          active={scope.kind === 'all'}
          onSelect={() => onScopeChange({ kind: 'all' })}
        />
        {mode === 'categories' ? (
          <>
            <ScopeRow
              label="Uncategorized"
              count={counts.uncategorized}
              active={scope.kind === 'uncategorized'}
              onSelect={() => onScopeChange({ kind: 'uncategorized' })}
            />
            {listedCategories.map((category) => (
              <ScopeRow
                key={category.id}
                label={category.title}
                count={counts.byId.get(category.id) ?? 0}
                active={scope.kind === 'category' && scope.id === category.id}
                privacyMode={privacyMode}
                onSelect={() => onScopeChange({ kind: 'category', id: category.id })}
              />
            ))}
            {listedCategories.length === 0 && normalizedQuery && (
              <EmptyListNote>No categories match.</EmptyListNote>
            )}
          </>
        ) : tags.status === 'loading' && tags.tags.length === 0 ? (
          <EmptyListNote>Loading tags…</EmptyListNote>
        ) : (
          <>
            {matchingTags.slice(0, MAX_LISTED_TAGS).map((tag) => (
              <ScopeRow
                key={tagKey(tag)}
                label={tag.text}
                count={tag.imageCount}
                active={scope.kind === 'tag' && scope.key === tagKey(tag)}
                privacyMode={privacyMode}
                onSelect={() => onScopeChange({ kind: 'tag', key: tagKey(tag), tag })}
              />
            ))}
            {matchingTags.length === 0 && (
              <EmptyListNote>{normalizedQuery ? 'No tags match.' : 'No tags yet.'}</EmptyListNote>
            )}
            {matchingTags.length > MAX_LISTED_TAGS && (
              <EmptyListNote>
                {`Showing the top ${MAX_LISTED_TAGS} of ${matchingTags.length}. Search to narrow.`}
              </EmptyListNote>
            )}
          </>
        )}
      </ul>
    </nav>
  )
}

function ScopeRow({
  label,
  count,
  active,
  privacyMode = false,
  onSelect
}: {
  label: string
  count: number
  active: boolean
  privacyMode?: boolean
  onSelect: () => void
}): React.JSX.Element {
  return (
    <li>
      <button
        type="button"
        onClick={onSelect}
        aria-current={active ? 'true' : undefined}
        className={cn(
          'flex h-8 w-full items-center gap-2 rounded-item px-2 text-left text-sm transition-colors duration-150 ease-soft hover:bg-sidebar-accent',
          active && 'bg-sidebar-accent font-medium text-sidebar-accent-foreground'
        )}
      >
        <PrivacyText hidden={privacyMode} className="min-w-0 flex-1">
          {label}
        </PrivacyText>
        <span className="shrink-0 text-xs text-muted-foreground tabular-nums">{count}</span>
      </button>
    </li>
  )
}

function EmptyListNote({ children }: { children: string }): React.JSX.Element {
  return <li className="px-2 py-3 text-xs text-muted-foreground">{children}</li>
}

function PickerGrid({
  sessionId,
  items,
  selectedIds,
  multiple,
  privacyMode,
  onToggle,
  onPick,
  onConfirm
}: {
  sessionId: string
  items: Thumbnail[]
  selectedIds: Set<string>
  multiple: boolean
  privacyMode: boolean
  onToggle: (item: Thumbnail) => void
  /** Double-click: choose this image (or the selection it belongs to) right away. */
  onPick: (item: Thumbnail) => void
  onConfirm: () => void
}): React.JSX.Element {
  const scrollRef = useRef<HTMLDivElement | null>(null)
  const [width, setWidth] = useState(0)
  const columns = Math.max(1, Math.floor((width + TILE_GAP) / (TILE_MIN_SIZE + TILE_GAP)))
  const tileSize = width > 0 ? (width - TILE_GAP * (columns - 1)) / columns : TILE_MIN_SIZE
  const rowCount = Math.ceil(items.length / columns)

  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual returns imperative instance methods that React Compiler cannot memoize.
  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => tileSize + TILE_GAP,
    overscan: 3,
    // Layout-free environments (tests) report 0; fall back to a typical dialog size.
    observeElementRect: (instance, callback) => {
      const element = instance.scrollElement
      if (!element) return undefined
      const measure = (): void => {
        const next = { width: element.clientWidth || 780, height: element.clientHeight || 560 }
        setWidth(next.width - 32)
        callback(next)
      }
      measure()
      const observer = new ResizeObserver(measure)
      observer.observe(element)
      return () => observer.disconnect()
    }
  })

  useEffect(() => {
    virtualizer.measure()
  }, [tileSize, virtualizer])

  return (
    <div
      ref={scrollRef}
      className="min-h-0 flex-1 overflow-y-auto p-4"
      role="listbox"
      aria-label="Images"
      aria-multiselectable={multiple || undefined}
      onKeyDown={(event) => {
        if (event.key !== 'Enter') return
        event.preventDefault()
        onConfirm()
      }}
    >
      <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map((row) => (
          <div
            key={row.key}
            className="absolute inset-x-0 flex"
            style={{ top: row.start, height: tileSize, gap: TILE_GAP }}
          >
            {items.slice(row.index * columns, row.index * columns + columns).map((item) => {
              const selected = selectedIds.has(item.imageId)
              return (
                <button
                  key={item.imageId}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  aria-label={privacyMode ? 'Hidden image' : thumbnailLabel(item)}
                  onClick={() => onToggle(item)}
                  onDoubleClick={() => onPick(item)}
                  className={cn(
                    'relative shrink-0 overflow-hidden rounded-item border bg-muted outline-none transition-[box-shadow,border-color] duration-150 ease-soft focus-visible:ring-3 focus-visible:ring-ring/50',
                    selected ? 'border-primary ring-2 ring-ring/50' : 'hover:border-ring/60'
                  )}
                  style={{ width: tileSize, height: tileSize }}
                  data-testid="picker-tile"
                >
                  <img
                    src={thumbnailSourceUrl(sessionId, item)}
                    alt=""
                    className={cn(
                      'size-full object-cover',
                      privacyMode && PRIVATE_THUMBNAIL_IMAGE_CLASS
                    )}
                    loading="lazy"
                    decoding="async"
                    draggable={false}
                  />
                  {selected && (
                    <span className="absolute top-1.5 right-1.5 flex size-5 items-center justify-center rounded-full bg-primary text-primary-foreground shadow animate-in zoom-in-50 duration-150">
                      <CheckIcon className="size-3.5" aria-hidden />
                    </span>
                  )}
                </button>
              )
            })}
          </div>
        ))}
      </div>
    </div>
  )
}

function filterByScope(
  items: Thumbnail[],
  scope: Scope,
  tagImageIds: string[] | undefined
): Thumbnail[] {
  switch (scope.kind) {
    case 'all':
      return items
    case 'uncategorized':
      return items.filter((item) => item.categories.length === 0)
    case 'category':
      return items.filter((item) => item.categories.some((category) => category.id === scope.id))
    case 'tag': {
      const ids = new Set(tagImageIds)
      return items.filter((item) => ids.has(item.imageId))
    }
  }
}

interface CategoryCounts {
  byId: Map<string, number>
  uncategorized: number
}

function countByCategory(items: Thumbnail[]): CategoryCounts {
  const byId = new Map<string, number>()
  let uncategorized = 0
  for (const item of items) {
    if (item.categories.length === 0) uncategorized += 1
    for (const category of item.categories) byId.set(category.id, (byId.get(category.id) ?? 0) + 1)
  }
  return { byId, uncategorized }
}

function tagKey(tag: TagSummary): string {
  return `${tag.type}:${tag.normalizedText}`
}
