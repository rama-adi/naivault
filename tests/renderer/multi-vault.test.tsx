/* @vitest-environment jsdom */
import {
  createFakeVault,
  dummyImages,
  findGrid,
  installApi,
  renderApp,
  shellMounted,
  tileIds,
  type FakeVault,
  type FakeVaultSeed
} from './harness'
import { act, renderHook, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { NovelAiDownload, ThumbnailPageRequest } from '../../src/shared'
import { useOpenVaults, type OpenVaultsHandle } from '../../src/renderer/src/routes/session'
import {
  activateGallerySession,
  ensureGalleryCache,
  getGalleryCacheSnapshot
} from '../../src/renderer/src/stores/gallery-cache'
import { replaceNovelAiDownloads } from '../../src/renderer/src/stores/novelai'

const MAIN = 'session-1'
const IDEAS = 'session-2'

const categories = [{ id: 'favorites', title: 'Favorites' }]

/** Two open vaults: the primary one (active) and "Ideas" open in the background. */
function twoVaults(overrides: FakeVaultSeed = {}): FakeVault {
  return createFakeVault({
    images: dummyImages(3),
    categories,
    vaults: [
      {
        vaultPath: '/vaults/ideas.naivl',
        sessionId: IDEAS,
        displayName: 'Ideas',
        images: dummyImages(2, (index) => ({ imageId: `idea-${index}` })),
        categories: [{ id: 'sketches', title: 'Sketches' }],
        open: true
      }
    ],
    ...overrides
  })
}

/** The switcher's handle; the store is app-wide, so a separate hook root sees the app's vaults. */
function openVaults(): { current: OpenVaultsHandle } {
  return renderHook(() => useOpenVaults()).result
}

function pageCalls(vault: FakeVault, sessionId: string): ThumbnailPageRequest[] {
  return vault.api.loadThumbnailPage.mock.calls
    .map(([request]) => request)
    .filter((request) => request.sessionId === sessionId)
}

function rail(): HTMLElement {
  return screen.getByRole('navigation', { name: 'Sections' })
}

async function switchTo(handle: { current: OpenVaultsHandle }, sessionId: string): Promise<void> {
  await act(() => handle.current.switchVault(sessionId))
}

describe('multi-vault: warm switching', () => {
  it('lists every open vault with the active one first-class', async () => {
    const { vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    const handle = openVaults()

    await waitFor(() =>
      expect(handle.current.sessions.map((session) => session.id)).toEqual([MAIN, IDEAS])
    )
    expect(handle.current.activeSessionId).toBe(MAIN)
    expect(handle.current.activeSession?.id).toBe(MAIN)
    expect(vault.state.activeSessionId).toBe(MAIN)
  })

  it('shows the other vault without the splash, then restores the first one instantly on return', async () => {
    const { vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2']))
    const handle = openVaults()
    const mainPages = pageCalls(vault, MAIN).length

    await switchTo(handle, IDEAS)
    expect(shellMounted()).toBe(true)
    expect(vault.state.activeSessionId).toBe(IDEAS)
    await waitFor(() => expect(tileIds()).toEqual(['idea-0', 'idea-1']))
    // The sidebar follows the vault too.
    expect(await screen.findByRole('link', { name: 'Sketches' })).toBeInTheDocument()

    await switchTo(handle, MAIN)
    // Straight from the parked snapshot: no page fetch stands between the switch and the grid.
    expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2'])
    expect(pageCalls(vault, MAIN)).toHaveLength(mainPages)
    expect(screen.queryByRole('status', { name: 'Loading thumbnail gallery' })).toBeNull()
  })

  it('marks a background vault stale on change and revalidates it on return, old tiles first', async () => {
    const { vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    await waitFor(() => expect(tileIds()).toHaveLength(3))
    const handle = openVaults()
    await switchTo(handle, IDEAS)
    await waitFor(() => expect(tileIds()).toEqual(['idea-0', 'idea-1']))
    const mainPages = pageCalls(vault, MAIN).length

    vault
      .externalFor(MAIN)
      .addImage({ ...dummyImages(1)[0], imageId: 'fresh', createdAt: '2027-01-01T00:00:00.000Z' })
    vault.emit.vaultChanged(MAIN)
    // Past the change debounce: a vault that is not showing is not refetched.
    await act(() => new Promise((resolve) => setTimeout(resolve, 300)))
    expect(pageCalls(vault, MAIN)).toHaveLength(mainPages)

    const refetch = vault.faults.hold('loadThumbnailPage', {
      when: (request) => request.sessionId === MAIN
    })
    await switchTo(handle, MAIN)
    expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2'])
    const call = await refetch.next()
    expect(call.args[0]).toMatchObject({ sessionId: MAIN, offset: 0 })

    refetch.releaseAll()
    await waitFor(() => expect(tileIds()).toEqual(['fresh', 'image-0', 'image-1', 'image-2']))
  })

  it('returns to where the user was in each vault, and maps vault-specific routes on a first visit', async () => {
    const { user } = renderApp('/categories/favorites', { vault: twoVaults() })
    await screen.findByRole('navigation', { name: 'Sections' })
    const handle = openVaults()

    // A category id means nothing in another vault: the first visit lands on its library.
    await switchTo(handle, IDEAS)
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    await waitFor(() => expect(window.location.hash).toBe('#/settings'))

    await switchTo(handle, MAIN)
    await waitFor(() => expect(window.location.hash).toBe('#/categories/favorites'))
    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))

    await switchTo(handle, IDEAS)
    await waitFor(() => expect(window.location.hash).toBe('#/settings'))
    await switchTo(handle, MAIN)
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))
  })

  it('keeps the current section on a first visit to another vault', async () => {
    renderApp('/tags', { vault: twoVaults() })
    await screen.findByRole('navigation', { name: 'Sections' })
    await switchTo(openVaults(), IDEAS)
    expect(window.location.hash).toBe('#/tags')
  })

  it('never lets a page from the outgoing vault land in the incoming one, and resumes it on return', async () => {
    const vault = installApi(twoVaults())
    const held = vault.faults.hold('loadThumbnailPage', {
      snapshot: true,
      when: (request) => request.sessionId === MAIN
    })
    const mainHydration = ensureGalleryCache(MAIN, {
      force: true,
      request: { sessionId: MAIN, limit: 1000 }
    })
    const stale = await held.next()

    activateGallerySession(IDEAS)
    await ensureGalleryCache(IDEAS, { force: true, request: { sessionId: IDEAS, limit: 1000 } })
    stale.release()
    await mainHydration
    expect(getGalleryCacheSnapshot(IDEAS).items.map((item) => item.imageId)).toEqual([
      'idea-0',
      'idea-1'
    ])

    held.stop()
    activateGallerySession(MAIN)
    await ensureGalleryCache(MAIN)
    expect(getGalleryCacheSnapshot(MAIN).items.map((item) => item.imageId)).toEqual([
      'image-0',
      'image-1',
      'image-2'
    ])
  })
})

describe('multi-vault: closing and losing vaults', () => {
  it('locking the active vault switches to another open one and stays in the shell', async () => {
    const { user, api, vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()

    await user.click(within(rail()).getByRole('button', { name: 'Lock vault' }))
    // With another vault open, the dialog names this one and says the other stays open.
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock main.naivl?' })
    expect(dialog).toHaveTextContent('Your other open vault stays open.')
    await user.click(within(dialog).getByRole('button', { name: 'Lock Vault' }))

    expect(api.closeVault).toHaveBeenCalledWith({ sessionId: MAIN })
    await waitFor(() => expect(tileIds()).toEqual(['idea-0', 'idea-1']))
    expect(shellMounted()).toBe(true)
    expect(window.location.hash).toBe('#/items')
    expect(vault.state.openSessions.map((session) => session.id)).toEqual([IDEAS])
    expect(screen.queryByRole('heading', { name: 'NaiVault' })).toBeNull()
  })

  it('closing the last vault returns to the splash', async () => {
    const { vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    const handle = openVaults()

    await act(() => handle.current.closeVault(IDEAS))
    expect(shellMounted()).toBe(true)
    await act(() => handle.current.closeVault(MAIN))

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    await waitFor(() => expect(window.location.hash).toBe('#/'))
    expect(vault.state.openSessions).toEqual([])
  })

  it('closes every vault at once', async () => {
    renderApp('/items', { vault: twoVaults() })
    await findGrid()
    const handle = openVaults()
    await act(() => handle.current.closeAllVaults())
    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
  })

  it('names a background vault whose engine died and stays on the current one', async () => {
    const { vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    await waitFor(() => expect(tileIds()).toHaveLength(3))

    vault.emit.sessionLost('worker exited', IDEAS)

    expect(
      await screen.findByText('Ideas stopped unexpectedly, so it was closed.')
    ).toBeInTheDocument()
    expect(shellMounted()).toBe(true)
    expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2'])
    const handle = openVaults()
    await waitFor(() =>
      expect(handle.current.sessions.map((session) => session.id)).toEqual([MAIN])
    )
  })

  it('moves to another open vault when the active one dies', async () => {
    const { vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()

    vault.emit.sessionLost('worker exited', MAIN)

    expect(await screen.findByText(/stopped unexpectedly, so it was closed\./)).toBeInTheDocument()
    await waitFor(() => expect(tileIds()).toEqual(['idea-0', 'idea-1']))
    expect(shellMounted()).toBe(true)
  })

  it('opening another vault from inside the shell activates it without the splash', async () => {
    const { vault } = renderApp('/tags', { vault: createFakeVault({ images: dummyImages(1) }) })
    await screen.findByRole('navigation', { name: 'Sections' })
    const handle = openVaults()

    await act(async () => {
      await handle.current.openVault({ vaultPath: '/vaults/second.naivl' })
    })

    expect(shellMounted()).toBe(true)
    expect(window.location.hash).toBe('#/tags')
    expect(handle.current.sessions).toHaveLength(2)
    expect(handle.current.activeSession?.vaultPath).toBe('/vaults/second.naivl')
    expect(vault.state.activeSessionId).toBe(handle.current.activeSessionId)
  })

  it('opens a vault in the background when asked not to activate it', async () => {
    renderApp('/items', { vault: createFakeVault({ images: dummyImages(1) }) })
    await findGrid()
    const handle = openVaults()

    await act(async () => {
      await handle.current.openVault({ vaultPath: '/vaults/second.naivl', activate: false })
    })

    expect(handle.current.sessions).toHaveLength(2)
    expect(handle.current.activeSessionId).toBe(MAIN)
    expect(tileIds()).toEqual(['image-0'])
  })
})

describe('multi-vault: NovelAI', () => {
  function webviews(): HTMLElement[] {
    return Array.from(document.querySelectorAll<HTMLElement>('webview'))
  }

  it('keeps the same warm webview across switches and loads the incoming vault config', async () => {
    const { api, user } = renderApp('/novelai', { vault: twoVaults() })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const original = webviews()[0]
    const handle = openVaults()

    await switchTo(handle, IDEAS)
    expect(window.location.hash).toBe('#/novelai')
    expect(webviews()).toEqual([original])
    await user.click(screen.getByRole('button', { name: 'Capture settings' }))
    await waitFor(() => expect(api.getNovelAiConfig).toHaveBeenCalledWith(IDEAS))
    await user.keyboard('{Escape}')

    await switchTo(handle, MAIN)
    expect(webviews()).toEqual([original])
  })

  it('keeps the webview warm when one of several vaults closes, and drops it with the last', async () => {
    renderApp('/novelai', { vault: twoVaults() })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const original = webviews()[0]
    const handle = openVaults()

    await act(() => handle.current.closeVault(MAIN))
    await waitFor(() => expect(handle.current.activeSessionId).toBe(IDEAS))
    expect(webviews()).toEqual([original])

    await act(() => handle.current.closeVault(IDEAS))
    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(webviews()).toHaveLength(0)
  })

  it('names the vault a download went to while several are open', async () => {
    const { user, vault } = renderApp('/novelai', { vault: twoVaults() })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    replaceNovelAiDownloads([])
    const download: NovelAiDownload = {
      id: 'download-1',
      fileName: 'image.png',
      kind: 'image',
      state: 'imported',
      receivedBytes: 100,
      totalBytes: 100,
      startedAt: '2026-10-01T10:00:00.000Z',
      found: 1,
      imported: 1,
      duplicates: 0,
      failed: 0,
      imageIds: ['image-9'],
      sessionId: IDEAS,
      vaultName: 'Ideas'
    }
    act(() => vault.emit.novelAiDownload(download))

    await user.click(screen.getByRole('button', { name: 'Downloads' }))
    const list = await screen.findByRole('list', { name: 'Downloads' })
    expect(within(list).getByText('Ideas')).toBeInTheDocument()
  })
})
