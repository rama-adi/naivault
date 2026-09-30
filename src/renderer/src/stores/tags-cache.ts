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
  const entry = useTagsStore.getState().bySession.get(sessionId)
  if (entry) updateEntry(sessionId, { ...entry, status: 'idle' })
}

/** Drops one vault's tags (it closed), or every vault's when no id is given. */
export function clearTagsCache(sessionId?: string): void {
  if (sessionId === undefined) {
    activeRequests.clear()
    useTagsStore.setState({ bySession: new Map() })
    return
  }
  activeRequests.delete(sessionId)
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
