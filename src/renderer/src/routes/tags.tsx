/* eslint-disable react-hooks/set-state-in-effect */
import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  RefreshCwIcon,
  SearchIcon,
  TagsIcon
} from 'lucide-react'
import type { Caption, Thumbnail } from '../../../shared'
import { GalleryView } from '../components/gallery-view'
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
import { Skeleton } from '../components/ui/skeleton'
import { errorMessage } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { useVaultSession } from './session'

interface TagSummary {
  type: string
  text: string
  normalizedText: string
  imageCount: number
}

type TagsStatus = 'idle' | 'loading' | 'ready' | 'error'

export function TagsPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  const [tags, setTags] = useState<TagSummary[]>([])
  const [status, setStatus] = useState<TagsStatus>('idle')
  const [error, setError] = useState<string | null>(null)
  const [search, setSearch] = useState('')
  const [selectedTagKey, setSelectedTagKey] = useState<string | null>(null)
  const [sidebarOpen, setSidebarOpen] = useState(true)
  const [reloadKey, setReloadKey] = useState(0)

  const loadTags = useCallback(async (): Promise<void> => {
    if (!session) return
    setStatus('loading')
    setError(null)
    try {
      const [captions, thumbnails] = await Promise.all([
        window.naivault.loadCaptions(session.id),
        loadAllThumbnails(session.id)
      ])
      setTags(buildTagSummaries(captions, thumbnails))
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

  const selectedTag =
    filteredTags.find((tag) => tagKey(tag) === selectedTagKey) ?? filteredTags[0] ?? null
  const groupedTags = groupTags(filteredTags)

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
    <section className="grid min-h-[calc(100svh-6rem)] grid-cols-1 gap-4 lg:grid-cols-[minmax(16rem,20rem)_minmax(0,1fr)]">
      {sidebarOpen && (
        <aside className="flex min-h-0 flex-col gap-3 rounded-lg border p-3">
          <div className="flex items-center justify-between gap-2">
            <div>
              <h1 className="text-lg font-semibold">All Tags</h1>
              <p className="text-xs text-muted-foreground">{tags.length} indexed tags</p>
            </div>
            <Button
              variant="ghost"
              size="icon"
              onClick={() => setSidebarOpen(false)}
              aria-label="Hide tag sidebar"
            >
              <PanelLeftCloseIcon />
            </Button>
          </div>
          <div className="relative">
            <SearchIcon className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={search}
              onChange={(event) => setSearch(event.target.value)}
              className="pl-8"
              placeholder="Search tags"
              aria-label="Search tags"
            />
          </div>
          <Button
            variant="outline"
            size="sm"
            onClick={() => setReloadKey((current) => current + 1)}
            disabled={status === 'loading'}
          >
            <RefreshCwIcon data-icon="inline-start" />
            Resync
          </Button>
          {status === 'loading' && <Skeleton className="h-40 rounded-md" />}
          {status === 'error' && <Badge variant="destructive">{error}</Badge>}
          {status === 'ready' && filteredTags.length === 0 && (
            <Empty className="min-h-40 border">
              <EmptyHeader>
                <EmptyMedia variant="icon">
                  <TagsIcon />
                </EmptyMedia>
                <EmptyTitle>No tags</EmptyTitle>
                <EmptyDescription>No caption tag matches this search.</EmptyDescription>
              </EmptyHeader>
            </Empty>
          )}
          <ScrollArea className="min-h-0 flex-1">
            <div className="flex flex-col gap-4 pr-3">
              {groupedTags.map(([label, groupTags]) => (
                <div key={label} className="flex flex-col gap-1">
                  <p className="text-xs font-medium text-muted-foreground">{label}</p>
                  {groupTags.map((tag) => (
                    <button
                      key={tagKey(tag)}
                      type="button"
                      className={cn(
                        'flex items-center justify-between gap-3 rounded-md px-2 py-1.5 text-left text-sm hover:bg-accent',
                        tagKey(tag) === selectedTagKey && 'bg-accent text-accent-foreground'
                      )}
                      onClick={() => setSelectedTagKey(tagKey(tag))}
                    >
                      <span className="truncate">{tag.text}</span>
                      <Badge variant="secondary">{tag.imageCount}</Badge>
                    </button>
                  ))}
                </div>
              ))}
            </div>
          </ScrollArea>
        </aside>
      )}

      <div className="min-w-0">
        {!sidebarOpen && (
          <Button variant="outline" size="sm" className="mb-3" onClick={() => setSidebarOpen(true)}>
            <PanelLeftOpenIcon data-icon="inline-start" />
            Tags
          </Button>
        )}
        {selectedTag ? (
          <GalleryView
            key={`${tagKey(selectedTag)}-${reloadKey}`}
            title={selectedTag.text}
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
    </section>
  )
}

async function loadAllThumbnails(sessionId: string): Promise<Thumbnail[]> {
  const items: Thumbnail[] = []
  let offset = 0
  for (let index = 0; index < 20; index += 1) {
    const page = await window.naivault.loadThumbnailPage({ sessionId, limit: 200, offset })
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
      break
    }
    offset = nextOffset
  }
  return items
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
