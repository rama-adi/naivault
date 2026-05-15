/* eslint-disable react-hooks/set-state-in-effect */
import {
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  RefreshCwIcon,
  SearchIcon,
  TagsIcon
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'
import type { Caption, Thumbnail } from '../../../shared'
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
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { errorMessage } from '../lib/session-utils'
import { useVaultSession } from './session'

interface TagSummary {
  type: string
  text: string
  normalizedText: string
  imageCount: number
}

type TagsStatus = 'idle' | 'loading' | 'ready' | 'error'

const TAG_PAGE_LIMIT = 200
const TAG_PAGE_SAFETY_CAP = 200

export function TagsPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  const [tags, setTags] = useState<TagSummary[]>([])
  const [status, setStatus] = useState<TagsStatus>('idle')
  const [error, setError] = useState<string | null>(null)
  const [search, setSearch] = useState('')
  const [selectedTagKey, setSelectedTagKey] = useState<string | null>(null)
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const [reloadKey, setReloadKey] = useState(0)
  const [capped, setCapped] = useState(false)

  const loadTags = useCallback(async (): Promise<void> => {
    if (!session) return
    setStatus('loading')
    setError(null)
    try {
      const [captions, scan] = await Promise.all([
        window.naivault.loadCaptions(session.id),
        loadAllThumbnails(session.id)
      ])
      setTags(buildTagSummaries(captions, scan.items))
      setCapped(scan.capped)
      setStatus('ready')
    } catch (loadError) {
      setError(errorMessage(loadError))
      setStatus('error')
    }
  }, [session])

  useEffect(() => {
    void loadTags()
  }, [loadTags, reloadKey])

  const filteredTags = useMemo(() => {
    const query = search.trim().toLowerCase()
    if (!query) return tags
    return tags.filter(
      (tag) =>
        tag.normalizedText.includes(query) || tagLabel(tag.type).toLowerCase().includes(query)
    )
  }, [search, tags])

  useEffect(() => {
    if (status !== 'ready') return
    if (filteredTags.length === 0) {
      if (selectedTagKey !== null) setSelectedTagKey(null)
      return
    }
    const hasSelected = filteredTags.some((tag) => tagKey(tag) === selectedTagKey)
    if (!hasSelected) setSelectedTagKey(tagKey(filteredTags[0]))
  }, [filteredTags, selectedTagKey, status])

  const selectedTag =
    filteredTags.find((tag) => tagKey(tag) === selectedTagKey) ?? filteredTags[0] ?? null
  const groupedTags = useMemo(() => groupTags(filteredTags), [filteredTags])
  const hasSearch = search.trim().length > 0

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
    <section className="flex min-h-[calc(100svh-6rem)] flex-col gap-3">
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
              onClick={() => setReloadKey((current) => current + 1)}
              disabled={status === 'loading'}
            >
              <RefreshCwIcon data-icon="inline-start" />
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
          <aside className="flex min-h-0 flex-col gap-3 rounded-lg border p-3">
            <div className="relative w-full min-w-0">
              <SearchIcon className="pointer-events-none absolute left-2 top-1/2 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                value={search}
                onChange={(event) => setSearch(event.target.value)}
                className="w-full pl-8"
                placeholder="Search tags"
                aria-label="Search tags"
              />
            </div>
            {status === 'loading' && (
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
            {status === 'ready' && filteredTags.length === 0 && (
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
            <ScrollArea className="min-h-0 flex-1">
              <SidebarMenu className="pr-3">
                {groupedTags.map(([label, groupTagsValue]) => (
                  <div key={label} className="mb-3 flex flex-col gap-1">
                    <p className="px-2 text-xs font-medium text-muted-foreground">{label}</p>
                    {groupTagsValue.map((tag) => (
                      <SidebarMenuItem key={tagKey(tag)}>
                        <SidebarMenuButton
                          isActive={tagKey(tag) === selectedTagKey}
                          onClick={() => setSelectedTagKey(tagKey(tag))}
                        >
                          <span className="min-w-0 truncate">{tag.text}</span>
                        </SidebarMenuButton>
                        <SidebarMenuBadge>{tag.imageCount}</SidebarMenuBadge>
                      </SidebarMenuItem>
                    ))}
                  </div>
                ))}
                {status === 'loading' && groupedTags.length === 0 && (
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

        <div className="min-w-0">
          {selectedTag ? (
            <GalleryView
              key={`${tagKey(selectedTag)}-${reloadKey}`}
              title={selectedTag.text}
              titleBadge={<Badge variant="secondary">{selectedTag.imageCount} tagged</Badge>}
              sessionId={session.id}
              categories={categories}
              onCategoriesChanged={reloadCategories}
              tagFilter={{ type: selectedTag.type, text: selectedTag.text }}
              reloadKey={reloadKey}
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

interface TagScanResult {
  items: Thumbnail[]
  capped: boolean
}

async function loadAllThumbnails(sessionId: string): Promise<TagScanResult> {
  const items: Thumbnail[] = []
  let offset = 0
  for (let index = 0; index < TAG_PAGE_SAFETY_CAP; index += 1) {
    const page = await window.naivault.loadThumbnailPage({
      sessionId,
      limit: TAG_PAGE_LIMIT,
      offset
    })
    items.push(...page.items)
    if (typeof page.nextOffset === 'number') {
      offset = page.nextOffset
      continue
    }
    const nextOffset = page.offset + page.items.length
    if (
      page.items.length < page.limit ||
      (typeof page.total === 'number' && nextOffset >= page.total)
    ) {
      return { items, capped: false }
    }
    offset = nextOffset
  }
  return { items, capped: true }
}

function buildTagSummaries(captions: Caption[], thumbnails: Thumbnail[]): TagSummary[] {
  const imageIdsByTag = new Map<string, Set<string>>()
  const textByTag = new Map<string, { type: string; text: string; normalizedText: string }>()
  for (const caption of captions) {
    const normalizedText = caption.normalizedText || caption.text.trim().toLowerCase()
    const key = `${caption.type}:${normalizedText}`
    textByTag.set(key, { type: caption.type, text: caption.text, normalizedText })
  }
  for (const thumbnail of thumbnails) {
    for (const caption of thumbnail.captions) {
      const normalizedText = caption.normalizedText || caption.text.trim().toLowerCase()
      const key = `${caption.type}:${normalizedText}`
      if (!imageIdsByTag.has(key)) imageIdsByTag.set(key, new Set())
      imageIdsByTag.get(key)?.add(thumbnail.imageId)
      textByTag.set(key, { type: caption.type, text: caption.text, normalizedText })
    }
  }
  return [...textByTag.entries()]
    .map(([key, tag]) => ({
      ...tag,
      imageCount: imageIdsByTag.get(key)?.size ?? 0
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
