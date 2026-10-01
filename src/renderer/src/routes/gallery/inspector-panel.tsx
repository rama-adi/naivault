/* eslint-disable react-hooks/set-state-in-effect */
import { InfoIcon, Loader2Icon, PlusIcon, XIcon } from 'lucide-react'
import { memo, useEffect, useState } from 'react'
import type { Category, NovelAIMetadata, Thumbnail, ThumbnailCaption } from '../../../../shared'
import { formatDate, relativeTime } from './utils'
import { Badge } from '../../components/ui/badge'
import { Button } from '../../components/ui/button'
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { Separator } from '../../components/ui/separator'
import { Skeleton } from '../../components/ui/skeleton'

export const InspectorPanel = memo(function InspectorPanel({
  sessionId,
  item,
  selectedCount,
  categories,
  privacyMode,
  onClose,
  onAssign,
  metadataCache
}: {
  sessionId: string
  item: Thumbnail | null
  /** Assign applies to the whole selection, which may be larger than the inspected item. */
  selectedCount: number
  categories: Category[]
  privacyMode: boolean
  onClose: () => void
  onAssign: (categoryId: string) => Promise<void>
  metadataCache: Map<string, NovelAIMetadata | null>
}): React.JSX.Element {
  // Keyed by image so a slow load never shows the previous image's prompt under the new one.
  const [loadedMetadata, setLoadedMetadata] = useState<{
    imageId: string
    metadata: NovelAIMetadata | null
  } | null>(null)
  const displayMetadata =
    item && loadedMetadata?.imageId === item.imageId ? loadedMetadata.metadata : null
  const [metadataStatus, setMetadataStatus] = useState<'idle' | 'loading' | 'ready' | 'error'>(
    'idle'
  )
  const [assigningCategoryId, setAssigningCategoryId] = useState<string | null>(null)

  useEffect(() => {
    if (!item) {
      setLoadedMetadata(null)
      setMetadataStatus('idle')
      return
    }
    const imageId = item.imageId
    if (metadataCache.has(imageId)) {
      setLoadedMetadata({ imageId, metadata: metadataCache.get(imageId) ?? null })
      setMetadataStatus('ready')
      return
    }
    let cancelled = false
    setMetadataStatus('loading')
    window.naivault
      .loadImageMetadata({ sessionId, imageId })
      .then(async (nextMetadata) => {
        const shown = nextMetadata ?? (await captionMetadata(sessionId, imageId))
        if (cancelled) return
        metadataCache.set(imageId, shown)
        setLoadedMetadata({ imageId, metadata: shown })
        setMetadataStatus('ready')
      })
      .catch(async () => {
        const fallback = await captionMetadata(sessionId, imageId)
        if (cancelled) return
        setLoadedMetadata({ imageId, metadata: fallback })
        setMetadataStatus('error')
      })
    return () => {
      cancelled = true
    }
    // Only a different image (not a refreshed copy of the same one) needs a new load.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [item?.imageId, metadataCache, sessionId])

  const showLoadingSkeleton = metadataStatus === 'loading' && !displayMetadata
  const showEmptyState = metadataStatus !== 'loading' && !displayMetadata

  const multiSelection = selectedCount > 1
  const assigned = new Set(
    multiSelection ? [] : (item?.categories.map((category) => category.id) ?? [])
  )
  const availableCategories = categories.filter((category) => !assigned.has(category.id))

  const assign = async (categoryId: string): Promise<void> => {
    setAssigningCategoryId(categoryId)
    try {
      // The gallery's assign reports success and failure itself.
      await onAssign(categoryId)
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
        <Button variant="ghost" size="icon-sm" aria-label="Close inspector" onClick={onClose}>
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
        <div className="flex flex-col divide-y divide-sidebar-border">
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
            <p className="text-xs font-medium text-sidebar-foreground/70">
              {multiSelection ? `Assign ${selectedCount} selected` : 'Assign'}
            </p>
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
                      onClick={() => void assign(category.id)}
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
                    <div className="flex flex-col gap-3">
                      {displayMetadata.legacyUnifiedCharacters ? (
                        <div className="flex flex-col gap-2 border-l-2 border-sidebar-border pl-3">
                          <p className="text-xs font-medium">Character</p>
                          <MetadataBlock
                            label="Tags"
                            value={displayMetadata.characterPrompts
                              .map((character) => character.prompt)
                              .filter((value): value is string => Boolean(value))
                              .join(', ')}
                          />
                          <MetadataBlock
                            label="Undesired content"
                            value={displayMetadata.characterPrompts
                              .map((character) => character.undesiredContent)
                              .filter((value): value is string => Boolean(value))
                              .join(', ')}
                          />
                        </div>
                      ) : (
                        displayMetadata.characterPrompts.map((character) => (
                          <div
                            key={character.index}
                            className="flex flex-col gap-2 border-l-2 border-sidebar-border pl-3"
                          >
                            <p className="text-xs font-medium">Character {character.index + 1}</p>
                            <MetadataBlock label="Tags" value={character.prompt} />
                            <MetadataBlock
                              label="Undesired content"
                              value={character.undesiredContent}
                            />
                          </div>
                        ))
                      )}
                    </div>
                  )}
                <div className="grid grid-cols-2 gap-2 text-xs">
                  <MetadataValue label="Seed" value={displayMetadata.seed} />
                  <MetadataValue label="Steps" value={displayMetadata.steps} />
                  <MetadataValue label="Width" value={displayMetadata.width} />
                  <MetadataValue label="Height" value={displayMetadata.height} />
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
})

function InspectorCard({
  title,
  children
}: {
  title: string
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <section className="flex min-w-0 flex-col gap-2 px-3 py-3">
      <h3 className="text-[10px] font-medium uppercase tracking-wide text-sidebar-foreground/60">
        {title}
      </h3>
      <div className="flex min-w-0 flex-col gap-2">{children}</div>
    </section>
  )
}

/**
 * The image's captions stand in for prompt metadata the vault does not have (or could not
 * read). The gallery list carries no captions, so they load here, only when needed.
 */
async function captionMetadata(
  sessionId: string,
  imageId: string
): Promise<NovelAIMetadata | null> {
  try {
    return captionsToMetadata(await window.naivault.loadImageCaptions({ sessionId, imageId }))
  } catch {
    return null
  }
}

function captionsToMetadata(captions: ThumbnailCaption[]): NovelAIMetadata | null {
  if (captions.length === 0) return null
  const join = (type: string): string | undefined => {
    const matches = captions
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
    legacyUnifiedCharacters: characterPrompts !== undefined,
    extra: {}
  }
}

function MetadataBlock({ label, value }: { label: string; value?: string }): React.JSX.Element {
  const tags = splitPromptTags(value)
  return (
    <div className="flex flex-col gap-1">
      <p className="text-[10px] font-medium uppercase tracking-wide text-sidebar-foreground/60">
        {label}
      </p>
      {tags.length === 0 ? (
        <p className="text-xs italic text-sidebar-foreground/50">Empty</p>
      ) : (
        <div className="flex max-h-40 flex-wrap gap-1 overflow-y-auto">
          {tags.map((tag, index) => (
            <Badge key={`${tag}-${index}`} variant="secondary" className="font-normal" asChild>
              <span className="select-text">{tag}</span>
            </Badge>
          ))}
        </div>
      )}
    </div>
  )
}

function splitPromptTags(value: string | undefined): string[] {
  if (!value) return []
  return value
    .split(',')
    .map((tag) => tag.trim())
    .filter((tag) => tag.length > 0)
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
