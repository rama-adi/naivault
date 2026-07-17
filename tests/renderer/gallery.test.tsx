/* @vitest-environment jsdom */
import '@testing-library/jest-dom/vitest'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  BoundedFullImageSourceCache,
  GRID_GAP,
  GRID_PADDING,
  GRID_ROW_GAP,
  estimateGridColumnCount,
  estimateGridRowHeight,
  estimateGridTileHeight,
  estimateGridTileWidth
} from '../../src/renderer/src/routes/gallery/utils'
import {
  clearGalleryCache,
  ensureGalleryCache,
  GALLERY_CONFIG,
  getGalleryCacheSnapshot,
  pauseGalleryCacheHydration,
  refreshGalleryCache
} from '../../src/renderer/src/stores/gallery-cache'
import { clearTagsCache } from '../../src/renderer/src/stores/tags-cache'
import { setPrivacyMode } from '../../src/renderer/src/stores/privacy-mode'
import App from '../../src/renderer/src/App'
import type {
  Category,
  NaiVaultApi,
  Thumbnail,
  ThumbnailPage,
  VaultSession
} from '../../src/shared'

const activeSession: VaultSession = {
  id: 'session-1',
  vaultPath: '/vaults/main.naivl',
  lockMode: 'password',
  openedAt: '2026-05-15T10:00:00.000Z'
}

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (error: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((nextResolve, nextReject) => {
    resolve = nextResolve
    reject = nextReject
  })
  return { promise, resolve, reject }
}

class ResizeObserverMock {
  observe = vi.fn()
  unobserve = vi.fn()
  disconnect = vi.fn()
}

class IntersectionObserverMock {
  observe = vi.fn()
  unobserve = vi.fn()
  disconnect = vi.fn()
  takeRecords = vi.fn(() => [])
  root = null
  rootMargin = ''
  thresholds = []
  constructor(_callback: IntersectionObserverCallback) {
    void _callback
  }
}

class ImmediateImageMock {
  decoding = 'auto'
  src = ''
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  decode = vi.fn(async () => undefined)
}

function installNaiVaultApi(overrides: Partial<NaiVaultApi> = {}): NaiVaultApi {
  const api = {
    createVault: vi.fn<NaiVaultApi['createVault']>(async () => activeSession),
    openVault: vi.fn<NaiVaultApi['openVault']>(async () => activeSession),
    closeVault: vi.fn<NaiVaultApi['closeVault']>(async () => ({ closed: true })),
    getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
    getVaultCompression: vi.fn<NaiVaultApi['getVaultCompression']>(async () => ({
      algorithm: 'none',
      originalVaultSize: 0,
      currentVaultSize: 0,
      originalPayloadBytes: 0,
      storedPayloadBytes: 0
    })),
    compressVault: vi.fn<NaiVaultApi['compressVault']>(async (request) => ({
      algorithm: request.algorithm,
      originalVaultSize: 0,
      currentVaultSize: 0,
      originalPayloadBytes: 0,
      storedPayloadBytes: 0,
      processed: 0,
      remaining: 0,
      total: 0,
      finalized: true
    })),
    onCompressionProgress: vi.fn<NaiVaultApi['onCompressionProgress']>(() => () => undefined),
    migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(async () => ({
      schemaVersion: 2,
      backcompatTarget: null,
      migrated: true
    })),
    onMigrationProgress: vi.fn<NaiVaultApi['onMigrationProgress']>(() => () => undefined),
    loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
      page(Array.from({ length: 12 }, (_, index) => thumbnail(index)))
    ),
    loadCaptions: vi.fn<NaiVaultApi['loadCaptions']>(async () => []),
    loadTagSummaries: vi.fn<NaiVaultApi['loadTagSummaries']>(async () => []),
    loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => []),
    loadFullImage: vi.fn<NaiVaultApi['loadFullImage']>(async (request) => ({
      imageId: request.imageId,
      mimeType: 'image/png',
      width: 1200,
      height: 900,
      data: new Uint8Array([137, 80, 78, 71])
    })),
    loadImageMetadata: vi.fn<NaiVaultApi['loadImageMetadata']>(async () => null),
    copyFullImage: vi.fn<NaiVaultApi['copyFullImage']>(async () => ({ copied: true })),
    insertImage: vi.fn<NaiVaultApi['insertImage']>(async () => ({ imageId: 'image-1' })),
    deleteImage: vi.fn<NaiVaultApi['deleteImage']>(async () => ({ deleted: true })),
    addCategory: vi.fn<NaiVaultApi['addCategory']>(async () => ({ categoryId: 'category-1' })),
    deleteCategory: vi.fn<NaiVaultApi['deleteCategory']>(async () => ({ deleted: true })),
    assignCategory: vi.fn<NaiVaultApi['assignCategory']>(async () => ({ assigned: true })),
    selectImportFile: vi.fn<NaiVaultApi['selectImportFile']>(async () => ({ filePath: null })),
    previewImport: vi.fn<NaiVaultApi['previewImport']>(async (request) => ({
      filePath: request.filePath,
      fileName: request.filePath.split('/').at(-1) ?? request.filePath,
      metadata: null,
      captions: [],
      canImport: false
    })),
    importImageFile: vi.fn<NaiVaultApi['importImageFile']>(async () => ({
      imageId: 'image-1',
      preview: {
        filePath: '/tmp/image.png',
        fileName: 'image.png',
        metadata: { prompt: 'prompt', extra: {} },
        captions: [],
        canImport: true
      }
    })),
    createBulkIngestFolder: vi.fn<NaiVaultApi['createBulkIngestFolder']>(async () => ({
      folderPath: '/tmp/naivault-bulk-test',
      uploadPath: '/tmp/naivault-bulk-test/UPLOAD IMAGES HERE'
    })),
    openBulkIngestFolder: vi.fn<NaiVaultApi['openBulkIngestFolder']>(async () => undefined),
    scanBulkIngestFolder: vi.fn<NaiVaultApi['scanBulkIngestFolder']>(async (request) => ({
      folderPath: request.folderPath,
      rows: []
    })),
    cleanupBulkIngestFolder: vi.fn<NaiVaultApi['cleanupBulkIngestFolder']>(async () => ({
      cleaned: true
    })),
    dropFilesToBulkIngestFolder: vi.fn<NaiVaultApi['dropFilesToBulkIngestFolder']>(async () => ({
      copied: 0,
      skipped: 0
    })),
    ...overrides
  } satisfies NaiVaultApi

  Object.defineProperty(window, 'naivault', {
    configurable: true,
    value: api
  })

  return api
}

function renderApp(route = '/items', overrides: Partial<NaiVaultApi> = {}): NaiVaultApi {
  window.location.hash = route
  const api = installNaiVaultApi(overrides)
  render(React.createElement(App))
  return api
}

beforeEach(() => {
  Object.defineProperty(window, 'matchMedia', {
    configurable: true,
    value: vi.fn().mockImplementation((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn()
    }))
  })
  Object.defineProperty(window, 'ResizeObserver', {
    configurable: true,
    value: ResizeObserverMock
  })
  Object.defineProperty(globalThis, 'ResizeObserver', {
    configurable: true,
    value: ResizeObserverMock
  })
  Object.defineProperty(window, 'IntersectionObserver', {
    configurable: true,
    value: IntersectionObserverMock
  })
  Object.defineProperty(globalThis, 'IntersectionObserver', {
    configurable: true,
    value: IntersectionObserverMock
  })
  Object.defineProperty(window, 'Image', {
    configurable: true,
    value: ImmediateImageMock
  })
  Object.defineProperty(globalThis, 'Image', {
    configurable: true,
    value: ImmediateImageMock
  })
  window.HTMLElement.prototype.scrollIntoView = vi.fn()
  window.HTMLElement.prototype.hasPointerCapture = vi.fn(() => false)
  window.HTMLElement.prototype.releasePointerCapture = vi.fn()
  window.localStorage.setItem('naivault.hasSeenWelcome', '1')
})

afterEach(() => {
  cleanup()
  clearGalleryCache()
  clearTagsCache()
  setPrivacyMode(false)
  vi.restoreAllMocks()
  window.localStorage.clear()
})

describe('renderer gallery grid', () => {
  it('preloads tag summaries when first loading gallery thumbnails', async () => {
    const thumbnailPage = deferred<ThumbnailPage>()
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(() => thumbnailPage.promise)
    })

    await waitFor(() => expect(api.loadThumbnailPage).toHaveBeenCalledTimes(1))
    expect(api.loadTagSummaries).toHaveBeenCalledWith(activeSession.id)

    thumbnailPage.resolve(page([thumbnail(0)], { total: 1 }))
    await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
  })

  it('renders a virtualized thumbnail grid without mounting every loaded item', async () => {
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          Array.from({ length: 100 }, (_, index) => thumbnail(index)),
          { total: 100 }
        )
      )
    })

    expect(await screen.findByRole('heading', { name: 'All Items' })).toBeInTheDocument()
    expect(
      await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    ).toBeInTheDocument()

    await waitFor(() => {
      const mountedTiles = screen.getAllByTestId('thumbnail-tile')
      expect(mountedTiles.length).toBeGreaterThan(0)
      expect(mountedTiles.length).toBeLessThan(100)
    })
  })

  it('sizes virtualized rows from thumbnail width to avoid vertical overlap', async () => {
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          Array.from({ length: 30 }, (_, index) => thumbnail(index)),
          { total: 30 }
        )
      )
    })

    await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })

    await waitFor(() => {
      const row = screen.getAllByTestId('virtual-grid-row')[0]
      expect(Number.parseFloat(row.style.height)).toBeGreaterThan(190)
    })
  })

  it('keeps virtual grid width filled while allowing looser vertical gutters', async () => {
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          Array.from({ length: 30 }, (_, index) => thumbnail(index)),
          { total: 30 }
        )
      )
    })

    await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })

    await waitFor(() => {
      const row = screen.getAllByTestId('virtual-grid-row')[0]
      const spacer = screen.getByTestId('virtual-grid-spacer')
      const rowHeight = Number.parseFloat(row.style.height)
      const spacerHeight = Number.parseFloat(spacer.style.height)
      const columnCount = estimateGridColumnCount(960)
      const tileWidth = estimateGridTileWidth(960, columnCount)
      const tileHeight = estimateGridTileHeight(tileWidth)
      const expectedRows = Math.ceil(30 / columnCount)

      expect(row.style.gridTemplateColumns).toBe(`repeat(${columnCount}, ${tileWidth}px)`)
      expect(rowHeight).toBe(tileHeight)
      expect(spacerHeight).toBe(
        expectedRows * estimateGridRowHeight(tileWidth) - GRID_ROW_GAP + GRID_PADDING * 2
      )
      expect(GRID_ROW_GAP).toBeGreaterThan(GRID_GAP)
    })
  })

  it('shows loading, empty, and no-match states', async () => {
    const thumbnailPage = deferred<ThumbnailPage>()
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(() => thumbnailPage.promise)
    })

    expect(await screen.findAllByLabelText('Loading thumbnails')).toHaveLength(9)
    expect(screen.getByTestId('gallery-loading-grid')).toHaveClass('gap-y-5')
    expect(screen.getAllByTestId('gallery-loading-tile')[0]).toHaveClass('rounded-lg', 'border')

    thumbnailPage.resolve(page([], { total: 0 }))
    expect(await screen.findByText('No images yet')).toBeInTheDocument()

    cleanup()
    const user = userEvent.setup()
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(1, 'visible prompt')], { total: 1 })
      )
    })

    await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.type(screen.getByLabelText('Search captions'), 'missing caption')
    expect(await screen.findByText('No matches')).toBeInTheDocument()
  })

  it('renders filtered matches returned from outside the first thumbnail page', async () => {
    const user = userEvent.setup()
    const firstPageItems = Array.from({ length: 200 }, (_, index) =>
      thumbnail(index, `first ${index}`)
    )
    const laterMatch = thumbnail(200, 'distant-match')
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async (request) => {
        if ((request.offset ?? 0) >= 200) return page([laterMatch], { total: 201, offset: 200 })
        return page(firstPageItems, { total: 201, nextOffset: 200 })
      })
    })

    await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })

    await user.type(screen.getByLabelText('Search captions'), 'distant-match')

    expect(await screen.findByText('distant-match')).toBeInTheDocument()
    await waitFor(() =>
      expect(api.loadThumbnailPage).toHaveBeenCalledWith(
        expect.objectContaining({
          offset: 200
        })
      )
    )
    expect(api.loadThumbnailPage.mock.calls.some(([request]) => request.filters)).toBe(false)
  })

  it('filters category routes from the shared session thumbnail cache', async () => {
    const categories: Category[] = [{ id: 'landscapes', title: 'Landscapes', imageCount: 2 }]
    const api = renderApp('/categories/landscapes', {
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => categories),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(1, 'landscape prompt', { categories })], { total: 1 })
      )
    })

    expect(await screen.findByRole('heading', { name: 'Landscapes' })).toBeInTheDocument()
    await waitFor(() =>
      expect(api.loadThumbnailPage).toHaveBeenCalledWith(
        expect.objectContaining({
          sessionId: activeSession.id,
          limit: expect.any(Number),
          offset: 0
        })
      )
    )
    expect(api.loadThumbnailPage.mock.calls.some(([request]) => request.categoryId)).toBe(false)
  })

  it('keeps hydrated thumbnails visible when switching gallery pages', async () => {
    const user = userEvent.setup()
    const categories: Category[] = [{ id: 'landscapes', title: 'Landscapes', imageCount: 1 }]
    renderApp('/items', {
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => categories),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(1, 'landscape prompt', { categories })], { total: 1 })
      )
    })

    expect(await screen.findByText('landscape prompt')).toBeInTheDocument()

    await user.click(await screen.findByRole('link', { name: /Landscapes/ }))

    expect(await screen.findByRole('heading', { name: 'Landscapes' })).toBeInTheDocument()
    expect(screen.queryAllByLabelText('Loading thumbnails')).toHaveLength(0)
    expect(screen.getByText('landscape prompt')).toBeInTheDocument()
  })

  it('supports selection and Ctrl+A selection for loaded thumbnails', async () => {
    const user = userEvent.setup()
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          Array.from({ length: 6 }, (_, index) => thumbnail(index)),
          { total: 6 }
        )
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    const firstTile = within(grid).getAllByTestId('thumbnail-tile')[0]

    await user.click(firstTile)
    expect(screen.getByText('1 selected')).toBeInTheDocument()

    await user.keyboard('{Control>}a{/Control}')
    expect(screen.getByText('6 selected')).toBeInTheDocument()
  })

  it('clears grid selection when clicking the empty gallery surface', async () => {
    const user = userEvent.setup()
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          Array.from({ length: 6 }, (_, index) => thumbnail(index)),
          { total: 6 }
        )
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getAllByTestId('thumbnail-tile')[0])
    await user.keyboard('{Control>}a{/Control}')
    expect(screen.getByText('6 selected')).toBeInTheDocument()

    await user.click(screen.getByTestId('virtual-grid-spacer'))

    expect(screen.getByText('0 selected')).toBeInTheDocument()
  })

  it('keeps native text shortcuts scoped to the gallery search input', async () => {
    const user = userEvent.setup()
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          Array.from({ length: 6 }, (_, index) => thumbnail(index)),
          { total: 6 }
        )
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getAllByTestId('thumbnail-tile')[0])
    expect(screen.getByText('1 selected')).toBeInTheDocument()

    const searchInput = screen.getByLabelText('Search captions') as HTMLInputElement

    await user.type(searchInput, 'Prompt')
    await user.keyboard('{Control>}a{/Control}')
    await user.keyboard('{Control>}c{/Control}')

    expect(searchInput.selectionStart).toBe(0)
    expect(searchInput.selectionEnd).toBe('Prompt'.length)
    expect(screen.getByText('1 selected')).toBeInTheDocument()
    expect(api.copyFullImage).not.toHaveBeenCalled()
  })

  it('copies the selected grid image with Ctrl+C', async () => {
    const user = userEvent.setup()
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(0, 'first prompt'), thumbnail(1, 'second prompt')], { total: 2 })
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getByRole('gridcell', { name: 'first prompt' }))
    await user.keyboard('{Control>}c{/Control}')

    expect(api.copyFullImage).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-0'
    })
  })

  it('blurs gallery text and clips thumbnail blur from the header privacy toggle', async () => {
    const user = userEvent.setup()
    renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(0, 'first prompt'), thumbnail(1, 'second prompt')], { total: 2 })
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    expect(within(grid).getByText('first prompt')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Hide private gallery details' }))

    expect(screen.queryByText('first prompt')).not.toBeInTheDocument()
    expect(within(grid).getByText('redac tedxxx')).toHaveClass('blur-[3px]')
    expect(grid.querySelector('span.aspect-square')).toHaveClass('overflow-hidden')
    expect(grid.querySelector('img')).toHaveClass('blur-2xl')
  })

  it('blurs category names across gallery surfaces when privacy mode is enabled', async () => {
    setPrivacyMode(true)
    const categories: Category[] = [{ id: 'landscapes', title: 'Landscapes', imageCount: 1 }]
    renderApp('/categories/landscapes', {
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => categories),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(1, 'landscape prompt', { categories })], { total: 1 })
      )
    })

    await screen.findByText('redactedx xxxxxx')
    expect(screen.queryByText('Landscapes')).not.toBeInTheDocument()
    expect(screen.getAllByText('redactedxx').some((node) => node.className.includes('blur'))).toBe(
      true
    )
  })

  it('loads the selected full image through the protocol URL without full-image IPC', async () => {
    const user = userEvent.setup()
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(0, 'first prompt'), thumbnail(1, 'second prompt')], { total: 2 })
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getByRole('gridcell', { name: 'first prompt' }))
    await user.click(screen.getByRole('radio', { name: 'Gallery mode' }))

    await waitFor(() =>
      expect(
        [...document.images].some(
          (image) =>
            image.src.startsWith('naivault-image://full') && image.src.includes('imageId=image-0')
        )
      ).toBe(true)
    )

    expect(api.loadFullImage).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: 'Previous image' })).toBeInTheDocument()
  })

  it('copies the selected gallery image with Ctrl+C', async () => {
    const user = userEvent.setup()
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(0, 'first prompt'), thumbnail(1, 'second prompt')], { total: 2 })
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getByRole('gridcell', { name: 'first prompt' }))
    await user.click(screen.getByRole('radio', { name: 'Gallery mode' }))
    await user.keyboard('{Control>}c{/Control}')

    expect(api.copyFullImage).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-0'
    })
  })

  it('starts neighbor protocol prefetch while the selected image is still decoding', async () => {
    GALLERY_CONFIG.PREFETCH_WINDOW = 1
    try {
      const user = userEvent.setup()
      const selectedDecode = deferred<void>()
      const decodedSources: string[] = []
      const ImageMock = class {
        decoding = 'auto'
        src = ''
        onload: (() => void) | null = null
        onerror: (() => void) | null = null
        decode = vi.fn(async () => {
          decodedSources.push(this.src)
          if (this.src.includes('imageId=image-0')) return selectedDecode.promise
          return undefined
        })
      }
      Object.defineProperty(window, 'Image', {
        configurable: true,
        value: ImageMock
      })
      Object.defineProperty(globalThis, 'Image', {
        configurable: true,
        value: ImageMock
      })

      const api = renderApp('/items', {
        loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
          page(
            [
              thumbnail(0, 'first prompt'),
              thumbnail(1, 'second prompt'),
              thumbnail(2, 'third prompt')
            ],
            { total: 3 }
          )
        )
      })

      const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
      await user.click(within(grid).getByRole('gridcell', { name: 'first prompt' }))
      await user.click(screen.getByRole('radio', { name: 'Gallery mode' }))

      await waitFor(() =>
        expect(decodedSources.some((src) => src.includes('imageId=image-0'))).toBe(true)
      )

      await new Promise((resolve) => setTimeout(resolve, 180))
      expect(decodedSources.some((src) => src.includes('imageId=image-1'))).toBe(true)

      selectedDecode.resolve()
      expect(api.loadFullImage).not.toHaveBeenCalled()
    } finally {
      GALLERY_CONFIG.PREFETCH_WINDOW = 0
    }
  })

  it('deduplicates in-flight full-image loads before caching the result', async () => {
    const cache = new BoundedFullImageSourceCache(5)
    const pending = deferred<{ imageId: string; src: string }>()
    const image = fullImageSource('image-1')
    const loader = vi.fn(() => pending.promise)
    const unusedLoader = vi.fn(async () => image)

    const first = cache.load('image-1', loader)
    const second = cache.load('image-1', loader)

    expect(loader).toHaveBeenCalledTimes(1)
    pending.resolve(image)
    await expect(first).resolves.toBe(image)
    await expect(second).resolves.toBe(image)
    await expect(cache.load('image-1', unusedLoader)).resolves.toBe(image)
    expect(unusedLoader).not.toHaveBeenCalled()
  })

  it('prioritizes selected full-image loads ahead of queued prefetches', async () => {
    const cache = new BoundedFullImageSourceCache(10)
    const activePrefetch = deferred<{ imageId: string; src: string }>()
    const calls: string[] = []
    const activeLoader = vi.fn(() => {
      calls.push('active-prefetch')
      return activePrefetch.promise
    })
    const queuedPrefetchLoader = vi.fn(async () => {
      calls.push('queued-prefetch')
      return fullImageSource('queued-prefetch')
    })
    const selectedLoader = vi.fn(async () => {
      calls.push('selected')
      return fullImageSource('selected')
    })

    void cache.load('active-prefetch', activeLoader, 'prefetch')
    const queuedPrefetch = cache.load('queued-prefetch', queuedPrefetchLoader, 'prefetch')
    const selected = cache.load('selected', selectedLoader, 'primary')

    expect(calls).toEqual(['active-prefetch'])
    activePrefetch.resolve(fullImageSource('active-prefetch'))

    await waitFor(() => expect(calls.length).toBeGreaterThanOrEqual(2))
    expect(calls[1]).toBe('selected')
    await expect(selected).resolves.toMatchObject({ imageId: 'selected' })
    await expect(queuedPrefetch).resolves.toMatchObject({ imageId: 'queued-prefetch' })
    expect(calls).toEqual(['active-prefetch', 'selected', 'queued-prefetch'])
  })

  it('prunes cached full-image sources outside the active gallery window', async () => {
    const cache = new BoundedFullImageSourceCache(10)
    await cache.load('image-0', async () => fullImageSource('image-0'), 'primary')
    await cache.load('image-1', async () => fullImageSource('image-1'), 'prefetch')
    await cache.load('image-2', async () => fullImageSource('image-2'), 'prefetch')

    cache.pruneExcept(new Set(['image-1', 'image-2']))

    const reload = vi.fn(async () => fullImageSource('image-0-reloaded'))
    await expect(cache.load('image-0', reload, 'primary')).resolves.toMatchObject({
      imageId: 'image-0-reloaded'
    })
    expect(reload).toHaveBeenCalledTimes(1)
    await expect(cache.load('image-1', reload, 'primary')).resolves.toMatchObject({
      imageId: 'image-1'
    })
  })

  it('pauses background thumbnail hydration while gallery interaction owns the session', async () => {
    const api = installNaiVaultApi({
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async (request) => {
        if ((request.offset ?? 0) === 0) {
          return page([thumbnail(0), thumbnail(1)], { total: 4, nextOffset: 2 })
        }
        return page([thumbnail(2), thumbnail(3)], { total: 4, offset: 2 })
      })
    })
    const release = pauseGalleryCacheHydration(activeSession.id)

    const hydration = ensureGalleryCache(activeSession.id, { force: true })

    await new Promise((resolve) => setTimeout(resolve, 40))
    expect(api.loadThumbnailPage).not.toHaveBeenCalled()
    expect(getGalleryCacheSnapshot(activeSession.id)).toMatchObject({
      loading: true,
      complete: false
    })

    release()
    await hydration

    expect(api.loadThumbnailPage).toHaveBeenCalledTimes(2)
    expect(getGalleryCacheSnapshot(activeSession.id)).toMatchObject({
      loading: false,
      complete: true
    })
  })

  it('refreshes the active route and ignores a page that started before the refresh', async () => {
    const stalePage = deferred<ThumbnailPage>()
    const api = installNaiVaultApi({
      loadThumbnailPage: vi
        .fn<NaiVaultApi['loadThumbnailPage']>()
        .mockReturnValueOnce(stalePage.promise)
        .mockResolvedValueOnce(page([thumbnail(1)], { total: 1 }))
    })

    const initialHydration = ensureGalleryCache(activeSession.id, {
      force: true,
      request: {
        sessionId: activeSession.id,
        imageIds: ['image-1'],
        limit: 1000,
        includeThumbnailBytes: false
      }
    })
    await waitFor(() => expect(api.loadThumbnailPage).toHaveBeenCalledTimes(1))

    const refresh = refreshGalleryCache(activeSession.id)
    await waitFor(() => expect(api.loadThumbnailPage).toHaveBeenCalledTimes(2))
    stalePage.resolve(page([thumbnail(0)], { total: 1 }))

    await Promise.all([initialHydration, refresh])

    expect(api.loadThumbnailPage.mock.calls[1][0]).toMatchObject({
      imageIds: ['image-1'],
      offset: 0
    })
    expect(getGalleryCacheSnapshot(activeSession.id).items).toEqual([
      expect.objectContaining({ imageId: 'image-1' })
    ])
  })

  it('applies gallery filters, copies full-size image, and clears selection after delete', async () => {
    const user = userEvent.setup()
    const api = renderApp('/items', {
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => [
        { id: 'favorites', title: 'Favorites', imageCount: 1 }
      ]),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page(
          [
            thumbnail(0, 'zebra prompt', {
              createdAt: '2026-05-15T10:00:00.000Z',
              categories: [{ id: 'favorites', title: 'Favorites' }]
            }),
            thumbnail(1, 'alpha prompt', { createdAt: '2026-05-14T10:00:00.000Z' })
          ],
          { total: 2 }
        )
      )
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getAllByTestId('thumbnail-tile')[0])
    await user.click(screen.getByRole('button', { name: 'Gallery actions' }))
    await user.click(await screen.findByText('Copy full-size image'))
    expect(api.copyFullImage).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-0'
    })

    await user.click(screen.getByRole('button', { name: 'Gallery actions' }))
    await user.click(await screen.findByText('Delete'))
    await waitFor(() => expect(screen.getByText('0 selected')).toBeInTheDocument())

    await user.click(screen.getByRole('button', { name: 'Filter images' }))
    await user.click(await screen.findByRole('combobox', { name: 'Sort images' }))
    await user.click(await screen.findByRole('option', { name: 'Caption A-Z' }))
    expect((await screen.findAllByText('Caption A-Z')).length).toBeGreaterThan(0)
    await waitFor(() =>
      expect(api.loadThumbnailPage).toHaveBeenCalledWith(
        expect.objectContaining({
          offset: 0
        })
      )
    )
    expect(api.loadThumbnailPage.mock.calls.some(([request]) => request.filters)).toBe(false)

    await user.click(await screen.findByRole('button', { name: 'Categories' }))
    await user.click(await screen.findByRole('menuitemcheckbox', { name: 'Favorites' }))
    await user.keyboard('{Escape}')
    await user.click(await screen.findByRole('combobox', { name: 'Category mode' }))
    await user.click(await screen.findByRole('option', { name: 'In selected any' }))
    expect((await screen.findAllByText('In selected any')).length).toBeGreaterThan(0)
    expect(screen.getAllByText('Favorites').length).toBeGreaterThan(0)

    await user.click(await screen.findByRole('button', { name: 'Reset' }))
    expect(screen.queryByText('In selected any')).not.toBeInTheDocument()
  })

  it('removes only images that were actually deleted from a partial bulk result', async () => {
    const user = userEvent.setup()
    const api = renderApp('/items', {
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(0), thumbnail(1)], { total: 2 })
      ),
      deleteImage: vi.fn<NaiVaultApi['deleteImage']>(async ({ imageId }) => ({
        deleted: imageId === 'image-0'
      }))
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getAllByTestId('thumbnail-tile')[0])
    await user.keyboard('{Control>}a{/Control}')
    expect(screen.getByText('2 selected')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Gallery actions' }))
    await user.click(await screen.findByText('Delete'))
    await user.click(await screen.findByRole('button', { name: 'Delete' }))

    await waitFor(() => expect(screen.getByText('1 selected')).toBeInTheDocument())
    expect(api.deleteImage).toHaveBeenCalledTimes(2)
    expect(screen.getByText('1 loaded')).toBeInTheDocument()
  })

  it('opens inspector, loads metadata, and shows assignment pending state', async () => {
    const user = userEvent.setup()
    const assign = deferred<{ assigned: true }>()
    const api = renderApp('/items', {
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => [
        { id: 'favorites', title: 'Favorites' }
      ]),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () =>
        page([thumbnail(0, 'soft light', { captions: ['soft light', 'hero'] })], { total: 1 })
      ),
      loadImageMetadata: vi.fn<NaiVaultApi['loadImageMetadata']>(async () => ({
        prompt: 'full prompt',
        negativePrompt: 'bad hands',
        extra: {}
      })),
      assignCategory: vi.fn<NaiVaultApi['assignCategory']>(() => assign.promise)
    })

    const grid = await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    await user.click(within(grid).getByTestId('thumbnail-tile'))
    await user.click(screen.getByRole('button', { name: 'Inspector' }))

    expect(await screen.findByRole('heading', { name: 'Inspector' })).toBeInTheDocument()
    expect(await screen.findByText('full prompt')).toBeInTheDocument()
    expect(screen.getByText('bad hands')).toBeInTheDocument()

    const assignButton = screen.getByRole('button', { name: 'Favorites' })
    await user.click(assignButton)
    expect(api.assignCategory).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-0',
      categoryId: 'favorites'
    })
    await waitFor(() => expect(assignButton).toBeDisabled())
    assign.resolve({ assigned: true })
    await waitFor(() =>
      expect(screen.getByText('All categories are assigned.')).toBeInTheDocument()
    )
  })
})

function page(
  items: Thumbnail[],
  options: { total?: number; offset?: number; nextOffset?: number | null } = {}
): ThumbnailPage {
  return {
    items,
    limit: 50,
    offset: options.offset ?? 0,
    total: options.total ?? items.length,
    nextOffset: options.nextOffset === null ? undefined : options.nextOffset
  }
}

function thumbnail(
  index: number,
  caption = `Prompt ${index}`,
  options: {
    createdAt?: string
    categories?: Category[]
    captions?: [string, string]
  } = {}
): Thumbnail {
  return {
    id: `thumb-${index}`,
    imageId: `image-${index}`,
    mimeType: 'image/png',
    width: 256,
    height: 256,
    thumbnail: new Uint8Array([137, 80, 78, 71]),
    createdAt: options.createdAt ?? new Date(Date.UTC(2026, 4, 15, 10, index)).toISOString(),
    captions: options.captions
      ? [
          {
            id: `caption-${index}-generic`,
            imageId: `image-${index}`,
            type: 'generic',
            text: options.captions[0],
            normalizedText: options.captions[0].toLowerCase()
          },
          {
            id: `caption-${index}-chara`,
            imageId: `image-${index}`,
            type: 'chara',
            text: options.captions[1],
            normalizedText: options.captions[1].toLowerCase()
          }
        ]
      : [
          {
            id: `caption-${index}`,
            imageId: `image-${index}`,
            type: 'generic',
            text: caption,
            normalizedText: caption.toLowerCase()
          }
        ],
    categories: options.categories ?? []
  }
}

function fullImageSource(imageId: string): { imageId: string; src: string } {
  return {
    imageId,
    src: `naivault-image://full?sessionId=${activeSession.id}&imageId=${imageId}`
  }
}
