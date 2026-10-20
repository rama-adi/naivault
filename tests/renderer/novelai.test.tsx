/* @vitest-environment jsdom */
import { createFakeVault, dummyImages, renderApp, type FakeVault } from './harness'
import { act, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { NovelAiDownload } from '../../src/shared'
import { NOVELAI_PAGE_URLS, NOVELAI_PARTITION, NOVELAI_START_URL } from '../../src/shared'
import {
  closeNovelAiPicker,
  replaceNovelAiDownloads,
  setNovelAiTrayOpen
} from '../../src/renderer/src/stores/novelai'
import {
  ensureAllGalleryItems,
  getGalleryCacheSnapshot
} from '../../src/renderer/src/stores/gallery-cache'

const categories = [
  { id: 'favorites', title: 'Favorites' },
  { id: 'landscapes', title: 'Landscapes' }
]

beforeEach(() => {
  // The download store lives for the app session; start every test with an empty tray.
  replaceNovelAiDownloads([])
  setNovelAiTrayOpen(true)
  setNovelAiTrayOpen(false)
  closeNovelAiPicker()
})

// image-0 is newest. image-1 is a landscape, image-2 a favorite; each has its own tag.
const pickerImages = dummyImages(4, (index) => ({
  captions: [{ type: 'generic', text: `Prompt ${index}` }],
  categoryIds: index === 1 ? ['landscapes'] : index === 2 ? ['favorites'] : []
}))

function pickerDialog(): HTMLElement {
  return screen.getByRole('dialog')
}

function tiles(): string[] {
  return within(pickerDialog())
    .getAllByRole('option')
    .map((tile) => tile.getAttribute('aria-label') ?? '')
}

function webviews(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>('webview'))
}

/** NovelAI asks for a file; the picker opens in place of the system dialog. */
async function openChooser(
  vault: FakeVault,
  chooser: { id: string; multiple: boolean }
): Promise<void> {
  await waitFor(() => expect(webviews().length).toBeGreaterThan(0))
  act(() => vault.emit.novelAiFileChooser(chooser))
  await screen.findByRole('heading', { name: 'Choose from your vault' })
  await waitFor(() => expect(tiles().length).toBeGreaterThan(0))
}

function host(): HTMLElement | null {
  return screen.queryByTestId('novelai-host')
}

function download(overrides: Partial<NovelAiDownload> = {}): NovelAiDownload {
  return {
    id: 'download-1',
    fileName: 'image.png',
    kind: 'image',
    state: 'downloading',
    receivedBytes: 0,
    totalBytes: 100,
    startedAt: '2026-10-01T10:00:00.000Z',
    found: 0,
    imported: 0,
    duplicates: 0,
    failed: 0,
    imageIds: [],
    ...overrides
  }
}

describe('NovelAI page', () => {
  it('does not load NovelAI until the page is opened', async () => {
    const { user } = renderApp('/items', { vault: createFakeVault({ categories }) })
    await screen.findByRole('navigation', { name: 'Sections' })
    expect(webviews()).toHaveLength(0)

    await user.click(screen.getByRole('link', { name: 'NovelAI' }))

    await waitFor(() => expect(webviews()).toHaveLength(1))
    const [webview] = webviews()
    expect(webview.getAttribute('src')).toBe(NOVELAI_START_URL)
    expect(webview.getAttribute('partition')).toBe(NOVELAI_PARTITION)
    expect(webview.getAttribute('webpreferences')).toBe(
      'contextIsolation=true,sandbox=true,nodeIntegration=false'
    )
  })

  it('keeps the same webview warm while other pages are open', async () => {
    const { user } = renderApp('/novelai', { vault: createFakeVault({ categories }) })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const original = webviews()[0]

    await user.click(screen.getByRole('link', { name: 'Library' }))
    await screen.findByRole('complementary', { name: 'Page navigation' })
    expect(webviews()).toEqual([original])
    expect(host()).toHaveAttribute('aria-hidden', 'true')
    expect(host()).toHaveAttribute('inert')

    await user.click(screen.getByRole('link', { name: 'NovelAI' }))
    await waitFor(() => expect(host()).not.toHaveAttribute('aria-hidden', 'true'))
    expect(webviews()).toEqual([original])
  })

  it('takes the full width: the detail sidebar is hidden while it is open', async () => {
    const { user } = renderApp('/novelai', { vault: createFakeVault({ categories }) })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    expect(screen.queryByRole('complementary', { name: 'Page navigation' })).toBeNull()

    await user.click(screen.getByRole('link', { name: 'Library' }))
    expect(
      await screen.findByRole('complementary', { name: 'Page navigation' })
    ).toBeInTheDocument()
  })

  it('recovers a crashed guest by remounting it, then stops after repeated crashes', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      renderApp('/novelai', { vault: createFakeVault({ categories }) })
      await waitFor(() => expect(webviews()).toHaveLength(1))

      const first = webviews()[0]
      act(() => void first.dispatchEvent(new Event('render-process-gone')))
      await act(async () => void (await vi.advanceTimersByTimeAsync(300)))
      await waitFor(() => expect(webviews()[0]).not.toBe(first))

      for (const delay of [600, 1100, 0]) {
        const current = webviews()[0]
        act(() => void current.dispatchEvent(new Event('render-process-gone')))
        await act(async () => void (await vi.advanceTimersByTimeAsync(delay)))
      }

      expect(await screen.findByText('NovelAI stopped responding')).toBeInTheDocument()
      const beforeRetry = webviews()[0]
      await act(async () => {
        screen.getByRole('button', { name: 'Try again' }).click()
      })
      await waitFor(() => expect(webviews()[0]).not.toBe(beforeRetry))
      expect(screen.queryByText('NovelAI stopped responding')).toBeNull()
    } finally {
      vi.useRealTimers()
    }
  })

  it('shows a load failure for the main frame, ignores aborted loads, and retries in place', async () => {
    renderApp('/novelai', { vault: createFakeVault({ categories }) })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const webview = Object.assign(webviews()[0], { reload: vi.fn() })
    const failLoad = (errorCode: number, isMainFrame = true): void => {
      const event = Object.assign(new Event('did-fail-load'), {
        errorCode,
        errorDescription: 'ERR_NAME_NOT_RESOLVED',
        isMainFrame
      })
      act(() => void webview.dispatchEvent(event))
    }

    failLoad(-3)
    failLoad(-105, false)
    expect(screen.queryByText('NovelAI could not load')).toBeNull()

    failLoad(-105)
    expect(await screen.findByText('NovelAI could not load')).toBeInTheDocument()
    expect(screen.getByText('ERR_NAME_NOT_RESOLVED')).toBeInTheDocument()

    await act(async () => {
      screen.getByRole('button', { name: 'Try again' }).click()
    })
    expect(webview.reload).toHaveBeenCalledTimes(1)
    expect(webviews()[0]).toBe(webview)
  })
})

describe('NovelAI downloads tray', () => {
  it('shows live progress and results, and badges what finished while it was closed', async () => {
    const vault = createFakeVault({ categories })
    const { user } = renderApp('/novelai', { vault })
    const trayButton = await screen.findByRole('button', { name: 'Downloads' })

    act(() => vault.emit.novelAiDownload(download({ receivedBytes: 40 })))
    act(() =>
      vault.emit.novelAiDownload(
        download({ state: 'imported', receivedBytes: 100, found: 1, imported: 1 })
      )
    )
    act(() =>
      vault.emit.novelAiDownload(
        download({
          id: 'download-2',
          fileName: 'bulk.zip',
          kind: 'archive',
          state: 'imported',
          startedAt: '2026-10-01T10:01:00.000Z',
          found: 5,
          imported: 3,
          duplicates: 2
        })
      )
    )
    expect(within(trayButton).getByLabelText('2 new')).toBeInTheDocument()

    await user.click(trayButton)
    const list = await screen.findByRole('list', { name: 'Downloads' })
    const rows = within(list).getAllByRole('listitem')
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining('bulk.zip3 saved · 2 already in vault'),
      expect.stringContaining('image.pngSaved to vault')
    ])
    expect(within(trayButton).queryByLabelText(/new$/)).toBeNull()
  })

  it('clears finished downloads but keeps ones still in progress', async () => {
    const vault = createFakeVault({ categories })
    const { user } = renderApp('/novelai', { vault })
    const trayButton = await screen.findByRole('button', { name: 'Downloads' })
    act(() => vault.emit.novelAiDownload(download({ id: 'done', state: 'imported', imported: 1 })))
    act(() =>
      vault.emit.novelAiDownload(
        download({ id: 'busy', fileName: 'next.png', startedAt: '2026-10-01T10:05:00.000Z' })
      )
    )

    await user.click(trayButton)
    await user.click(await screen.findByRole('button', { name: 'Clear finished' }))

    const list = await screen.findByRole('list', { name: 'Downloads' })
    await waitFor(() =>
      expect(
        within(list)
          .getAllByRole('listitem')
          .map((row) => row.textContent)
      ).toEqual([expect.stringContaining('next.png')])
    )
    expect(vault.api.clearNovelAiDownloads).toHaveBeenCalledTimes(1)
  })

  it('reports failures with the reason', async () => {
    const vault = createFakeVault({ categories })
    const { user } = renderApp('/novelai', { vault })
    act(() =>
      vault.emit.novelAiDownload(
        download({
          state: 'failed',
          failed: 1,
          error: 'This PNG has no NovelAI metadata to import.'
        })
      )
    )

    await user.click(await screen.findByRole('button', { name: 'Downloads' }))
    expect(
      await screen.findByText('This PNG has no NovelAI metadata to import.')
    ).toBeInTheDocument()
  })
})

describe('NovelAI capture settings', () => {
  it('saves the categories downloaded images are filed under, and clears them when turned off', async () => {
    const vault = createFakeVault({ categories })
    const { user } = renderApp('/novelai', { vault })

    await user.click(await screen.findByRole('button', { name: 'Capture settings' }))
    const toggle = await screen.findByRole('checkbox', { name: 'Auto-categorize downloads' })
    await waitFor(() => expect(toggle).toBeEnabled())
    await user.click(toggle)
    const group = await screen.findByRole('group', { name: 'Categories for downloaded images' })
    await user.click(within(group).getByRole('button', { name: 'Landscapes' }))

    await waitFor(() =>
      expect(vault.api.setNovelAiConfig).toHaveBeenLastCalledWith({
        sessionId: expect.any(String),
        config: { autoCategoryIds: ['landscapes'] }
      })
    )
    expect(within(group).getByRole('button', { name: 'Landscapes' })).toHaveAttribute(
      'aria-pressed',
      'true'
    )

    await user.click(toggle)
    await waitFor(() =>
      expect(vault.api.setNovelAiConfig).toHaveBeenLastCalledWith({
        sessionId: expect.any(String),
        config: { autoCategoryIds: [] }
      })
    )
  })

  it('reopens with the saved categories selected', async () => {
    const vault = createFakeVault({ categories })
    await vault.api.setNovelAiConfig({
      sessionId: (await vault.api.getSession())?.id ?? '',
      config: { autoCategoryIds: ['favorites'] }
    })
    const { user } = renderApp('/novelai', { vault })

    await user.click(await screen.findByRole('button', { name: 'Capture settings' }))
    await waitFor(() =>
      expect(screen.getByRole('checkbox', { name: 'Auto-categorize downloads' })).toBeChecked()
    )
    const group = screen.getByRole('group', { name: 'Categories for downloaded images' })
    expect(within(group).getByRole('button', { name: 'Favorites' })).toHaveAttribute(
      'aria-pressed',
      'true'
    )
  })
})

describe('NovelAI capture vault', () => {
  function twoVaults(): FakeVault {
    return createFakeVault({
      categories,
      vaults: [
        {
          vaultPath: '/vaults/references.naivl',
          sessionId: 'references',
          displayName: 'References',
          open: true,
          categories: [{ id: 'reference-category', title: 'Reference category' }]
        }
      ]
    })
  }

  it('follows the active vault until another vault is chosen', async () => {
    const { user } = renderApp('/novelai', { vault: createFakeVault({ categories }) })
    await user.click(await screen.findByRole('button', { name: 'Capture settings' }))
    await screen.findByRole('checkbox', { name: 'Auto-categorize downloads' })
    // One vault open: nothing to choose.
    expect(screen.queryByRole('combobox', { name: 'Save downloads to' })).toBeNull()
  })

  it('saves downloads to the chosen vault and auto-categorizes with its categories', async () => {
    const vault = twoVaults()
    const { user } = renderApp('/novelai', { vault })

    await user.click(await screen.findByRole('button', { name: 'Capture settings' }))
    const target = await screen.findByRole('combobox', { name: 'Save downloads to' })
    await waitFor(() => expect(target).toBeEnabled())
    expect(target).toHaveTextContent('Active vault')
    await user.click(target)
    await user.click(await screen.findByRole('option', { name: 'References' }))
    await waitFor(() =>
      expect(vault.api.setNovelAiCaptureVault).toHaveBeenLastCalledWith({
        sessionId: 'references'
      })
    )

    const toggle = await screen.findByRole('checkbox', { name: 'Auto-categorize downloads' })
    await waitFor(() => expect(toggle).toBeEnabled())
    await user.click(toggle)
    const group = await screen.findByRole('group', { name: 'Categories for downloaded images' })
    await user.click(await within(group).findByRole('button', { name: 'Reference category' }))
    expect(within(group).queryByRole('button', { name: 'Landscapes' })).toBeNull()
    await waitFor(() =>
      expect(vault.api.setNovelAiConfig).toHaveBeenLastCalledWith({
        sessionId: 'references',
        config: { autoCategoryIds: ['reference-category'] }
      })
    )
    expect(vault.state.activeSessionId).toBe('session-1')

    // Reopening shows the saved choice.
    await user.keyboard('{Escape}')
    await user.click(screen.getByRole('button', { name: 'Capture settings' }))
    await waitFor(() =>
      expect(screen.getByRole('combobox', { name: 'Save downloads to' })).toHaveTextContent(
        'References'
      )
    )
  })

  it('goes back to the active vault when the chosen vault closes', async () => {
    const vault = twoVaults()
    await vault.api.setNovelAiCaptureVault({ sessionId: 'references' })
    const { user } = renderApp('/novelai', { vault })
    await act(() => vault.api.closeVault({ sessionId: 'references' }))

    await user.click(await screen.findByRole('button', { name: 'Capture settings' }))
    const toggle = await screen.findByRole('checkbox', { name: 'Auto-categorize downloads' })
    await waitFor(() => expect(toggle).toBeEnabled())
    expect(screen.queryByRole('combobox', { name: 'Save downloads to' })).toBeNull()
    await user.click(toggle)
    const group = await screen.findByRole('group', { name: 'Categories for downloaded images' })
    expect(within(group).getByRole('button', { name: 'Landscapes' })).toBeInTheDocument()
  })
})

describe('NovelAI tools', () => {
  it('opens inspect from its own rail item, keeping each page warm', async () => {
    const { user } = renderApp('/novelai', { vault: createFakeVault({ categories }) })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const generation = webviews()[0]
    expect(screen.queryByRole('radio', { name: 'Inspect' })).toBeNull()

    await user.click(screen.getByRole('link', { name: 'Inspect' }))
    await waitFor(() => expect(webviews()).toHaveLength(2))
    expect(screen.getByTestId('page-title')).toHaveTextContent('Inspect')
    const inspect = webviews().find((webview) => webview !== generation)
    expect(inspect?.getAttribute('src')).toBe(NOVELAI_PAGE_URLS.inspect)
    expect(generation.closest('[data-novelai-page]')).toHaveAttribute('inert')
    expect(inspect?.closest('[data-novelai-page]')).not.toHaveAttribute('inert')
    expect(host()).not.toHaveAttribute('inert')

    await user.click(screen.getByRole('link', { name: 'NovelAI' }))
    await waitFor(() =>
      expect(generation.closest('[data-novelai-page]')).not.toHaveAttribute('inert')
    )
    expect(webviews()).toEqual([generation, inspect])
  })

  it('loads only inspect when it is opened first', async () => {
    renderApp('/inspect', { vault: createFakeVault({ categories }) })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    expect(webviews()[0].getAttribute('src')).toBe(NOVELAI_PAGE_URLS.inspect)
  })
})

describe('NovelAI vault image picker', () => {
  function crossVaultPicker(): ReturnType<typeof renderApp> & { vault: FakeVault } {
    const vault = createFakeVault({
      categories,
      images: pickerImages,
      vaults: [
        {
          vaultPath: '/vaults/references.naivl',
          sessionId: 'references',
          displayName: 'References',
          open: true,
          categories: [{ id: 'reference-category', title: 'Reference category' }],
          // The same id in both vaults must resolve against the chosen source.
          images: dummyImages(1, () => ({
            captions: [{ type: 'generic', text: 'Reference image' }],
            categoryIds: ['reference-category']
          }))
        }
      ]
    })
    return { vault, ...renderApp('/novelai', { vault }) }
  }

  it('browses another vault while keeping the current vault active', async () => {
    const { vault, user } = crossVaultPicker()
    await openChooser(vault, { id: 'browse', multiple: true })
    await act(() => ensureAllGalleryItems('session-1'))
    const gallery = getGalleryCacheSnapshot('session-1')
    await user.click(within(pickerDialog()).getByRole('option', { name: 'Prompt 2' }))
    await user.click(screen.getByRole('combobox', { name: 'Source vault' }))
    await user.click(await screen.findByRole('option', { name: 'References' }))
    await waitFor(() => expect(tiles()).toEqual(['Reference image']))
    expect(screen.getByRole('button', { name: 'Use' })).toBeDisabled()
    expect(await screen.findByRole('button', { name: /Reference category/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Landscapes/ })).toBeNull()

    await user.dblClick(within(pickerDialog()).getByRole('option', { name: 'Reference image' }))
    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenCalledWith({
      sessionId: 'references',
      chooserId: 'browse',
      choice: { kind: 'vault', imageIds: ['image-0'] }
    })
    expect(vault.state.activeSessionId).toBe('session-1')
    expect(vault.api.setActiveVault).not.toHaveBeenCalled()
    expect(getGalleryCacheSnapshot('session-1')).toBe(gallery)

    await openChooser(vault, { id: 'browse-again', multiple: true })
    expect(screen.getByRole('button', { name: 'Use' })).toBeDisabled()
  })

  it('answers a webview file chooser using the selected source vault', async () => {
    const { vault, user } = crossVaultPicker()
    await waitFor(() => expect(webviews()).toHaveLength(1))
    act(() => vault.emit.novelAiFileChooser({ id: 'cross-vault', multiple: false }))
    await user.click(await screen.findByRole('combobox', { name: 'Source vault' }))
    await user.click(await screen.findByRole('option', { name: 'References' }))
    await waitFor(() => expect(tiles()).toEqual(['Reference image']))
    await user.dblClick(within(pickerDialog()).getByRole('option', { name: 'Reference image' }))
    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenCalledWith({
      sessionId: 'references',
      chooserId: 'cross-vault',
      choice: { kind: 'vault', imageIds: ['image-0'] }
    })
    expect(vault.state.activeSessionId).toBe('session-1')
    expect(vault.api.setActiveVault).not.toHaveBeenCalled()
  })

  it('falls back to the current vault if the source vault closes', async () => {
    const { vault, user } = crossVaultPicker()
    await openChooser(vault, { id: 'fallback', multiple: false })
    await user.click(screen.getByRole('combobox', { name: 'Source vault' }))
    await user.click(await screen.findByRole('option', { name: 'References' }))
    await waitFor(() => expect(tiles()).toEqual(['Reference image']))
    await user.click(within(pickerDialog()).getByRole('option', { name: 'Reference image' }))
    await act(() => vault.api.closeVault({ sessionId: 'references' }))
    await waitFor(() => expect(tiles()).toHaveLength(4))
    expect(screen.queryByRole('combobox', { name: 'Source vault' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Use' })).toBeDisabled()
  })

  it('picks several images in the order they were picked', async () => {
    const vault = createFakeVault({ categories, images: pickerImages })
    const { user } = renderApp('/novelai', { vault })

    await openChooser(vault, { id: 'several', multiple: true })
    expect(screen.queryByRole('combobox', { name: 'Source vault' })).toBeNull()
    await user.click(within(pickerDialog()).getByRole('option', { name: 'Prompt 3' }))
    await user.click(within(pickerDialog()).getByRole('option', { name: 'Prompt 1' }))
    await user.click(within(pickerDialog()).getByRole('button', { name: 'Use 2 images' }))

    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenCalledWith({
      sessionId: expect.any(String),
      chooserId: 'several',
      choice: { kind: 'vault', imageIds: ['image-3', 'image-1'] }
    })
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  })

  it('narrows by category or by a searched tag', async () => {
    const vault = createFakeVault({ categories, images: pickerImages })
    const { user } = renderApp('/novelai', { vault })
    await openChooser(vault, { id: 'narrow', multiple: true })
    const sidebar = within(pickerDialog()).getByRole('navigation', { name: 'Browse images by' })

    await user.click(within(sidebar).getByRole('button', { name: /Landscapes/ }))
    expect(tiles()).toEqual(['Prompt 1'])
    await user.click(within(sidebar).getByRole('button', { name: /Uncategorized/ }))
    expect(tiles()).toEqual(['Prompt 0', 'Prompt 3'])

    await user.type(within(sidebar).getByRole('searchbox', { name: 'Search categories' }), 'fav')
    expect(within(sidebar).queryByRole('button', { name: /Landscapes/ })).toBeNull()

    await user.click(within(sidebar).getByRole('radio', { name: 'Tags' }))
    const search = within(sidebar).getByRole('searchbox', { name: 'Search tags' })
    expect(search).toHaveValue('')
    await user.type(search, 'prompt 2')
    await user.click(await within(sidebar).findByRole('button', { name: /prompt 2/i }))
    // The tag's images load when it is picked.
    await waitFor(() => expect(tiles()).toEqual(['Prompt 2']))
  })

  it('picks a single image when the page asks for one, and double-click picks at once', async () => {
    const vault = createFakeVault({ categories, images: pickerImages })
    const { user } = renderApp('/novelai', { vault })
    await openChooser(vault, { id: 'single', multiple: false })

    const dialog = within(pickerDialog())
    await user.click(dialog.getByRole('option', { name: 'Prompt 0' }))
    await user.click(dialog.getByRole('option', { name: 'Prompt 2' }))
    expect(dialog.getByRole('option', { name: 'Prompt 0' })).toHaveAttribute(
      'aria-selected',
      'false'
    )
    await user.dblClick(dialog.getByRole('option', { name: 'Prompt 3' }))

    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenCalledWith({
      sessionId: expect.any(String),
      chooserId: 'single',
      choice: { kind: 'vault', imageIds: ['image-3'] }
    })
  })

  it('answers a NovelAI file chooser with a vault pick, the system dialog, or a cancel', async () => {
    const vault = createFakeVault({ categories, images: pickerImages })
    const { user } = renderApp('/novelai', { vault })
    await waitFor(() => expect(webviews()).toHaveLength(1))

    act(() => vault.emit.novelAiFileChooser({ id: 'chooser-1', multiple: false }))
    expect(
      await screen.findByRole('heading', { name: 'Choose from your vault' })
    ).toBeInTheDocument()
    await waitFor(() => expect(tiles()).toHaveLength(4))
    await user.click(within(pickerDialog()).getByRole('option', { name: 'Prompt 1' }))
    await user.click(within(pickerDialog()).getByRole('button', { name: 'Use' }))
    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenLastCalledWith({
      sessionId: expect.any(String),
      chooserId: 'chooser-1',
      choice: { kind: 'vault', imageIds: ['image-1'] }
    })

    act(() => vault.emit.novelAiFileChooser({ id: 'chooser-2', multiple: true }))
    await user.click(await screen.findByRole('button', { name: 'Browse your computer…' }))
    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenLastCalledWith({
      sessionId: expect.any(String),
      chooserId: 'chooser-2',
      choice: { kind: 'system' }
    })

    act(() => vault.emit.novelAiFileChooser({ id: 'chooser-3', multiple: false }))
    await screen.findByRole('heading', { name: 'Choose from your vault' })
    await user.keyboard('{Escape}')
    await waitFor(() =>
      expect(vault.api.resolveNovelAiFileChooser).toHaveBeenLastCalledWith({
        sessionId: expect.any(String),
        chooserId: 'chooser-3',
        choice: { kind: 'cancel' }
      })
    )
    expect(vault.api.resolveNovelAiFileChooser).toHaveBeenCalledTimes(3)
  })

  it('reports a failed answer and stays usable', async () => {
    const vault = createFakeVault({ categories, images: pickerImages })
    vault.faults.failTimes('resolveNovelAiFileChooser', 1, { code: 'novelai_unavailable' })
    const { user } = renderApp('/novelai', { vault })
    await openChooser(vault, { id: 'fails', multiple: false })
    await user.dblClick(within(pickerDialog()).getByRole('option', { name: 'Prompt 0' }))

    expect(await screen.findByText(/NovelAI is not ready for images yet/)).toBeInTheDocument()
    await openChooser(vault, { id: 'retry', multiple: false })
    expect(
      await screen.findByRole('heading', { name: 'Choose from your vault' })
    ).toBeInTheDocument()
  })

  it('has no insert button in the top bar; NovelAI opens the picker itself', async () => {
    renderApp('/novelai', { vault: createFakeVault({ categories }) })
    await screen.findByRole('button', { name: 'Capture settings' })
    expect(screen.queryByRole('button', { name: 'Insert from vault' })).toBeNull()
  })
})
