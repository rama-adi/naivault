/* @vitest-environment jsdom */
import { activeSession, createFakeVault, dummyImages, installApi, type FakeVault } from './harness'
import { describe, expect, it } from 'vitest'
import {
  clearGalleryCache,
  ensureGalleryCache,
  getGalleryCacheSnapshot,
  pauseGalleryCacheHydration,
  refreshGalleryCache
} from '../../src/renderer/src/stores/gallery-cache'
import type { ThumbnailPageRequest } from '../../src/shared'

const sessionId = activeSession.id

function vaultWith(count: number): FakeVault {
  return installApi(createFakeVault({ images: dummyImages(count) }))
}

/** Hydrates with a small page size so multi-page behaviour is cheap to exercise. */
function hydrate(pageSize = 1000): Promise<void> {
  return ensureGalleryCache(sessionId, {
    force: true,
    request: { sessionId, limit: pageSize }
  })
}

function cachedIds(): string[] {
  return getGalleryCacheSnapshot(sessionId).items.map((item) => item.imageId)
}

/** Lets already-settled promise chains run without advancing any timers. */
async function flushMicrotasks(): Promise<void> {
  for (let index = 0; index < 10; index += 1) await Promise.resolve()
}

describe('gallery cache background revalidation', () => {
  it('keeps the current items on screen while a forced refresh is in flight', async () => {
    const vault = vaultWith(5)
    await hydrate()
    const before = getGalleryCacheSnapshot(sessionId)

    const pageLoad = vault.faults.hold('loadThumbnailPage')
    vault.external.addImage({ ...dummyImages(1)[0], imageId: 'fresh', createdAt: '2027-01-01' })
    const refresh = refreshGalleryCache(sessionId)
    await pageLoad.next()

    // Mid-refresh the grid still has everything it had, and no loading state flips on.
    const during = getGalleryCacheSnapshot(sessionId)
    expect(during.items).toBe(before.items)
    expect(during).toMatchObject({ loading: false, complete: true, error: null })

    pageLoad.releaseAll()
    await refresh

    expect(cachedIds()).toEqual(['fresh', 'image-0', 'image-1', 'image-2', 'image-3', 'image-4'])
    // Untouched thumbnails keep their identity so memoized tiles do not re-render.
    expect(getGalleryCacheSnapshot(sessionId).items[1]).toBe(before.items[0])
  })

  it('keeps the last good items when a refresh fails, and the next refresh recovers', async () => {
    const vault = vaultWith(3)
    await hydrate()

    vault.faults.failTimes('loadThumbnailPage', 1, { code: 'native_failure' })
    vault.external.deleteImage('image-1')
    await refreshGalleryCache(sessionId)

    expect(cachedIds()).toEqual(['image-0', 'image-1', 'image-2'])
    expect(getGalleryCacheSnapshot(sessionId)).toMatchObject({ loading: false, error: null })

    await refreshGalleryCache(sessionId)
    expect(cachedIds()).toEqual(['image-0', 'image-2'])
  })

  it('never publishes a partial list when a later page of a refresh fails', async () => {
    const vault = vaultWith(5)
    await hydrate(2)
    expect(cachedIds()).toHaveLength(5)

    vault.faults.failWhen('loadThumbnailPage', (request: ThumbnailPageRequest) => {
      return (request.offset ?? 0) >= 2
    })
    await refreshGalleryCache(sessionId)

    expect(cachedIds()).toEqual(['image-0', 'image-1', 'image-2', 'image-3', 'image-4'])
  })

  it('drops a superseded refresh even when its stale response arrives last', async () => {
    const vault = vaultWith(3)
    await hydrate()

    // The first refresh reads the vault before the delete, then answers late.
    const stale = vault.faults.hold('loadThumbnailPage', { snapshot: true, times: 1 })
    const first = refreshGalleryCache(sessionId)
    const staleCall = await stale.next()

    vault.external.deleteImage('image-1')
    await refreshGalleryCache(sessionId)
    expect(cachedIds()).toEqual(['image-0', 'image-2'])

    staleCall.release()
    await first
    expect(cachedIds()).toEqual(['image-0', 'image-2'])
  })

  // BUG: clearGalleryCache() and configureGallerySession() reset the hydration request id to 0
  // (stores/gallery-cache.ts initialControl/initialState), so the next vault's first hydration
  // reuses request id 1 and the locked vault's late page passes the staleness check. Flip to
  // `it` once request ids are monotonic across clears.
  it.fails('never lets a page from a locked vault land in the next unlocked vault', async () => {
    // Vault A is hydrating when the user locks it and opens vault B.
    const vaultA = vaultWith(3)
    const pageLoad = vaultA.faults.hold('loadThumbnailPage', { snapshot: true })
    const staleHydration = hydrate()
    const staleCall = await pageLoad.next()
    clearGalleryCache()

    const sessionB = { ...activeSession, id: 'session-2', vaultPath: '/vaults/other.naivl' }
    installApi(
      createFakeVault({
        session: sessionB,
        images: dummyImages(2, (index) => ({ imageId: `other-${index}` }))
      })
    )
    await ensureGalleryCache(sessionB.id, {
      force: true,
      request: { sessionId: sessionB.id, limit: 1000 }
    })
    expect(getGalleryCacheSnapshot(sessionB.id).items.map((item) => item.imageId)).toEqual([
      'other-0',
      'other-1'
    ])

    // Vault A's page finally answers. It must not replace vault B's gallery.
    staleCall.release()
    await staleHydration
    expect(getGalleryCacheSnapshot(sessionB.id).items.map((item) => item.imageId)).toEqual([
      'other-0',
      'other-1'
    ])
  })
})

describe('gallery cache hydration pausing', () => {
  it('holds hydration at a page boundary and finishes every page after release', async () => {
    const vault = vaultWith(6)
    const firstPage = vault.faults.hold('loadThumbnailPage', { times: 1 })
    const hydration = hydrate(2)
    const firstCall = await firstPage.next()

    const release = pauseGalleryCacheHydration(sessionId)
    firstCall.release()
    await flushMicrotasks()

    // The first page lands, then the loop waits instead of fetching or giving up.
    expect(cachedIds()).toEqual(['image-0', 'image-1'])
    expect(vault.api.loadThumbnailPage).toHaveBeenCalledTimes(1)
    expect(getGalleryCacheSnapshot(sessionId)).toMatchObject({ loading: true, complete: false })

    release()
    await hydration

    expect(cachedIds()).toHaveLength(6)
    expect(vault.api.loadThumbnailPage).toHaveBeenCalledTimes(3)
    expect(getGalleryCacheSnapshot(sessionId)).toMatchObject({ loading: false, complete: true })
  })

  it('stays paused until every pause is released, and a double release counts once', async () => {
    const vault = vaultWith(4)
    const releaseViewer = pauseGalleryCacheHydration(sessionId)
    const releaseOther = pauseGalleryCacheHydration(sessionId)
    const hydration = hydrate(2)

    releaseViewer()
    releaseViewer()
    await flushMicrotasks()
    expect(vault.api.loadThumbnailPage).not.toHaveBeenCalled()

    releaseOther()
    await hydration
    expect(cachedIds()).toHaveLength(4)
  })

  it('lets a paused hydration exit without fetching when the cache is cleared', async () => {
    const vault = vaultWith(4)
    pauseGalleryCacheHydration(sessionId)
    const hydration = hydrate(2)

    clearGalleryCache()
    await hydration

    expect(vault.api.loadThumbnailPage).not.toHaveBeenCalled()
  })
})
