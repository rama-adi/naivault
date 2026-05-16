/* eslint-disable react-hooks/set-state-in-effect */
import {
  ArrowDown01Icon,
  ArrowDownAZIcon,
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  RefreshCwIcon,
  SearchIcon,
  TagsIcon
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'
import type { Caption } from '../../../shared'
import { GalleryView } from '../components/gallery-view'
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
import { ScrollArea } from '../components/ui/scroll-area'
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
import { errorMessage } from '../lib/session-utils'
import { usePrivacyMode } from '../stores/privacy-mode'
import { useVaultSession } from './session'

interface TagSummary {
  type: string
  text: string
  normalizedText: string
  imageCount: number
  imageIds: string[]
}

type TagsStatus = 'idle' | 'loading' | 'ready' | 'error'
type TagSortMode = 'alpha' | 'count'

export function TagsPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  const [tags, setTags] = useState<TagSummary[]>([])
  const [status, setStatus] = useState<TagsStatus>('idle')
  const [error, setError] = useState<string | null>(null)
  const [search, setSearch] = useState('')
  const [selectedTagKey, setSelectedTagKey] = useState<string | null>(null)
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const [tagReloadKey, setTagReloadKey] = useState(0)
  const [capped, setCapped] = useState(false)
  const [sortMode, setSortMode] = useState<TagSortMode>('alpha')
  const [privacyMode] = usePrivacyMode()

  const loadTags = useCallback(async (): Promise<void> => {
    if (!session) return
    setStatus('loading')
    setError(null)
    try {
      const captions = await window.naivault.loadCaptions(session.id)
      setTags(buildTagSummaries(captions))
      setCapped(false)
      setStatus('ready')
    } catch (loadError) {
      setError(errorMessage(loadError))
      setStatus('error')
    }
  }, [session])

  useEffect(() => {
    void loadTags()
  }, [loadTags, tagReloadKey])

  const filteredTags = useMemo(() => {
    const query = search.trim().toLowerCase()
    if (!query) return tags
    return tags.filter(
      (tag) =>
        tag.normalizedText.includes(query) || tagLabel(tag.type).toLowerCase().includes(query)
    )
  }, [search, tags])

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
  const hasSearch = search.trim().length > 0
  const isInitialLoading = status === 'loading' && tags.length === 0

  if (!session) {
    return (
      <Empty className="min-h-[calc(100svh-6rem)] border">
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
    <section className="flex h-[calc(100svh-6rem)] min-h-0 flex-col gap-3 overflow-hidden">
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
              onClick={() => setTagReloadKey((current) => current + 1)}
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
            <ScrollArea className="min-h-0 flex-1 overflow-hidden [&_[data-slot=scroll-area-viewport]]:overflow-x-hidden [&_[data-slot=scroll-area-viewport]>div]:!block [&_[data-slot=scroll-area-viewport]>div]:!w-full [&_[data-slot=scroll-area-viewport]>div]:min-w-0">
              <SidebarMenu className="pr-3">
                {groupedTags.map(([label, groupTagsValue]) => (
                  <div key={label} className="mb-3 flex min-w-0 flex-col gap-1">
                    <p className="px-2 text-xs font-medium text-muted-foreground">{label}</p>
                    {groupTagsValue.map((tag) => (
                      <SidebarMenuItem key={tagKey(tag)} className="min-w-0">
                        <SidebarMenuButton
                          isActive={tagKey(tag) === selectedTagKey}
                          className="w-full min-w-0 pr-8"
                          onClick={() => setSelectedTagKey(tagKey(tag))}
                        >
                          <PrivacyText hidden={privacyMode} className="min-w-0 flex-1">
                            {tag.text}
                          </PrivacyText>
                        </SidebarMenuButton>
                        <SidebarMenuBadge>{tag.imageCount}</SidebarMenuBadge>
                      </SidebarMenuItem>
                    ))}
                  </div>
                ))}
                {isInitialLoading && groupedTags.length === 0 && (
                  <>
                    <SidebarMenuSkeleton />
                    <SidebarMenuSkeleton />
                    <SidebarMenuSkeleton />
                  </>
                )}
              </SidebarMenu>
            </ScrollArea>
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
            <Empty className="min-h-[calc(100svh-6rem)] border">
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

function buildTagSummaries(captions: Caption[]): TagSummary[] {
  const imageIdsByTag = new Map<string, Set<string>>()
  const textByTag = new Map<string, { type: string; text: string; normalizedText: string }>()
  for (const caption of captions) {
    const normalizedText = caption.normalizedText || caption.text.trim().toLowerCase()
    const key = `${caption.type}:${normalizedText}`
    textByTag.set(key, { type: caption.type, text: caption.text, normalizedText })
    if (caption.imageId) {
      if (!imageIdsByTag.has(key)) imageIdsByTag.set(key, new Set())
      imageIdsByTag.get(key)?.add(caption.imageId)
    }
  }
  return [...textByTag.entries()]
    .map(([key, tag]) => ({
      ...tag,
      imageCount: imageIdsByTag.get(key)?.size ?? 0,
      imageIds: [...(imageIdsByTag.get(key) ?? [])]
    }))
    .filter((tag) => tag.imageCount > 0)
    .sort((a, b) => tagTypeOrder(a.type) - tagTypeOrder(b.type) || a.text.localeCompare(b.text))
}

function groupTags(tags: TagSummary[]): Array<[string, TagSummary[]]> {
  const groups = new Map<string, TagSummary[]>()
  for (const tag of tags) {
    const label = tagLabel(tag.type)
    groups.set(label, [...(groups.get(label) ?? []), tag])
  }
  return [...groups.entries()]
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
