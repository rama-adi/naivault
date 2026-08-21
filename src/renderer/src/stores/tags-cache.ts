import { create } from 'zustand'
import type { TagSummary } from '../../../shared'

export interface TagsCacheState {
  sessionId: string | null
  tags: TagSummary[]
  status: 'idle' | 'loading' | 'ready' | 'error'
  error: string | null
  vaultVersion: number
}

const initialState = (): TagsCacheState => ({
  sessionId: null,
  tags: [],
  status: 'idle',
  error: null,
  vaultVersion: 0
})

const useTagsStore = create<TagsCacheState>(() => initialState())

const EMPTY_TAGS: TagSummary[] = []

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

export function getTagsCacheVersion(): number {
  return useTagsStore.getState().vaultVersion
}

export function invalidateTagsCache(): void {
  useTagsStore.setState((state) => ({
    status: 'idle',
    vaultVersion: state.vaultVersion + 1
  }))
}

export function clearTagsCache(): void {
  useTagsStore.setState(initialState())
}

export async function ensureTagsCache(sessionId: string, force?: boolean): Promise<void> {
  const state = useTagsStore.getState()
  const requestVaultVersion = state.vaultVersion

  if (state.sessionId === sessionId && state.status === 'ready' && !force) {
    return
  }

  if (state.sessionId === sessionId && state.status === 'loading') {
    return
  }

  useTagsStore.setState((currentState) => ({
    sessionId,
    tags: currentState.sessionId === sessionId ? currentState.tags : [],
    status: 'loading',
    error: null
  }))

  try {
    const summaries = await window.naivault.loadTagSummaries(sessionId)

    const currentState = useTagsStore.getState()
    if (currentState.sessionId !== sessionId) return
    if (currentState.vaultVersion !== requestVaultVersion) {
      useTagsStore.setState({ status: 'idle' })
      return
    }

    useTagsStore.setState({
      tags: sortTagSummaries(summaries),
      status: 'ready',
      error: null
    })
  } catch (error) {
    const currentState = useTagsStore.getState()
    if (currentState.sessionId !== sessionId) return

    useTagsStore.setState({
      status: 'error',
      error: error instanceof Error ? error.message : String(error)
    })
  }
}

export async function reloadTagsCache(sessionId: string): Promise<void> {
  useTagsStore.setState({ status: 'idle' })
  await ensureTagsCache(sessionId, true)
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
