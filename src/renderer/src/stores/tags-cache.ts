import { useEffect, useState } from 'react'
import { create } from 'zustand'
import type { TagSummary } from '../../../shared/types/gallery'

export interface TagsCacheState {
  sessionId: string | null
  tags: TagSummary[]
  status: 'idle' | 'loading' | 'ready' | 'error'
  error: string | null
}

type TagsEntry = Omit<TagsCacheState, 'sessionId'>

/**
 * One entry per open vault, so switching back to a vault shows its tags at once. An entry
 * goes back to `idle` when its vault changes and reloads the next time it is needed.
 */
const useTagsStore = create<{ bySession: ReadonlyMap<string, TagsEntry> }>(() => ({
  bySession: new Map()
}))

const EMPTY_TAGS: TagSummary[] = []
/** The request each session is waiting on; answers from older requests are dropped. */
const activeRequests = new Map<string, symbol>()
/**
 * Each vault's tag image ids, by tag, loaded on first use: the tag list itself carries only
 * counts. They go stale together with the vault's tags.
 */
const tagImageIds = new Map<string, Map<string, Promise<string[]>>>()

/** The slice of the tags cache consumed by gallery UI for one session. */
export interface TagsCacheView {
  tags: TagSummary[]
  status: TagsCacheState['status']
  error: string | null
}

export function useTagsCache(sessionId: string): TagsCacheView {
  const tags = useTagsStore((state) => state.bySession.get(sessionId)?.tags ?? EMPTY_TAGS)
  const status = useTagsStore((state) => state.bySession.get(sessionId)?.status ?? 'idle')
  const error = useTagsStore((state) => state.bySession.get(sessionId)?.error ?? null)

  return { tags, status, error }
}

/** Marks one vault's tags stale; the list stays on screen until the reload lands. */
export function invalidateTagsCache(sessionId: string): void {
  activeRequests.delete(sessionId)
  tagImageIds.delete(sessionId)
  const entry = useTagsStore.getState().bySession.get(sessionId)
  if (entry) updateEntry(sessionId, { ...entry, status: 'idle' })
}

/** Drops one vault's tags (it closed), or every vault's when no id is given. */
export function clearTagsCache(sessionId?: string): void {
  if (sessionId === undefined) {
    activeRequests.clear()
    tagImageIds.clear()
    useTagsStore.setState({ bySession: new Map() })
    return
  }
  activeRequests.delete(sessionId)
  tagImageIds.delete(sessionId)
  const bySession = useTagsStore.getState().bySession
  if (!bySession.has(sessionId)) return
  const next = new Map(bySession)
  next.delete(sessionId)
  useTagsStore.setState({ bySession: next })
}

export async function ensureTagsCache(sessionId: string, force?: boolean): Promise<void> {
  const entry = useTagsStore.getState().bySession.get(sessionId)

  if (entry && !force && (entry.status === 'ready' || entry.status === 'loading')) return

  const request = Symbol()
  activeRequests.set(sessionId, request)
  updateEntry(sessionId, { tags: entry?.tags ?? [], status: 'loading', error: null })

  try {
    const summaries = await window.naivault.loadTagSummaries(sessionId)

    if (activeRequests.get(sessionId) !== request) return
    activeRequests.delete(sessionId)
    updateEntry(sessionId, { tags: sortTagSummaries(summaries), status: 'ready', error: null })
  } catch (error) {
    if (activeRequests.get(sessionId) !== request) return
    activeRequests.delete(sessionId)
    const current = useTagsStore.getState().bySession.get(sessionId)
    updateEntry(sessionId, {
      tags: current?.tags ?? [],
      status: 'error',
      error: error instanceof Error ? error.message : String(error)
    })
  }
}

export function reloadTagsCache(sessionId: string): Promise<void> {
  return ensureTagsCache(sessionId, true)
}

/** One tag's image ids, newest first; a failed load is retried on the next call. */
export function loadTagImageIds(
  sessionId: string,
  tag: Pick<TagSummary, 'type' | 'text'>
): Promise<string[]> {
  let byTag = tagImageIds.get(sessionId)
  if (!byTag) {
    byTag = new Map()
    tagImageIds.set(sessionId, byTag)
  }
  const key = `${tag.type}\0${tag.text}`
  let ids = byTag.get(key)
  if (!ids) {
    const loading = window.naivault.loadTagImageIds({ sessionId, type: tag.type, text: tag.text })
    const owner = byTag
    loading.catch(() => {
      if (owner.get(key) === loading) owner.delete(key)
    })
    byTag.set(key, loading)
    ids = loading
  }
  return ids
}

export interface TagImageIdsView {
  /** `undefined` until the tag's ids first arrive. */
  imageIds: string[] | undefined
  error: string | null
}

/**
 * The image ids of `tag` (none for `null`). A reload of the same tag, after its vault
 * changed, keeps showing the previous ids until the new ones arrive.
 */
export function useTagImageIds(sessionId: string, tag: TagSummary | null): TagImageIdsView {
  const key = tag ? `${sessionId}\0${tag.type}\0${tag.text}` : null
  const [loaded, setLoaded] = useState<(TagImageIdsView & { key: string }) | null>(null)
  useEffect(() => {
    if (!tag || key === null) return undefined
    let cancelled = false
    loadTagImageIds(sessionId, tag).then(
      (imageIds) => {
        if (!cancelled) setLoaded({ key, imageIds, error: null })
      },
      (error: unknown) => {
        if (cancelled) return
        setLoaded({
          key,
          imageIds: undefined,
          error: error instanceof Error ? error.message : String(error)
        })
      }
    )
    return () => {
      cancelled = true
    }
  }, [key, sessionId, tag])
  return loaded && loaded.key === key ? loaded : { imageIds: undefined, error: null }
}

function updateEntry(sessionId: string, entry: TagsEntry): void {
  const next = new Map(useTagsStore.getState().bySession)
  next.set(sessionId, entry)
  useTagsStore.setState({ bySession: next })
}

function sortTagSummaries(tags: TagSummary[]): TagSummary[] {
  return tags
    .filter((tag) => tag.imageCount > 0)
    .sort((a, b) => tagTypeOrder(a.type) - tagTypeOrder(b.type) || a.text.localeCompare(b.text))
}

function tagTypeOrder(type: string): number {
  if (type === 'generic') return 0
  if (type === 'chara') return 1
  return 2
}
