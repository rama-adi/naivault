/* @vitest-environment jsdom */
import {
  activeSession,
  createFakeVault,
  dummyImages,
  findGrid,
  isViewerOpen,
  loadingSkeletonVisible,
  queryGrid,
  renderApp,
  selectedCount,
  selectedTileIds,
  tile,
  tileIds,
  viewedImageLabel,
  type DummyImage
} from './harness'
import { screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import {
  naivaultErrorMessages,
  type AssignCategoryRequest,
  type DeleteImageRequest
} from '../../src/shared'

const categories = [
  { id: 'favorites', title: 'Favorites' },
  { id: 'landscapes', title: 'Landscapes' }
]

function freshImage(imageId: string, caption: string): DummyImage {
  return {
    imageId,
    createdAt: '2027-01-01T00:00:00.000Z',
    captions: [{ type: 'generic', text: caption }],
    categoryIds: []
  }
}

async function openInspector(user: ReturnType<typeof renderApp>['user']): Promise<HTMLElement> {
  await user.click(screen.getByRole('button', { name: 'Inspector' }))
  return screen.findByRole('complementary', { name: 'Inspector' })
}

async function selectRange(
  user: ReturnType<typeof renderApp>['user'],
  fromId: string,
  toId: string
): Promise<void> {
  await user.click(tile(fromId))
  await user.keyboard('{Shift>}')
  await user.click(tile(toId))
  await user.keyboard('{/Shift}')
}

describe('gallery background revalidation', () => {
  it('keeps the grid, selection and scroll owner mounted while a vault change refetches', async () => {
    const { user, vault } = renderApp('/items', { seed: { images: dummyImages(4) } })
    await findGrid()
    await user.click(tile('image-2'))
    const grid = queryGrid()

    const refetch = vault.faults.hold('loadThumbnailPage')
    vault.external.addImage(freshImage('fresh', 'Fresh upload'))
    vault.emit.vaultChanged()
    const call = await refetch.next()

    expect(queryGrid()).toBe(grid)
    expect(loadingSkeletonVisible()).toBe(false)
    expect(screen.queryByText(/Loading thumbnails:/)).not.toBeInTheDocument()
    expect(selectedTileIds()).toEqual(['image-2'])

    call.release()
    await waitFor(() =>
      expect(tileIds()).toEqual(['fresh', 'image-0', 'image-1', 'image-2', 'image-3'])
    )
    expect(queryGrid()).toBe(grid)
    expect(selectedTileIds()).toEqual(['image-2'])
  })

  it('keeps the last good tiles when a background refresh fails, then recovers', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const { vault, api } = renderApp('/items', { seed: { images: dummyImages(3) } })
    await findGrid()

    vault.faults.failTimes('loadThumbnailPage', 1, { code: 'native_failure' })
    vault.external.deleteImage('image-1')
    vault.emit.vaultChanged()
    await waitFor(() => expect(api.loadThumbnailPage).toHaveBeenCalledTimes(2))
    await waitFor(() => expect(warn).toHaveBeenCalled())

    expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2'])
    expect(screen.queryByText('Failed to load thumbnails')).not.toBeInTheDocument()

    vault.emit.vaultChanged()
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-2']))
  })

  it('offers a retry when the first load fails and recovers from an intermittent fault', async () => {
    const vault = createFakeVault({ images: dummyImages(2) })
    vault.faults.failTimes('loadThumbnailPage', 1, { code: 'native_failure' })
    const { user } = renderApp('/items', { vault })

    expect(await screen.findByText('Failed to load thumbnails')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))

    await findGrid()
    expect(tileIds()).toEqual(['image-0', 'image-1'])
  })
})

describe('gallery delete', () => {
  it('keeps keys pressed inside the delete dialog out of the gallery', async () => {
    const { user, api } = renderApp('/items', { seed: { images: dummyImages(4) } })
    await findGrid()
    await selectRange(user, 'image-0', 'image-2')
    expect(selectedTileIds()).toEqual(['image-0', 'image-1', 'image-2'])

    await user.keyboard('{Control>}{Backspace}{/Control}')
    await screen.findByRole('alertdialog', { name: 'Delete 3 images?' })
    await user.keyboard('{ArrowRight}{ArrowDown}{ArrowLeft}{Control>}a{/Control}')
    expect(selectedTileIds()).toEqual(['image-0', 'image-1', 'image-2'])

    // Escape closes the dialog only; it must not also clear the gallery selection.
    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(selectedTileIds()).toEqual(['image-0', 'image-1', 'image-2'])

    // Enter activates the focused Cancel button; it must not also open the viewer.
    tile('image-0').focus()
    await user.keyboard('{Control>}{Backspace}{/Control}')
    await screen.findByRole('alertdialog', { name: 'Delete 3 images?' })
    await user.keyboard('{Enter}')
    await waitFor(() => expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument())
    expect(isViewerOpen()).toBe(false)
    expect(selectedTileIds()).toEqual(['image-0', 'image-1', 'image-2'])
    expect(api.deleteImage).not.toHaveBeenCalled()
  })

  it('deletes exactly the images the dialog named even if the selection changes under it', async () => {
    const { user, vault, api } = renderApp('/items', { seed: { images: dummyImages(4) } })
    await findGrid()
    await selectRange(user, 'image-0', 'image-1')
    await user.keyboard('{Control>}{Backspace}{/Control}')
    const dialog = await screen.findByRole('alertdialog', { name: 'Delete 2 images?' })

    // Another device deletes image-1; the refresh prunes it from the live selection.
    vault.external.deleteImage('image-1')
    vault.emit.vaultChanged()
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-2', 'image-3']))
    expect(selectedTileIds()).toEqual(['image-0'])

    await user.click(within(dialog).getByRole('button', { name: 'Delete' }))
    await waitFor(() => expect(api.deleteImage).toHaveBeenCalledTimes(2))
    const deleted = api.deleteImage.mock.calls.map(([request]) => request.imageId).sort()
    expect(deleted).toEqual(['image-0', 'image-1'])
    await waitFor(() => expect(tileIds()).toEqual(['image-2', 'image-3']))
    expect(vault.state.imageIds()).toEqual(['image-2', 'image-3'])
  })

  it('removes only the images that were deleted when part of a batch fails', async () => {
    const { user, vault } = renderApp('/items', { seed: { images: dummyImages(4) } })
    vault.faults.failWhen(
      'deleteImage',
      (request: DeleteImageRequest) => request.imageId === 'image-1',
      { code: 'access_denied' }
    )
    await findGrid()
    await selectRange(user, 'image-0', 'image-2')
    await user.keyboard('{Control>}{Backspace}{/Control}')
    const dialog = await screen.findByRole('alertdialog', { name: 'Delete 3 images?' })
    await user.click(within(dialog).getByRole('button', { name: 'Delete' }))

    await waitFor(() => expect(tileIds()).toEqual(['image-1', 'image-3']))
    expect(selectedTileIds()).toEqual(['image-1'])
    expect(vault.state.imageIds()).toEqual(['image-1', 'image-3'])
    expect(await screen.findByText('Deleted 2 images')).toBeInTheDocument()
    expect(await screen.findByText(naivaultErrorMessages.access_denied)).toBeInTheDocument()
  })

  it('keeps an image the vault reports as not deleted', async () => {
    const { user, vault, api } = renderApp('/items', { seed: { images: dummyImages(2) } })
    await findGrid()
    api.deleteImage.mockResolvedValueOnce({ deleted: false })
    await user.click(tile('image-0'))
    await user.keyboard('{Control>}{Backspace}{/Control}')

    expect(await screen.findByText('1 image could not be deleted')).toBeInTheDocument()
    expect(tileIds()).toEqual(['image-0', 'image-1'])
    expect(selectedTileIds()).toEqual(['image-0'])
    expect(vault.state.imageIds()).toEqual(['image-0', 'image-1'])
  })
})

describe('gallery viewer', () => {
  it('opens on double-click and returns to the grid on Escape with the selection kept', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(4) } })
    await findGrid()

    await user.dblClick(tile('image-1'))
    expect(isViewerOpen()).toBe(true)
    expect(viewedImageLabel()).toBe('Prompt 1')

    await user.keyboard('{Escape}')
    await findGrid()
    expect(isViewerOpen()).toBe(false)
    expect(selectedTileIds()).toEqual(['image-1'])
  })

  it('keeps the selection when the viewed image itself is clicked', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(3) } })
    await findGrid()
    await user.dblClick(tile('image-1'))

    const [viewedImage] = screen.getAllByRole('img', { name: 'Prompt 1' })
    await user.click(viewedImage)

    expect(viewedImageLabel()).toBe('Prompt 1')
    expect(selectedCount()).toBe(1)
  })

  it.each([
    { start: 'image-2', neighbour: 'image-3', case: 'the next image' },
    { start: 'image-4', neighbour: 'image-3', case: 'the previous image at the end' }
  ])('selects $case after deleting in the viewer', async ({ start, neighbour }) => {
    const { user, vault } = renderApp('/items', { seed: { images: dummyImages(5) } })
    await findGrid()
    await user.dblClick(tile(start))

    await user.keyboard('{Control>}{Backspace}{/Control}')
    await waitFor(() => expect(vault.state.imageIds()).not.toContain(start))
    expect(isViewerOpen()).toBe(true)

    await user.keyboard('{Escape}')
    await findGrid()
    expect(selectedTileIds()).toEqual([neighbour])
  })

  // BUG: after a mid-list delete the viewer keeps showing the deleted image and loads the
  // wrong full image. performDelete -> selectOnly(neighbour) (gallery-view.tsx:468 -> :371)
  // stores the neighbour's index from the pre-delete index map; the ref sync effect
  // (gallery-view.tsx:191) does not re-run because the new primary index equals the old one,
  // so loadSelectedThenPrefetch (gallery-view.tsx:346) reads visibleItemsRef at a stale index.
  it('shows the neighbour image after deleting mid-list in the viewer', async () => {
    const { user, vault } = renderApp('/items', { seed: { images: dummyImages(5) } })
    await findGrid()
    await user.dblClick(tile('image-2'))
    expect(viewedImageLabel()).toBe('Prompt 2')

    await user.keyboard('{Control>}{Backspace}{/Control}')
    await waitFor(() => expect(vault.state.imageIds()).not.toContain('image-2'))

    await waitFor(() => expect(viewedImageLabel()).toBe('Prompt 3'), { timeout: 500 })
    await user.keyboard('{ArrowRight}')
    expect(viewedImageLabel()).toBe('Prompt 4')
  })

  it('keeps arrow-key navigation working after the chevrons are clicked', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(4) } })
    await findGrid()
    await user.dblClick(tile('image-0'))

    await user.click(screen.getByRole('button', { name: 'Next image' }))
    expect(viewedImageLabel()).toBe('Prompt 1')

    await user.keyboard('{ArrowRight}')
    expect(viewedImageLabel()).toBe('Prompt 2')
    await user.keyboard('{ArrowLeft}{ArrowLeft}')
    expect(viewedImageLabel()).toBe('Prompt 0')

    // Enter on a focused chevron activates it; it is not also the "toggle inspector" shortcut.
    await user.click(screen.getByRole('button', { name: 'Next image' }))
    await user.keyboard('{Enter}')
    expect(viewedImageLabel()).toBe('Prompt 2')
    expect(screen.queryByRole('complementary', { name: 'Inspector' })).not.toBeInTheDocument()
  })

  it('pauses background hydration while viewing and finishes it after returning', async () => {
    const vault = createFakeVault({ images: dummyImages(2500) })
    const secondPage = vault.faults.hold('loadThumbnailPage', {
      when: (request) => request.offset === 1000,
      times: 1
    })
    const { user, api } = renderApp('/items', { vault })
    await findGrid()
    const pageTwo = await secondPage.next()

    await user.dblClick(tile('image-0'))
    pageTwo.release()
    // Page two lands while viewing; the loop then parks instead of fetching page three.
    expect(await screen.findByText('Loading thumbnails: 2000 of 2500 loaded')).toBeInTheDocument()
    const offsets = (): Array<number | undefined> =>
      api.loadThumbnailPage.mock.calls.map(([request]) => request.offset)
    expect(offsets()).toEqual([0, 1000])

    await user.keyboard('{Escape}')
    await waitFor(() => expect(offsets()).toEqual([0, 1000, 2000]))
    await waitFor(() => expect(screen.queryByText(/Loading thumbnails:/)).toBeNull())
    expect(screen.getByText('2500 items')).toBeInTheDocument()
  })

  it('shows full images through the protocol URL instead of full-image IPC', async () => {
    const { user, api } = renderApp('/items', { seed: { images: dummyImages(2) } })
    await findGrid()
    await user.dblClick(tile('image-0'))

    await waitFor(() =>
      expect(
        [...document.images].some(
          (image) =>
            image.src.startsWith('naivault-image://full') && image.src.includes('imageId=image-0')
        )
      ).toBe(true)
    )
    expect(api.loadFullImage).not.toHaveBeenCalled()
  })
})

describe('gallery inspector', () => {
  const withMetadata = (): DummyImage[] =>
    dummyImages(3, (index) => ({
      captions: [],
      metadata: { prompt: `only-in-metadata-${index}`, extra: {} }
    }))

  it('never shows the previous image metadata while the next one loads', async () => {
    const { user, vault, api } = renderApp('/items', { seed: { images: withMetadata() } })
    await findGrid()
    await user.click(tile('image-0'))
    const inspector = await openInspector(user)
    expect(await within(inspector).findByText('only-in-metadata-0')).toBeInTheDocument()

    const metadata = vault.faults.hold('loadImageMetadata')
    await user.click(tile('image-1'))
    const slow = await metadata.next()
    expect(slow.args[0]).toMatchObject({ imageId: 'image-1' })
    expect(within(inspector).queryByText('only-in-metadata-0')).not.toBeInTheDocument()

    // Moving on before the slow answer lands: the late answer must not replace image-0's data.
    await user.click(tile('image-0'))
    expect(await within(inspector).findByText('only-in-metadata-0')).toBeInTheDocument()
    slow.release()
    await waitFor(() => expect(slow.settled).toBe(true))
    expect(within(inspector).queryByText('only-in-metadata-1')).not.toBeInTheDocument()
    // image-0 came from the per-gallery cache: two loads in total.
    expect(api.loadImageMetadata).toHaveBeenCalledTimes(2)
  })

  it('loads an image’s captions only when it has no prompt metadata', async () => {
    const images = dummyImages(2, (index) =>
      index === 0
        ? { captions: [{ type: 'generic', text: 'caption-only' }], metadata: null }
        : { metadata: { prompt: 'from-metadata', extra: {} } }
    )
    const { user, api } = renderApp('/items', { seed: { images } })
    await findGrid()
    // Gallery rows carry a title and a search blob, never the captions themselves.
    const page = await api.loadThumbnailPage.mock.results[0]?.value
    expect(page.items[0]).not.toHaveProperty('captions')

    await user.click(tile('image-1'))
    const inspector = await openInspector(user)
    expect(await within(inspector).findByText('from-metadata')).toBeInTheDocument()
    expect(api.loadImageCaptions).not.toHaveBeenCalled()

    await user.click(tile('image-0'))
    expect(await within(inspector).findByText('caption-only')).toBeInTheDocument()
    expect(api.loadImageCaptions).toHaveBeenCalledTimes(1)
    expect(api.loadImageCaptions).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-0'
    })
  })

  it('does not load metadata while the inspector is hidden', async () => {
    const { user, api } = renderApp('/items', { seed: { images: withMetadata() } })
    await findGrid()
    await user.click(tile('image-0'))
    await user.keyboard('{ArrowRight}{ArrowRight}')
    expect(api.loadImageMetadata).not.toHaveBeenCalled()

    const inspector = await openInspector(user)
    expect(await within(inspector).findByText('only-in-metadata-2')).toBeInTheDocument()
    expect(api.loadImageMetadata).toHaveBeenCalledTimes(1)

    await user.click(within(inspector).getByRole('button', { name: 'Close inspector' }))
    await user.click(tile('image-1'))
    expect(api.loadImageMetadata).toHaveBeenCalledTimes(1)
  })

  it('assigns a category to every selected image and updates the sidebar count', async () => {
    const { user, vault, api } = renderApp('/items', {
      seed: { images: dummyImages(3), categories }
    })
    await findGrid()
    await user.click(tile('image-0'))
    await user.keyboard('{Control>}a{/Control}')
    const inspector = await openInspector(user)

    await user.click(within(inspector).getByRole('button', { name: 'Favorites' }))

    await waitFor(() => expect(api.assignCategory).toHaveBeenCalledTimes(3))
    expect(await screen.findByText('Assigned 3 images')).toBeInTheDocument()
    for (const imageId of ['image-0', 'image-1', 'image-2']) {
      expect(vault.state.categoryIdsOf(imageId)).toEqual(['favorites'])
    }
    const nav = screen.getByRole('complementary', { name: 'Page navigation' })
    await waitFor(() =>
      expect(within(nav).getByRole('link', { name: 'Favorites' }).closest('li')).toHaveTextContent(
        '3'
      )
    )
  })

  it('reports an assign failure, unlocks the controls, and succeeds on retry', async () => {
    const { user, vault } = renderApp('/items', { seed: { images: dummyImages(3), categories } })
    vault.faults.failWhen(
      'assignCategory',
      (request: AssignCategoryRequest) => request.imageId === 'image-1',
      { code: 'access_denied' }
    )
    await findGrid()
    await user.click(tile('image-0'))
    await user.keyboard('{Control>}a{/Control}')
    const inspector = await openInspector(user)

    await user.click(within(inspector).getByRole('button', { name: 'Favorites' }))
    expect(await screen.findByText(naivaultErrorMessages.access_denied)).toBeInTheDocument()
    expect(screen.queryByText('Assigned 3 images')).not.toBeInTheDocument()
    await waitFor(() =>
      expect(within(inspector).getByRole('button', { name: 'Favorites' })).toBeEnabled()
    )
    expect(selectedTileIds()).toEqual(['image-0', 'image-1', 'image-2'])

    vault.faults.clear()
    await user.click(within(inspector).getByRole('button', { name: 'Favorites' }))
    expect(await screen.findByText('Assigned 3 images')).toBeInTheDocument()
    expect(vault.state.categoryIdsOf('image-1')).toEqual(['favorites'])
  })
})

describe('gallery routes and selection', () => {
  const split = (): DummyImage[] =>
    dummyImages(4, (index) => ({ categoryIds: [index < 2 ? 'favorites' : 'landscapes'] }))

  it('starts a different category with a fresh selection and the grid mode', async () => {
    const { user } = renderApp('/categories/favorites', { seed: { images: split(), categories } })
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-1']))
    await user.click(tile('image-1'))
    await user.dblClick(tile('image-1'))
    expect(isViewerOpen()).toBe(true)

    const nav = screen.getByRole('complementary', { name: 'Page navigation' })
    await user.click(within(nav).getByRole('link', { name: 'Landscapes' }))

    await waitFor(() => expect(tileIds()).toEqual(['image-2', 'image-3']))
    expect(isViewerOpen()).toBe(false)
    expect(selectedTileIds()).toEqual([])
    expect(selectedCount()).toBe(0)
  })

  it('keeps hydrated thumbnails on screen when switching to a category', async () => {
    const { user, api } = renderApp('/items', { seed: { images: split(), categories } })
    await findGrid()
    const nav = screen.getByRole('complementary', { name: 'Page navigation' })

    await user.click(within(nav).getByRole('link', { name: 'Favorites' }))

    expect(tileIds()).toEqual(['image-0', 'image-1'])
    expect(loadingSkeletonVisible()).toBe(false)
    // Category views filter the shared session cache instead of refetching per category.
    expect(api.loadThumbnailPage.mock.calls.some(([request]) => request.categoryId)).toBe(false)
  })

  it('finds search matches beyond the first page without server-side filtering', async () => {
    const images = dummyImages(1001, (index) =>
      index === 1000 ? { captions: [{ type: 'generic', text: 'distant-match' }] } : {}
    )
    const { user, api } = renderApp('/items', { seed: { images } })
    await findGrid()

    await user.type(screen.getByLabelText('Search captions'), 'distant-match')

    await waitFor(() => expect(tileIds()).toEqual(['image-1000']))
    expect(api.loadThumbnailPage).toHaveBeenCalledWith(expect.objectContaining({ offset: 1000 }))
    expect(api.loadThumbnailPage.mock.calls.some(([request]) => request.filters)).toBe(false)
  })

  it('mounts only the visible rows of a large gallery', async () => {
    renderApp('/items', { seed: { images: dummyImages(300) } })
    await findGrid()
    await waitFor(() => {
      expect(tileIds().length).toBeGreaterThan(0)
      expect(tileIds().length).toBeLessThan(100)
    })
  })

  it('clears the selection when the empty grid surface is pressed', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(3) } })
    await findGrid()
    await user.click(tile('image-0'))
    await user.keyboard('{Control>}a{/Control}')
    expect(selectedTileIds()).toHaveLength(3)

    await user.pointer({ keys: '[MouseLeft]', target: screen.getByTestId('virtual-grid-spacer') })

    expect(selectedTileIds()).toEqual([])
  })
})

describe('gallery keyboard and clipboard', () => {
  it('keeps select-all and copy inside the search field', async () => {
    const { user, api } = renderApp('/items', { seed: { images: dummyImages(4) } })
    await findGrid()
    await user.click(tile('image-0'))
    const search = screen.getByLabelText<HTMLInputElement>('Search captions')

    await user.type(search, 'Prompt')
    await user.keyboard('{Control>}a{/Control}{Control>}c{/Control}')
    expect(search.selectionStart).toBe(0)
    expect(search.selectionEnd).toBe('Prompt'.length)

    await user.keyboard('{Escape}{ArrowRight}{Enter}')
    expect(selectedTileIds()).toEqual(['image-0'])
    expect(isViewerOpen()).toBe(false)
    expect(api.copyFullImage).not.toHaveBeenCalled()
  })

  it('copies the selection with Ctrl+C and reports a copy failure', async () => {
    const { user, vault, api } = renderApp('/items', { seed: { images: dummyImages(2) } })
    await findGrid()
    await user.click(tile('image-1'))

    await user.keyboard('{Control>}c{/Control}')
    expect(api.copyFullImage).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-1'
    })
    expect(await screen.findByText('Copied full-size image')).toBeInTheDocument()

    vault.faults.failTimes('copyFullImage', 1, { code: 'missing_file' })
    await user.keyboard('{Control>}c{/Control}')
    expect(await screen.findByText(naivaultErrorMessages.missing_file)).toBeInTheDocument()
  })

  it('does not leak captions or category names while privacy mode is on', async () => {
    const images = dummyImages(2, (index) => ({
      captions: [{ type: 'generic', text: `secret caption ${index}` }],
      categoryIds: ['favorites']
    }))
    const { user } = renderApp('/items', { seed: { images, categories } })
    await findGrid()
    expect(screen.getByText('secret caption 0')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Hide private gallery details' }))

    expect(screen.queryByText(/secret caption/)).not.toBeInTheDocument()
    expect(screen.queryByText('Favorites')).not.toBeInTheDocument()
    expect(tileIds()).toHaveLength(2)
    expect(within(queryGrid()!).getAllByRole('gridcell', { name: 'Hidden image' })).toHaveLength(2)
  })
})
