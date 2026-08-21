/* @vitest-environment jsdom */
import '@testing-library/jest-dom/vitest'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from '../../src/renderer/src/App'
import type {
  BulkIngestScanRow,
  Category,
  ImportPreview,
  NaiVaultApi,
  VaultSession
} from '../../src/shared'

const activeSession: VaultSession = {
  id: 'session-1',
  vaultPath: '/vaults/main.naivl',
  lockMode: 'password',
  openedAt: '2026-05-15T10:00:00.000Z'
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
      items: [],
      limit: 50,
      offset: 0
    })),
    loadCaptions: vi.fn<NaiVaultApi['loadCaptions']>(async () => []),
    loadTagSummaries: vi.fn<NaiVaultApi['loadTagSummaries']>(async () => []),
    loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => categories),
    loadFullImage: vi.fn<NaiVaultApi['loadFullImage']>(async () => ({
      imageId: 'image-1',
      mimeType: 'image/png',
      data: new Uint8Array()
    })),
    loadImageMetadata: vi.fn<NaiVaultApi['loadImageMetadata']>(async () => null),
    copyFullImage: vi.fn<NaiVaultApi['copyFullImage']>(async () => ({ copied: true })),
    insertImage: vi.fn<NaiVaultApi['insertImage']>(async () => ({ imageId: 'image-1' })),
    deleteImage: vi.fn<NaiVaultApi['deleteImage']>(async () => ({ deleted: true })),
    addCategory: vi.fn<NaiVaultApi['addCategory']>(async () => ({ categoryId: 'category-1' })),
    deleteCategory: vi.fn<NaiVaultApi['deleteCategory']>(async () => ({ deleted: true })),
    assignCategory: vi.fn<NaiVaultApi['assignCategory']>(async () => ({ assigned: true })),
    selectImportFile: vi.fn<NaiVaultApi['selectImportFile']>(async () => ({
      filePath: '/tmp/single.png'
    })),
    previewImport: vi.fn<NaiVaultApi['previewImport']>(async () => validPreview('/tmp/single.png')),
    importImageFile: vi.fn<NaiVaultApi['importImageFile']>(async (request) => ({
      imageId: request.filePath.includes('second') ? 'image-2' : 'image-1',
      preview: validPreview(request.filePath)
    })),
    createBulkIngestFolder: vi.fn<NaiVaultApi['createBulkIngestFolder']>(async () => ({
      folderPath: '/tmp/naivault-bulk-test',
      uploadPath: '/tmp/naivault-bulk-test/UPLOAD IMAGES HERE'
    })),
    openBulkIngestFolder: vi.fn<NaiVaultApi['openBulkIngestFolder']>(async () => undefined),
    scanBulkIngestFolder: vi.fn<NaiVaultApi['scanBulkIngestFolder']>(async (request) => ({
      folderPath: request.folderPath,
      rows: bulkRows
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

function renderBulk(overrides: Partial<NaiVaultApi> = {}): NaiVaultApi {
  window.location.hash = '/bulk-ingest'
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
  window.HTMLElement.prototype.scrollIntoView = vi.fn()
  window.localStorage.setItem('naivault.hasSeenWelcome', '1')
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  window.localStorage.clear()
})

describe('renderer import and bulk ingest', () => {
  it('previews and imports a selected PNG through the main import API', async () => {
    const user = userEvent.setup()
    const api = renderBulk()

    expect(await screen.findByRole('heading', { name: 'Bulk Ingest' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: /Import Single PNG/ }))

    expect(await screen.findByRole('heading', { name: 'Import Preview' })).toBeInTheDocument()
    expect(screen.getByText('Metadata ready')).toBeInTheDocument()
    expect(screen.getByText('forest, river')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Save to vault' }))
    await waitFor(() =>
      expect(api.importImageFile).toHaveBeenCalledWith({
        sessionId: activeSession.id,
        filePath: '/tmp/single.png'
      })
    )
    expect(await screen.findByText('Imported image and refreshed vault data.')).toBeInTheDocument()
  })

  it('scans bulk rows, selects categories, imports only valid metadata rows, and cleans up', async () => {
    const user = userEvent.setup()
    const api = renderBulk()

    // Start gating intro screen
    await user.click(await screen.findByRole('button', { name: /Start Bulk Ingest/ }))
    await screen.findByText('/tmp/naivault-bulk-test/UPLOAD IMAGES HERE')
    await user.click(screen.getAllByRole('button', { name: 'Scan folder' })[0])

    expect(await screen.findByText('first.png')).toBeInTheDocument()
    expect(screen.getByText('missing.png')).toBeInTheDocument()
    expect(screen.getAllByText('Metadata ready')).toHaveLength(1)
    expect(screen.getByText('Missing metadata')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Portraits' }))
    await user.click(screen.getByRole('button', { name: 'Ingest valid' }))
    // Confirmation AlertDialog
    const confirmButtons = await screen.findAllByRole('button', { name: 'Ingest valid' })
    await user.click(confirmButtons.at(-1)!)

    await waitFor(() =>
      expect(api.importImageFile).toHaveBeenCalledWith({
        sessionId: activeSession.id,
        filePath: '/tmp/naivault-bulk-test/UPLOAD IMAGES HERE/first.png'
      })
    )
    expect(api.importImageFile).not.toHaveBeenCalledWith(
      expect.objectContaining({
        filePath: '/tmp/naivault-bulk-test/UPLOAD IMAGES HERE/missing.png'
      })
    )
    expect(api.assignCategory).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      imageId: 'image-1',
      categoryId: 'portraits'
    })
    expect(api.cleanupBulkIngestFolder).toHaveBeenCalledWith({
      folderPath: '/tmp/naivault-bulk-test'
    })
  })

  it('shows missing metadata in the single-image preview dialog', async () => {
    const user = userEvent.setup()
    renderBulk({
      previewImport: vi.fn<NaiVaultApi['previewImport']>(async () => ({
        filePath: '/tmp/missing.png',
        fileName: 'missing.png',
        mimeType: 'image/png',
        metadata: null,
        captions: [],
        canImport: false,
        error: 'PNG does not contain a NovelAI Comment or description JSON field.'
      }))
    })

    await user.click(await screen.findByRole('button', { name: /Import Single PNG/ }))
    const dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByText('Missing metadata')).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Save to vault' })).toBeDisabled()
  })
})

const categories: Category[] = [
  { id: 'portraits', title: 'Portraits' },
  { id: 'landscapes', title: 'Landscapes' }
]

const bulkRows: BulkIngestScanRow[] = [
  {
    ...validPreview('/tmp/naivault-bulk-test/UPLOAD IMAGES HERE/first.png'),
    relativePath: 'first.png',
    supported: true
  },
  {
    filePath: '/tmp/naivault-bulk-test/UPLOAD IMAGES HERE/missing.png',
    fileName: 'missing.png',
    relativePath: 'missing.png',
    mimeType: 'image/png',
    metadata: null,
    captions: [],
    canImport: false,
    supported: true,
    error: 'PNG does not contain a NovelAI Comment or description JSON field.'
  }
]

function validPreview(filePath: string): ImportPreview {
  return {
    filePath,
    fileName: filePath.split('/').at(-1) ?? filePath,
    mimeType: 'image/png',
    width: 64,
    height: 64,
    metadataCommentJson: '{"prompt":"forest, river"}',
    metadata: {
      prompt: 'forest, river',
      negativePrompt: 'low quality',
      seed: 123,
      steps: 28,
      width: 64,
      height: 64,
      sampler: 'k_euler',
      cfgScale: 6.5,
      extra: {}
    },
    captions: [
      {
        id: 'caption-1',
        imageId: '',
        type: 'generic',
        text: 'forest, river',
        normalizedText: 'forest, river'
      }
    ],
    thumbnail: new Uint8Array([137, 80, 78, 71]),
    canImport: true
  }
}
