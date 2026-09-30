/* @vitest-environment jsdom */
import { act, cleanup, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { TagSummary } from '../../src/shared/types/gallery'
import {
  clearTagsCache,
  ensureTagsCache,
  invalidateTagsCache,
  reloadTagsCache,
  useTagsCache
} from '../../src/renderer/src/stores/tags-cache'

interface DeferredTags {
  promise: Promise<TagSummary[]>
  resolve: (tags: TagSummary[]) => void
  reject: (error: Error) => void
}

function deferredTags(): DeferredTags {
  let resolve!: (tags: TagSummary[]) => void
  let reject!: (error: Error) => void
  const promise = new Promise<TagSummary[]>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise
    reject = rejectPromise
  })
  return { promise, resolve, reject }
}

const loadTags = vi.fn<(sessionId: string) => Promise<TagSummary[]>>()
const freshTags: TagSummary[] = [
  { text: 'fresh', normalizedText: 'fresh', type: 'generic', imageCount: 1, imageIds: ['image-1'] }
]

beforeEach(() => {
  clearTagsCache()
  loadTags.mockReset()
  Object.defineProperty(window, 'naivault', {
    configurable: true,
    value: { loadTagSummaries: loadTags }
  })
})

afterEach(() => {
  cleanup()
  clearTagsCache()
})

describe('tags cache request ownership', () => {
  it.each(['resolve', 'reject'] as const)(
    'ignores an older reload that later %ss',
    async (outcome) => {
      const old = deferredTags()
      loadTags.mockReturnValueOnce(old.promise).mockResolvedValueOnce(freshTags)
      const { result } = renderHook(() => useTagsCache('session'))
      let first!: Promise<void>
      act(() => {
        first = ensureTagsCache('session')
      })
      await act(async () => {
        await reloadTagsCache('session')
      })
      await act(async () => {
        if (outcome === 'resolve') old.resolve([])
        else old.reject(new Error('stale failure'))
        await first
      })
      expect(result.current).toEqual({ tags: freshTags, status: 'ready', error: null })
    }
  )

  it('ignores a request from before the same session was cleared', async () => {
    const old = deferredTags()
    loadTags.mockReturnValueOnce(old.promise).mockResolvedValueOnce(freshTags)
    const { result } = renderHook(() => useTagsCache('session'))
    let first!: Promise<void>
    act(() => {
      first = ensureTagsCache('session')
      clearTagsCache()
    })
    await act(async () => {
      await ensureTagsCache('session')
    })
    await act(async () => {
      old.resolve([])
      await first
    })
    expect(result.current.tags).toEqual(freshTags)
  })

  it('ignores invalidated request errors without replacing a new loading state', async () => {
    const old = deferredTags()
    const fresh = deferredTags()
    loadTags.mockReturnValueOnce(old.promise).mockReturnValueOnce(fresh.promise)
    const { result } = renderHook(() => useTagsCache('session'))
    let first!: Promise<void>
    let second!: Promise<void>
    act(() => {
      first = ensureTagsCache('session')
      invalidateTagsCache('session')
      second = ensureTagsCache('session')
    })
    await act(async () => {
      old.reject(new Error('invalidated'))
      await first
    })
    expect(result.current.status).toBe('loading')
    await act(async () => {
      fresh.resolve(freshTags)
      await second
    })
    expect(result.current.tags).toEqual(freshTags)
  })
})
