/* @vitest-environment jsdom */
import '@testing-library/jest-dom/vitest'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from '../../src/renderer/src/App'
import { setPrivacyMode } from '../../src/renderer/src/stores/privacy-mode'
import { clearTagsCache } from '../../src/renderer/src/stores/tags-cache'
import type {
  Caption,
  Category,
  NaiVaultApi,
  TagSummary,
  Thumbnail,
  VaultSession
} from '../../src/shared'

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (error: unknown) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve
    reject = promiseReject
  })
  return { promise, resolve, reject }
}

const activeSession: VaultSession = {
  id: 'session-1',
  vaultPath: '/vaults/main.naivl',
  lockMode: 'open',
  openedAt: '2026-05-15T10:00:00.000Z'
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
    loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () => ({
      items: [thumbnail(0), thumbnail(1)],
      limit: 200,
      offset: 0,
      total: 2
    })),
    loadCaptions: vi.fn<NaiVaultApi['loadCaptions']>(async () => captions()),
    loadTagSummaries: vi.fn<NaiVaultApi['loadTagSummaries']>(async () => tagSummaries()),
    loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => []),
    loadFullImage: vi.fn<NaiVaultApi['loadFullImage']>(async () => ({
      imageId: 'image-1',
      mimeType: 'image/png',
      data: new Uint8Array([137, 80, 78, 71])
    })),
    loadImageMetadata: vi.fn<NaiVaultApi['loadImageMetadata']>(async () => null),
    copyFullImage: vi.fn<NaiVaultApi['copyFullImage']>(async () => ({ copied: true })),
    insertImage: vi.fn<NaiVaultApi['insertImage']>(async () => ({ imageId: 'image-1' })),
    deleteImage: vi.fn<NaiVaultApi['deleteImage']>(async () => ({ deleted: true })),
    addCategory: vi.fn<NaiVaultApi['addCategory']>(async () => ({ categoryId: 'category-new' })),
    deleteCategory: vi.fn<NaiVaultApi['deleteCategory']>(async () => ({ deleted: true })),
    assignCategory: vi.fn<NaiVaultApi['assignCategory']>(async () => ({ assigned: true })),
    selectImportFile: vi.fn<NaiVaultApi['selectImportFile']>(async () => ({ filePath: null })),
    previewImport: vi.fn<NaiVaultApi['previewImport']>(async (request) => ({
      filePath: request.filePath,
      fileName: 'image.png',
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

function renderApp(route: string, overrides: Partial<NaiVaultApi> = {}): NaiVaultApi {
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
  window.HTMLElement.prototype.scrollIntoView = vi.fn()
  window.HTMLElement.prototype.hasPointerCapture = vi.fn(() => false)
  window.HTMLElement.prototype.releasePointerCapture = vi.fn()
  window.localStorage.setItem('naivault.hasSeenWelcome', '1')
})

afterEach(() => {
  cleanup()
  setPrivacyMode(false)
  clearTagsCache()
  vi.restoreAllMocks()
  window.localStorage.clear()
})

describe('tags route', () => {
  it('groups tags, searches case-insensitively, auto-selects, toggles sidebar, and resyncs', async () => {
    const user = userEvent.setup()
    const api = renderApp('/tags')

    expect(await screen.findByText('Generic Tags')).toBeInTheDocument()
    expect(screen.getByText('Character Tags')).toBeInTheDocument()
    expect(screen.getAllByText('landscape').length).toBeGreaterThan(0)
    expect(screen.getAllByText('1').length).toBeGreaterThan(0)
    await waitFor(() =>
      expect(api.loadThumbnailPage).toHaveBeenCalledWith(
        expect.objectContaining({
          imageIds: ['image-0'],
          offset: 0
        })
      )
    )

    await user.type(screen.getByLabelText('Search tags'), 'HERO')
    expect(screen.getAllByText('hero').length).toBeGreaterThan(0)

    await user.click(screen.getByRole('button', { name: 'Hide tag sidebar' }))
    expect(screen.queryByLabelText('Search tags')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Tags' }))
    await user.click(screen.getByRole('button', { name: 'Resync' }))
    await waitFor(() => expect(api.loadTagSummaries).toHaveBeenCalledTimes(2))
  })

  it('keeps the current tag list visible while resyncing tags', async () => {
    const user = userEvent.setup()
    const resync = deferred<TagSummary[]>()
    const loadTagSummaries = vi
      .fn<NaiVaultApi['loadTagSummaries']>()
      .mockResolvedValueOnce(tagSummaries())
      .mockReturnValueOnce(resync.promise)
    renderApp('/tags', { loadTagSummaries })

    expect(await screen.findByText('Generic Tags')).toBeInTheDocument()
    expect(screen.getAllByText('landscape').length).toBeGreaterThan(0)

    await user.click(screen.getByRole('button', { name: 'Resync' }))

    expect(screen.queryByLabelText('Loading tags')).not.toBeInTheDocument()
    expect(screen.getByText('Generic Tags')).toBeInTheDocument()
    expect(screen.getAllByText('landscape').length).toBeGreaterThan(0)

    resync.resolve(tagSummaries())
    await waitFor(() => expect(loadTagSummaries).toHaveBeenCalledTimes(2))
  })

  it('counts and opens tag matches that are absent from the first thumbnail page', async () => {
    const lateTagThumbnail = thumbnail(200, {
      generic: 'distant landscape',
      character: 'late hero'
    })
    const api = renderApp('/tags', {
      loadTagSummaries: vi.fn<NaiVaultApi['loadTagSummaries']>(async () => [
        {
          type: 'generic',
          text: 'distant landscape',
          normalizedText: 'distant landscape',
          imageCount: 1,
          imageIds: ['image-200']
        }
      ]),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async (request) => {
        if (request.offset === 200) {
          return {
            items: [lateTagThumbnail],
            limit: 200,
            offset: 200,
            total: 201
          }
        }
        return {
          items: [thumbnail(0, { generic: 'first page', character: 'front hero' })],
          limit: 200,
          offset: 0,
          total: 201,
          nextOffset: 200
        }
      })
    })

    expect((await screen.findAllByText('distant landscape')).length).toBeGreaterThan(0)
    expect((await screen.findAllByText('1')).length).toBeGreaterThan(0)
    await waitFor(() =>
      expect(api.loadThumbnailPage).toHaveBeenCalledWith(
        expect.objectContaining({
          imageIds: ['image-200'],
          offset: 0
        })
      )
    )
    expect(
      await screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
    ).toBeInTheDocument()
  })

  it('blurs tag names when privacy mode is enabled', async () => {
    setPrivacyMode(true)
    renderApp('/tags')

    expect(await screen.findByText('Generic Tags')).toBeInTheDocument()
    expect(screen.queryByText('landscape')).not.toBeInTheDocument()
    expect(screen.queryByText('hero')).not.toBeInTheDocument()
    expect(screen.getAllByText('redactedx').some((node) => node.className.includes('blur'))).toBe(
      true
    )
    expect(screen.getAllByText('reda').some((node) => node.className.includes('blur'))).toBe(true)
  })
})

describe('manage categories route', () => {
  it('adds trimmed categories, confirms delete, and reloads category state', async () => {
    const user = userEvent.setup()
    const categories: Category[] = [{ id: 'favorites', title: 'Favorites', imageCount: 3 }]
    const api = renderApp('/categories', {
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => categories)
    })

    expect(await screen.findByRole('heading', { name: 'Manage Categories' })).toBeInTheDocument()
    await user.type(screen.getByLabelText('Category title'), '  New Category  ')
    await user.click(screen.getByRole('button', { name: 'Add' }))
    await waitFor(() =>
      expect(api.addCategory).toHaveBeenCalledWith({
        sessionId: activeSession.id,
        title: 'New Category'
      })
    )
    expect(api.loadCategories).toHaveBeenCalledTimes(2)

    const favoritesRow = screen.getByTestId('category-row-favorites')
    await user.click(within(favoritesRow).getByRole('button', { name: 'Delete' }))
    expect(await screen.findByRole('heading', { name: /^Delete/ })).toBeInTheDocument()
    expect(screen.getAllByText(/Favorites/).length).toBeGreaterThan(0)
    const deleteButtons = screen.getAllByRole('button', { name: 'Delete' })
    await user.click(deleteButtons.at(-1)!)
    await waitFor(() =>
      expect(api.deleteCategory).toHaveBeenCalledWith({
        sessionId: activeSession.id,
        categoryId: 'favorites'
      })
    )
    expect(api.loadCategories).toHaveBeenCalledTimes(3)
  })
})

function captions(): Caption[] {
  return [
    {
      id: 'caption-landscape',
      imageId: 'image-0',
      type: 'generic',
      text: 'landscape',
      normalizedText: 'landscape'
    },
    {
      id: 'caption-hero',
      imageId: 'image-0',
      type: 'chara',
      text: 'hero',
      normalizedText: 'hero'
    }
  ]
}

function tagSummaries(): TagSummary[] {
  return [
    {
      type: 'generic',
      text: 'landscape',
      normalizedText: 'landscape',
      imageCount: 1,
      imageIds: ['image-0']
    },
    {
      type: 'chara',
      text: 'hero',
      normalizedText: 'hero',
      imageCount: 1,
      imageIds: ['image-0']
    }
  ]
}

function thumbnail(
  index: number,
  labels: { generic: string; character: string } = {
    generic: 'landscape',
    character: index === 0 ? 'hero' : 'villain'
  }
): Thumbnail {
  return {
    id: `thumb-${index}`,
    imageId: `image-${index}`,
    mimeType: 'image/png',
    width: 256,
    height: 256,
    thumbnail: new Uint8Array([137, 80, 78, 71]),
    createdAt: new Date(Date.UTC(2026, 4, 15, 10, index)).toISOString(),
    captions: [
      {
        id: `caption-${index}-generic`,
        imageId: `image-${index}`,
        type: 'generic',
        text: labels.generic,
        normalizedText: labels.generic.toLowerCase()
      },
      {
        id: `caption-${index}-chara`,
        imageId: `image-${index}`,
        type: 'chara',
        text: labels.character,
        normalizedText: labels.character.toLowerCase()
      }
    ],
    categories: []
  }
}
