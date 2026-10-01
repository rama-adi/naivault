/* @vitest-environment jsdom */
import { createFakeVault, dummyImages, renderApp, tileIds, type DummyImage } from './harness'
import { screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { naivaultErrorMessages, type TagSummary } from '../../src/shared'

function taggedImages(): DummyImage[] {
  return dummyImages(3, (index) => ({
    captions: [
      { type: 'generic', text: 'landscape' },
      { type: 'chara', text: ['hero', 'villain', 'sidekick'][index] }
    ]
  }))
}

function tagList(): HTMLElement {
  return screen.getByRole('list', { name: 'Tags' })
}

function tagButton(name: string): HTMLElement {
  return within(tagList()).getByRole('button', { name })
}

/** The tag whose gallery is open, as named by the gallery heading. */
function openTag(): string | null {
  return screen.queryByRole('heading', { level: 2 })?.textContent ?? null
}

describe('tags page', () => {
  it('opens the first tag, then keeps the chosen tag while the search hides it', async () => {
    const { user } = renderApp('/tags', { seed: { images: taggedImages() } })
    await waitFor(() => expect(openTag()).toBe('landscape'))
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2']))

    await user.click(tagButton('hero'))
    await waitFor(() => expect(openTag()).toBe('hero'))
    await waitFor(() => expect(tileIds()).toEqual(['image-0']))

    await user.type(screen.getByLabelText('Search tags'), 'VILL')
    await waitFor(() =>
      expect(within(tagList()).queryByRole('button', { name: 'hero' })).toBeNull()
    )
    expect(tagButton('villain')).toBeInTheDocument()
    expect(openTag()).toBe('hero')
    expect(tileIds()).toEqual(['image-0'])

    await user.clear(screen.getByLabelText('Search tags'))
    await waitFor(() => expect(tagButton('hero')).toHaveAttribute('data-active', 'true'))
  })

  it('loads a tag’s images only once it opens, also when the tags share no image', async () => {
    const images = dummyImages(4, (index) => ({
      captions: [{ type: 'generic', text: index < 2 ? 'aaa' : 'bbb' }]
    }))
    const { user, api } = renderApp('/tags', { seed: { images } })
    await waitFor(() => expect(openTag()).toBe('aaa'))
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-1']))
    expect(api.loadTagImageIds).toHaveBeenCalledTimes(1)

    await user.click(tagButton('bbb'))
    await waitFor(() => expect(tileIds()).toEqual(['image-2', 'image-3']))
    expect(api.loadTagImageIds).toHaveBeenLastCalledWith(
      expect.objectContaining({ type: 'generic', text: 'bbb' })
    )
    // Back to a tag already loaded: no second request for its ids.
    await user.click(tagButton('aaa'))
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-1']))
    expect(api.loadTagImageIds).toHaveBeenCalledTimes(2)
  })

  it('keeps the list during a resync and after a failed one', async () => {
    const { user, vault } = renderApp('/tags', { seed: { images: taggedImages() } })
    await waitFor(() => expect(openTag()).toBe('landscape'))

    const resync = vault.faults.hold('loadTagSummaries')
    await user.click(screen.getByRole('button', { name: 'Resync' }))
    await resync.next()
    expect(screen.queryByRole('status', { name: 'Loading tags' })).toBeNull()
    expect(tagButton('hero')).toBeInTheDocument()
    resync.stop()
    resync.releaseAll()
    await waitFor(() => expect(screen.getByRole('button', { name: 'Resync' })).toBeEnabled())

    vault.faults.failTimes('loadTagSummaries', 1, { code: 'native_failure' })
    await user.click(screen.getByRole('button', { name: 'Resync' }))
    expect(await screen.findByText('Failed to load tags')).toBeInTheDocument()
    expect(tagButton('hero')).toBeInTheDocument()
    expect(openTag()).toBe('landscape')
  })

  it('opens a tag whose images sit far beyond the first thumbnail page', async () => {
    const images = dummyImages(1500, (index) =>
      index === 1400 ? { captions: [{ type: 'generic', text: 'rare tag' }] } : { captions: [] }
    )
    const { api } = renderApp('/tags', { seed: { images } })

    await waitFor(() => expect(openTag()).toBe('rare tag'))
    await waitFor(() => expect(tileIds()).toEqual(['image-1400']))
    expect(api.loadThumbnailPage).toHaveBeenCalledWith(
      expect.objectContaining({ imageIds: ['image-1400'], offset: 0 })
    )
  })

  it('groups and filters a 20k tag index without stalling', async () => {
    const tags: TagSummary[] = Array.from({ length: 20_000 }, (_, index) => ({
      type: index % 3 === 0 ? 'chara' : 'generic',
      text: `tag-${String(index).padStart(5, '0')}`,
      normalizedText: `tag-${String(index).padStart(5, '0')}`,
      imageCount: 1
    }))
    const started = performance.now()
    const { user } = renderApp('/tags', { seed: { images: dummyImages(1), tags } })

    expect(
      await within(await screen.findByRole('list', { name: 'Tags' })).findByText('Generic Tags')
    ).toBeInTheDocument()
    const firstRender = performance.now() - started
    await user.type(screen.getByLabelText('Search tags'), '19999')
    await waitFor(() => expect(tagButton('tag-19999')).toBeInTheDocument())
    const total = performance.now() - started

    // Generous bounds: a quadratic grouping pass over 20k tags takes far longer than this.
    expect(firstRender).toBeLessThan(3000)
    expect(total).toBeLessThan(6000)
    expect(within(tagList()).getAllByRole('button')).toHaveLength(1)
  })

  it('does not render tag names while privacy mode is on', async () => {
    const { user } = renderApp('/tags', { seed: { images: taggedImages() } })
    await waitFor(() => expect(openTag()).toBe('landscape'))

    await user.click(screen.getByRole('button', { name: 'Hide private gallery details' }))

    expect(within(tagList()).queryByText('hero')).toBeNull()
    expect(within(tagList()).queryByText('villain')).toBeNull()
  })
})

describe('manage categories page', () => {
  const categories = [{ id: 'favorites', title: 'Favorites' }]

  /** Category links in the detail sidebar, readable even while a dialog hides it. */
  function sidebarLinks(): string[] {
    const nav = document.querySelector<HTMLElement>('aside[aria-label="Page navigation"]')
    if (!nav) return []
    return within(nav)
      .queryAllByRole('link', { hidden: true })
      .filter((link) => link.getAttribute('href')?.startsWith('#/categories/'))
      .map((link) => link.textContent ?? '')
  }

  it('adds a trimmed category and shows it everywhere', async () => {
    const { user, vault } = renderApp('/categories', { seed: { categories } })
    await waitFor(() => expect(sidebarLinks()).toEqual(['Favorites']))

    await user.type(screen.getByLabelText('Category title'), '  Portraits  {Enter}')

    await waitFor(() => expect(sidebarLinks()).toEqual(['Favorites', 'Portraits']))
    expect(vault.state.categories().map((category) => category.title)).toEqual([
      'Favorites',
      'Portraits'
    ])
    expect(screen.getByLabelText('Category title')).toHaveValue('')
  })

  it('keeps the typed title after a failed add so it can be retried', async () => {
    const vault = createFakeVault({ categories })
    vault.faults.failTimes('addCategory', 1, { code: 'access_denied' })
    const { user } = renderApp('/categories', { vault })
    await waitFor(() => expect(sidebarLinks()).toEqual(['Favorites']))

    await user.type(screen.getByLabelText('Category title'), 'Portraits{Enter}')
    expect(await screen.findByText(naivaultErrorMessages.access_denied)).toBeInTheDocument()
    expect(screen.getByLabelText('Category title')).toHaveValue('Portraits')

    await user.click(screen.getByRole('button', { name: 'Add' }))
    await waitFor(() => expect(sidebarLinks()).toEqual(['Favorites', 'Portraits']))
  })

  it('deletes a category only after confirmation and keeps its images', async () => {
    const images = dummyImages(2, () => ({ categoryIds: ['favorites'] }))
    const { user, vault } = renderApp('/categories', { seed: { categories, images } })
    await waitFor(() => expect(sidebarLinks()).toEqual(['Favorites']))

    const row = screen.getByTestId('category-row-favorites')
    await user.click(within(row).getByRole('button', { name: 'Delete' }))
    const dialog = await screen.findByRole('alertdialog', { name: /Delete .Favorites.\?/ })
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    expect(vault.state.categories()).toHaveLength(1)

    await user.click(within(row).getByRole('button', { name: 'Delete' }))
    const confirm = await screen.findByRole('alertdialog', { name: /Delete .Favorites.\?/ })
    await user.click(within(confirm).getByRole('button', { name: 'Delete' }))

    await waitFor(() => expect(sidebarLinks()).toEqual([]))
    expect(vault.state.imageIds()).toEqual(['image-0', 'image-1'])
    expect(vault.state.categoryIdsOf('image-0')).toEqual([])
  })

  it('keeps the category and reports the error when deleting fails', async () => {
    const vault = createFakeVault({ categories })
    vault.faults.fail('deleteCategory', { code: 'access_denied' })
    const { user } = renderApp('/categories', { vault })
    await waitFor(() => expect(sidebarLinks()).toEqual(['Favorites']))

    const row = screen.getByTestId('category-row-favorites')
    await user.click(within(row).getByRole('button', { name: 'Delete' }))
    const dialog = await screen.findByRole('alertdialog', { name: /Delete .Favorites.\?/ })
    await user.click(within(dialog).getByRole('button', { name: 'Delete' }))

    expect(await screen.findByText(naivaultErrorMessages.access_denied)).toBeInTheDocument()
    expect(sidebarLinks()).toEqual(['Favorites'])
    expect(within(dialog).getByRole('button', { name: 'Delete' })).toBeEnabled()
  })
})
