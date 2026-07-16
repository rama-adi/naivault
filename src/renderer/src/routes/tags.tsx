import {
  ArrowDown01Icon,
  ArrowDownAZIcon,
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  RefreshCwIcon,
  SearchIcon,
  TagsIcon
} from 'lucide-react'
import { useVirtualizer } from '@tanstack/react-virtual'
import { useDeferredValue, useEffect, useMemo, useRef, useState } from 'react'
import type { TagSummary } from '../../../shared'
import { GalleryView } from './gallery/gallery-view'
import { Alert, AlertDescription, AlertTitle } from '../components/ui/alert'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../components/ui/empty'
import { Input } from '../components/ui/input'
import {
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton
} from '../components/ui/sidebar'
import { Skeleton } from '../components/ui/skeleton'
import { PrivacyText } from '../components/privacy-text'
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { usePrivacyMode } from '../stores/privacy-mode'
import { useTagsCache, ensureTagsCache, reloadTagsCache } from '../stores/tags-cache'
import { useVaultSession } from './session'

type TagSortMode = 'alpha' | 'count'

type TagRow =
  | {
      kind: 'header'
      key: string
      label: string
    }
  | {
      kind: 'tag'
      key: string
      tag: TagSummary
    }

const TAG_ROW_FALLBACK_LIMIT = 30

export function TagsPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  const { tags: rawTags, status, error } = useTagsCache(session?.id ?? '')
  const [search, setSearch] = useState('')
  const [selectedTagKey, setSelectedTagKey] = useState<string | null>(null)
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const capped = false
  const [sortMode, setSortMode] = useState<TagSortMode>('alpha')
  const [privacyMode] = usePrivacyMode()
  const deferredSearch = useDeferredValue(search)
  const tagListRef = useRef<HTMLDivElement>(null)

  const tags = rawTags

  useEffect(() => {
    if (session && status === 'idle') {
      void ensureTagsCache(session.id)
    }
  }, [session, status])

  const filteredTags = useMemo(() => {
    const query = deferredSearch.trim().toLowerCase()
    if (!query) return tags
    return tags.filter(
      (tag) =>
        tag.normalizedText.includes(query) || tagLabel(tag.type).toLowerCase().includes(query)
    )
  }, [deferredSearch, tags])

  const sortedTags = useMemo(() => {
    if (sortMode === 'alpha') return filteredTags
    return [...filteredTags].sort(
      (a, b) =>
        tagTypeOrder(a.type) - tagTypeOrder(b.type) ||
        b.imageCount - a.imageCount ||
        a.text.localeCompare(b.text)
    )
  }, [filteredTags, sortMode])

  useEffect(() => {
    if (status !== 'ready') return
    if (sortedTags.length === 0) {
      if (selectedTagKey !== null) setSelectedTagKey(null)
      return
    }
    const hasSelected = sortedTags.some((tag) => tagKey(tag) === selectedTagKey)
    if (!hasSelected) setSelectedTagKey(tagKey(sortedTags[0]))
  }, [sortedTags, selectedTagKey, status])

  const selectedTag =
    sortedTags.find((tag) => tagKey(tag) === selectedTagKey) ?? sortedTags[0] ?? null
  const groupedTags = useMemo(() => groupTags(sortedTags), [sortedTags])
  const tagRows = useMemo(() => flattenTagGroups(groupedTags), [groupedTags])
  // TanStack Virtual intentionally returns live instance methods; keep this hook local.
  // eslint-disable-next-line react-hooks/incompatible-library
  const tagRowVirtualizer = useVirtualizer({
    count: tagRows.length,
    getScrollElement: () => tagListRef.current,
    initialRect: { width: 320, height: 600 },
    estimateSize: (index) => (tagRows[index]?.kind === 'header' ? 28 : 32),
    overscan: 10
  })
  const renderedTagRows = tagRowVirtualizer.getVirtualItems()
  const fallbackTagRows = useMemo(() => {
    let start = 0
    return tagRows.slice(0, TAG_ROW_FALLBACK_LIMIT).map((row, index) => {
      const virtualRow = { index, key: row.key, start }
      start += row.kind === 'header' ? 28 : 32
      return virtualRow
    })
  }, [tagRows])
  const visibleTagRows = renderedTagRows.length > 0 ? renderedTagRows : fallbackTagRows
  const hasSearch = search.trim().length > 0
  const isInitialLoading = status === 'loading' && tags.length === 0

  if (!session) {
    return (
      <Empty className="min-h-full border">
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <TagsIcon />
          </EmptyMedia>
          <EmptyTitle>No active vault session</EmptyTitle>
          <EmptyDescription>Unlock a vault before browsing tags.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    )
  }

  return (
    <section className="flex h-full min-h-0 flex-col gap-3 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon"
                onClick={() => setSidebarOpen((current) => !current)}
                aria-label={sidebarOpen ? 'Hide tag sidebar' : 'Tags'}
              >
                {sidebarOpen ? <PanelLeftCloseIcon /> : <PanelLeftOpenIcon />}
              </Button>
            </TooltipTrigger>
            <TooltipContent>{sidebarOpen ? 'Hide tag list' : 'Show tag list'}</TooltipContent>
          </Tooltip>
          <div>
            <h1 className="text-lg font-semibold">All Tags</h1>
            <p className="text-xs text-muted-foreground">{tags.length} indexed tags</p>
          </div>
        </div>
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="outline"
              size="sm"
              onClick={() => void reloadTagsCache(session.id)}
              disabled={status === 'loading'}
            >
              <RefreshCwIcon
                data-icon="inline-start"
                className={status === 'loading' ? 'animate-spin' : undefined}
              />
              Resync
            </Button>
          </TooltipTrigger>
          <TooltipContent>Reload tags from vault</TooltipContent>
        </Tooltip>
      </div>

      {capped && (
        <Alert variant="destructive">
          <AlertTitle>Tag index may be incomplete</AlertTitle>
          <AlertDescription>
            This vault is large enough that the renderer-side aggregation hit a safety cap. Some
            tags may show lower counts than reality.
          </AlertDescription>
        </Alert>
      )}

      <div
        className={
          'grid min-h-0 flex-1 gap-4 ' +
          (sidebarOpen ? 'md:grid-cols-[minmax(16rem,20rem)_minmax(0,1fr)]' : 'grid-cols-1')
        }
      >
        {sidebarOpen && (
          <aside className="flex h-full min-h-0 min-w-0 flex-col gap-3 overflow-hidden rounded-lg border p-3">
            <div className="flex w-full min-w-0 items-center gap-2">
              <div className="relative min-w-0 flex-1">
                <SearchIcon className="pointer-events-none absolute left-2 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  value={search}
                  onChange={(event) => setSearch(event.target.value)}
                  className="w-full pl-8"
                  placeholder="Search tags"
                  aria-label="Search tags"
                />
              </div>
              <Tooltip>
                <TooltipTrigger asChild>
                  <Button
                    variant="outline"
                    size="icon"
                    className="shrink-0"
                    onClick={() =>
                      setSortMode((current) => (current === 'alpha' ? 'count' : 'alpha'))
                    }
                    aria-label={
                      sortMode === 'alpha' ? 'Sort tags by image count' : 'Sort tags alphabetically'
                    }
                  >
                    {sortMode === 'alpha' ? <ArrowDownAZIcon /> : <ArrowDown01Icon />}
                  </Button>
                </TooltipTrigger>
                <TooltipContent>
                  {sortMode === 'alpha' ? 'Sort by image count' : 'Sort alphabetically'}
                </TooltipContent>
              </Tooltip>
            </div>
            {isInitialLoading && (
              <div role="status" aria-label="Loading tags" className="flex flex-col gap-1">
                {Array.from({ length: 6 }).map((_, index) => (
                  <Skeleton key={index} className="h-8 rounded-md" />
                ))}
              </div>
            )}
            {status === 'error' && (
              <Alert variant="destructive">
                <AlertTitle>Failed to load tags</AlertTitle>
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            {status !== 'loading' && filteredTags.length === 0 && (
              <Empty className="min-h-40 border">
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    {hasSearch ? <SearchIcon /> : <TagsIcon />}
                  </EmptyMedia>
                  <EmptyTitle>{hasSearch ? 'No tags found' : 'No tags yet'}</EmptyTitle>
                  <EmptyDescription>
                    {hasSearch
                      ? 'Try a different search term.'
                      : 'Tags will appear here as you add images.'}
                  </EmptyDescription>
                </EmptyHeader>
              </Empty>
            )}
            <div ref={tagListRef} className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden pr-3">
              <SidebarMenu
                className="relative"
                style={{ height: `${tagRowVirtualizer.getTotalSize()}px` }}
              >
                {visibleTagRows.map((virtualRow) => {
                  const row = tagRows[virtualRow.index]
                  if (!row) return null

                  return row.kind === 'header' ? (
                    <SidebarMenuItem
                      key={row.key}
                      className="absolute left-0 top-0 w-full min-w-0"
                      style={{ transform: `translateY(${virtualRow.start}px)` }}
                    >
                      <p className="px-2 py-1 text-xs font-medium text-muted-foreground">
                        {row.label}
                      </p>
                    </SidebarMenuItem>
                  ) : (
                    <SidebarMenuItem
                      key={row.key}
                      className="absolute left-0 top-0 w-full min-w-0"
                      style={{ transform: `translateY(${virtualRow.start}px)` }}
                    >
                      <SidebarMenuButton
                        isActive={tagKey(row.tag) === selectedTagKey}
                        className="w-full min-w-0 pr-8"
                        onClick={() => setSelectedTagKey(tagKey(row.tag))}
                      >
                        <PrivacyText hidden={privacyMode} className="min-w-0 flex-1">
                          {row.tag.text}
                        </PrivacyText>
                      </SidebarMenuButton>
                      <SidebarMenuBadge>{row.tag.imageCount}</SidebarMenuBadge>
                    </SidebarMenuItem>
                  )
                })}
                {isInitialLoading && groupedTags.length === 0 && (
                  <>
                    <SidebarMenuSkeleton />
                    <SidebarMenuSkeleton />
                    <SidebarMenuSkeleton />
                  </>
                )}
              </SidebarMenu>
            </div>
          </aside>
        )}

        <div className="flex min-h-0 min-w-0 flex-col">
          {selectedTag ? (
            <GalleryView
              key={tagKey(selectedTag)}
              title={selectedTag.text}
              titleBadge={<Badge variant="secondary">{selectedTag.imageCount} tagged</Badge>}
              sessionId={session.id}
              categories={categories}
              onCategoriesChanged={reloadCategories}
              imageIds={selectedTag.imageIds}
              tagFilter={{ type: selectedTag.type, text: selectedTag.text }}
              className="h-full"
            />
          ) : (
            <Empty className="min-h-full border">
              <EmptyHeader>
                <EmptyMedia variant="icon">
                  <TagsIcon />
                </EmptyMedia>
                <EmptyTitle>Select a tag</EmptyTitle>
                <EmptyDescription>Choose a caption tag to open its gallery.</EmptyDescription>
              </EmptyHeader>
            </Empty>
          )}
        </div>
      </div>
    </section>
  )
}

function groupTags(tags: TagSummary[]): Array<[string, TagSummary[]]> {
  const groups = new Map<string, TagSummary[]>()
  for (const tag of tags) {
    const label = tagLabel(tag.type)
    groups.set(label, [...(groups.get(label) ?? []), tag])
  }
  return [...groups.entries()]
}

function flattenTagGroups(groups: Array<[string, TagSummary[]]>): TagRow[] {
  return groups.flatMap(([label, tags]) => [
    { kind: 'header', key: `header:${label}`, label },
    ...tags.map((tag) => ({ kind: 'tag' as const, key: tagKey(tag), tag }))
  ])
}

function tagLabel(type: string): string {
  if (type === 'generic') return 'Generic Tags'
  if (type === 'chara') return 'Character Tags'
  return `${type.charAt(0).toUpperCase()}${type.slice(1)} Tags`
}

function tagTypeOrder(type: string): number {
  if (type === 'generic') return 0
  if (type === 'chara') return 1
  return 2
}

function tagKey(tag: Pick<TagSummary, 'type' | 'normalizedText'>): string {
  return `${tag.type}:${tag.normalizedText}`
}
