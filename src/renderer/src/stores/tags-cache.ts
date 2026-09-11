import { create } from 'zustand'
import type { TagSummary } from '../../../shared/types/gallery'

export interface TagsCacheState {
  sessionId: string | null
  tags: TagSummary[]
  status: 'idle' | 'loading' | 'ready' | 'error'
  error: string | null
}

const initialState = (): TagsCacheState => ({
  sessionId: null,
  tags: [],
  status: 'idle',
  error: null
})

const useTagsStore = create<TagsCacheState>(() => initialState())

const EMPTY_TAGS: TagSummary[] = []
let activeRequest: symbol | null = null

/** The slice of the tags cache consumed by gallery UI for one session. */
export interface TagsCacheView {
  tags: TagSummary[]
  status: TagsCacheState['status']
  error: string | null
}

export function useTagsCache(sessionId: string): TagsCacheView {
  const tags = useTagsStore((state) => (state.sessionId === sessionId ? state.tags : EMPTY_TAGS))
  const status = useTagsStore((state) => (state.sessionId === sessionId ? state.status : 'idle'))
  const error = useTagsStore((state) => (state.sessionId === sessionId ? state.error : null))

  return { tags, status, error }
}

export function invalidateTagsCache(): void {
  activeRequest = null
  useTagsStore.setState({ status: 'idle' })
}

export function clearTagsCache(): void {
  activeRequest = null
  useTagsStore.setState(initialState())
}

export async function ensureTagsCache(sessionId: string, force?: boolean): Promise<void> {
  const state = useTagsStore.getState()

  if (
    state.sessionId === sessionId &&
    !force &&
    (state.status === 'ready' || state.status === 'loading')
  ) {
    return
  }

  const request = Symbol()
  activeRequest = request
  useTagsStore.setState((currentState) => ({
    sessionId,
    tags: currentState.sessionId === sessionId ? currentState.tags : [],
    status: 'loading',
    error: null
  }))

  try {
    const summaries = await window.naivault.loadTagSummaries(sessionId)

    if (activeRequest !== request) return

    useTagsStore.setState({
      tags: sortTagSummaries(summaries),
      status: 'ready',
      error: null
    })
  } catch (error) {
    if (activeRequest !== request) return

    useTagsStore.setState({
      status: 'error',
      error: error instanceof Error ? error.message : String(error)
    })
  }
}

export function reloadTagsCache(sessionId: string): Promise<void> {
  return ensureTagsCache(sessionId, true)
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
