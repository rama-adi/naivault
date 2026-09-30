/* @vitest-environment jsdom */
import { createFakeVault, renderApp } from './harness'
import { act, screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { NovelAiDownload } from '../../src/shared'
import { NOVELAI_PARTITION, NOVELAI_START_URL } from '../../src/shared'
import { replaceNovelAiDownloads, setNovelAiTrayOpen } from '../../src/renderer/src/stores/novelai'

const categories = [
  { id: 'favorites', title: 'Favorites' },
  { id: 'landscapes', title: 'Landscapes' }
]

beforeEach(() => {
  // The download store lives for the app session; start every test with an empty tray.
  replaceNovelAiDownloads([])
  setNovelAiTrayOpen(true)
  setNovelAiTrayOpen(false)
})

function webviews(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>('webview'))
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
