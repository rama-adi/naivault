/* @vitest-environment jsdom */
import '@testing-library/jest-dom/vitest'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import App from '../../src/renderer/src/App'
import { defaultVaultPath } from '../../src/renderer/src/lib/session-utils'
import {
  NaiVaultApiError,
  type Category,
  type NaiVaultApi,
  type VaultSession
} from '../../src/shared'

const activeSession: VaultSession = {
  id: 'session-1',
  vaultPath: '/vaults/main.naivl',
  lockMode: 'password',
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

function installNaiVaultApi(overrides: Partial<NaiVaultApi> = {}): NaiVaultApi {
  const api = {
    createVault: vi.fn<NaiVaultApi['createVault']>(async () => activeSession),
    openVault: vi.fn<NaiVaultApi['openVault']>(async () => activeSession),
    closeVault: vi.fn<NaiVaultApi['closeVault']>(async () => ({ closed: true })),
    getSession: vi.fn<NaiVaultApi['getSession']>(async () => null),
    getVaultCompression: vi.fn<NaiVaultApi['getVaultCompression']>(async () => ({
      algorithm: 'none',
      originalVaultSize: 10 * 1024 * 1024,
      currentVaultSize: 10 * 1024 * 1024,
      originalPayloadBytes: 8 * 1024 * 1024,
      storedPayloadBytes: 8 * 1024 * 1024
    })),
    compressVault: vi.fn<NaiVaultApi['compressVault']>(async (request) => ({
      algorithm: request.algorithm,
      originalVaultSize: 10 * 1024 * 1024,
      currentVaultSize: 6 * 1024 * 1024,
      originalPayloadBytes: 8 * 1024 * 1024,
      storedPayloadBytes: 4 * 1024 * 1024,
      processed: 10,
      remaining: 0,
      total: 10,
      finalized: true
    })),
    onCompressionProgress: vi.fn<NaiVaultApi['onCompressionProgress']>(() => () => undefined),
    migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(async () => ({
      schemaVersion: 2,
      backcompatTarget: null,
      migrated: true
    })),
    onMigrationProgress: vi.fn<NaiVaultApi['onMigrationProgress']>(() => () => undefined),
    rebuildTags: vi.fn<NaiVaultApi['rebuildTags']>(async () => ({ rebuiltCount: 0 })),
    onTagRebuildProgress: vi.fn<NaiVaultApi['onTagRebuildProgress']>(() => () => undefined),
    loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () => ({
      items: [],
      limit: 50,
      offset: 0
    })),
    loadCaptions: vi.fn<NaiVaultApi['loadCaptions']>(async () => []),
    loadTagSummaries: vi.fn<NaiVaultApi['loadTagSummaries']>(async () => []),
    loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => []),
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
    selectCreateVaultPath: vi.fn<NaiVaultApi['selectCreateVaultPath']>(async () => ({
      vaultPath: null
    })),
    selectOpenVaultPath: vi.fn<NaiVaultApi['selectOpenVaultPath']>(async () => ({
      vaultPath: null
    })),
    checkVaultPathsExist: vi.fn<NaiVaultApi['checkVaultPathsExist']>(async () => ({
      existing: []
    })),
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

function renderApp(route: string, overrides: Partial<NaiVaultApi> = {}): NaiVaultApi {
  window.location.hash = route
  const api = installNaiVaultApi(overrides)
  render(React.createElement(App))
  return api
}

beforeEach(() => {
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
  window.HTMLElement.prototype.hasPointerCapture = vi.fn(() => false)
  window.localStorage.setItem('naivault.hasSeenWelcome', '1')
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  window.localStorage.clear()
})

describe('renderer shell route guards', () => {
  it('redirects locked users away from unlocked routes', async () => {
    renderApp('/items')

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: 'All Items' })).not.toBeInTheDocument()
    await waitFor(() => expect(window.location.hash).toBe('#/'))
  })

  it('redirects unlocked users away from locked routes', async () => {
    renderApp('/items', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession)
    })

    expect((await screen.findAllByText('All Items')).length).toBeGreaterThan(0)
    expect(screen.queryByRole('button', { name: 'Unlock Vault' })).not.toBeInTheDocument()
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
  })
})

describe('renderer shell create and open dialogs', () => {
  it('validates password create requests and sends the expected payload', async () => {
    const user = userEvent.setup()
    const api = renderApp('/')

    await user.click(await screen.findByRole('button', { name: /Create New Vault/i }))

    const submitButton = await screen.findByRole('button', { name: 'Create and Unlock' })
    await user.click(screen.getByRole('radio', { name: 'Password' }))
    expect(submitButton).toBeDisabled()

    await user.clear(screen.getByLabelText('Vault file path'))
    expect(submitButton).toBeDisabled()

    await user.type(screen.getByLabelText('Vault file path'), '/vaults/new.naivl')
    await user.type(screen.getByLabelText('Password'), 'hunter2')
    await user.click(submitButton)

    await waitFor(() =>
      expect(api.createVault).toHaveBeenCalledWith({
        vaultPath: '/vaults/new.naivl',
        lockMode: 'password',
        password: 'hunter2'
      })
    )
    expect(await screen.findByRole('heading', { name: 'All Items' })).toBeInTheDocument()
  })

  it('sends open create requests without a password', async () => {
    const user = userEvent.setup()
    const api = renderApp('/')

    await user.click(await screen.findByRole('button', { name: /Create New Vault/i }))

    await screen.findByText('Create an open or password-protected `.naivl` vault.')
    // Default lockMode is 'open', so the password field should already be hidden.
    expect(screen.queryByLabelText('Password')).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Create and Unlock' }))

    await waitFor(() =>
      expect(api.createVault).toHaveBeenCalledWith({
        vaultPath: defaultVaultPath,
        lockMode: 'open',
        password: undefined
      })
    )
  })

  it('fills the create path from the native save dialog API', async () => {
    const user = userEvent.setup()
    const api = renderApp('/', {
      selectCreateVaultPath: vi.fn<NaiVaultApi['selectCreateVaultPath']>(async () => ({
        vaultPath: '/vaults/dialog-created.naivl'
      }))
    })

    await user.click(await screen.findByRole('button', { name: /Create New Vault/i }))
    await screen.findByText('Create an open or password-protected `.naivl` vault.')
    await user.click(screen.getByRole('button', { name: 'Save As' }))

    expect(await screen.findByDisplayValue('/vaults/dialog-created.naivl')).toBeInTheDocument()
    expect(api.selectCreateVaultPath).toHaveBeenCalledOnce()
  })

  it('opens passwordless vaults directly without asking for credentials', async () => {
    const user = userEvent.setup()
    const api = renderApp('/')

    await user.click(await screen.findByRole('button', { name: /Open Existing Vault/i }))

    const submitButton = await screen.findByRole('button', { name: 'Unlock Vault' })
    // No password field is shown until the backend reports one is required.
    expect(screen.queryByLabelText('Password')).not.toBeInTheDocument()
    await user.click(submitButton)

    await waitFor(() =>
      expect(api.openVault).toHaveBeenCalledWith({
        vaultPath: defaultVaultPath,
        password: undefined
      })
    )
  })

  it('opens a dedicated migration page and confirms before migrating', async () => {
    const user = userEvent.setup()
    const migration = deferred<{
      schemaVersion: number
      backcompatTarget: number | null
      migrated: true
    }>()
    let progressListener: Parameters<NaiVaultApi['onMigrationProgress']>[0] | null = null
    const api = renderApp('/', {
      openVault: vi.fn<NaiVaultApi['openVault']>(async () => ({
        ...activeSession,
        schemaVersion: 1,
        needsMigration: true
      })),
      migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(() => migration.promise),
      loadThumbnailPage: vi.fn<NaiVaultApi['loadThumbnailPage']>(async () => ({
        items: [],
        limit: 128,
        offset: 0,
        total: 0
      })),
      onMigrationProgress: vi.fn<NaiVaultApi['onMigrationProgress']>((listener) => {
        progressListener = listener
        return () => undefined
      })
    })

    await user.click(await screen.findByRole('button', { name: /Open Existing Vault/i }))
    await user.click(await screen.findByRole('button', { name: 'Unlock Vault' }))

    await user.click(await screen.findByRole('link', { name: 'Upgrade metadata' }))

    expect(
      await screen.findByRole('heading', { name: 'Upgrade Metadata Storage' })
    ).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Migrate to v2' }))
    expect(
      await screen.findByRole('alertdialog', { name: 'Start vault migration?' })
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Start migration' }))

    expect(await screen.findByText('Do not close NaiVault')).toBeInTheDocument()
    await waitFor(() =>
      expect(api.migrateVaultSchema).toHaveBeenCalledWith({
        sessionId: 'session-1',
        backcompatTarget: null
      })
    )
    progressListener?.({
      sessionId: 'session-1',
      state: 'running',
      workId: 'backfill_metadata',
      label: 'Migrating image metadata',
      detail: '128 of 256 images migrated',
      progress: 50,
      completedWorkIds: ['prepare', 'open_worker']
    })
    expect(await screen.findByText('128 of 256 images migrated')).toBeInTheDocument()
    migration.resolve({ schemaVersion: 2, backcompatTarget: null, migrated: true })
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Migration complete' })).toBeDisabled()
    )
  })

  it('asks for a password only when the first attempt reports missing_password', async () => {
    const user = userEvent.setup()
    const openVault = vi.fn<NaiVaultApi['openVault']>(async (request) => {
      if (!request.password) {
        throw new NaiVaultApiError({
          code: 'missing_password',
          message: 'A password is required for this vault.'
        })
      }
      return activeSession
    })
    const api = renderApp('/', { openVault })

    await user.click(await screen.findByRole('button', { name: /Open Existing Vault/i }))
    await user.click(await screen.findByRole('button', { name: 'Unlock Vault' }))

    // First attempt happens with no password.
    await waitFor(() =>
      expect(api.openVault).toHaveBeenNthCalledWith(1, {
        vaultPath: defaultVaultPath,
        password: undefined
      })
    )

    const passwordInput = await screen.findByLabelText('Password')
    await user.type(passwordInput, 'hunter2')
    await user.click(screen.getByRole('button', { name: 'Unlock Vault' }))

    await waitFor(() =>
      expect(api.openVault).toHaveBeenLastCalledWith({
        vaultPath: defaultVaultPath,
        password: 'hunter2'
      })
    )
    expect(await screen.findByRole('heading', { name: 'All Items' })).toBeInTheDocument()
  })

  it('fills the open path from the native open dialog API', async () => {
    const user = userEvent.setup()
    const api = renderApp('/', {
      selectOpenVaultPath: vi.fn<NaiVaultApi['selectOpenVaultPath']>(async () => ({
        vaultPath: '/vaults/dialog-opened.naivl'
      }))
    })

    await user.click(await screen.findByRole('button', { name: /Open Existing Vault/i }))
    await screen.findByText(
      'Open an explicit `.naivl` file or use the default Documents vault path.'
    )
    await user.click(screen.getByRole('button', { name: 'Browse' }))

    expect(await screen.findByDisplayValue('/vaults/dialog-opened.naivl')).toBeInTheDocument()
    expect(api.selectOpenVaultPath).toHaveBeenCalledOnce()
  })
})

describe('renderer shell category sidebar', () => {
  it('shows category loading and empty states', async () => {
    const categories = deferred<Category[]>()
    renderApp('/items', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
      migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(async () => ({
        schemaVersion: 2,
        backcompatTarget: null,
        migrated: true
      })),
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(() => categories.promise)
    })

    expect(await screen.findByRole('heading', { name: 'All Items' })).toBeInTheDocument()
    await waitFor(() => expect(screen.getByLabelText('Loading categories')).toBeInTheDocument())

    categories.resolve([])
    expect(await screen.findByText('No Categories')).toBeInTheDocument()
  })

  it('shows category errors', async () => {
    renderApp('/items', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
      migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(async () => ({
        schemaVersion: 2,
        backcompatTarget: null,
        migrated: true
      })),
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => {
        throw new Error('category load failed')
      })
    })

    expect(await screen.findByText('Unavailable')).toBeInTheDocument()
  })

  it('renders dynamic category links and counts', async () => {
    renderApp('/items', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
      migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(async () => ({
        schemaVersion: 2,
        backcompatTarget: null,
        migrated: true
      })),
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => [
        { id: 'landscapes', title: 'Landscapes', imageCount: 12 },
        { id: 'portraits', title: 'Portraits', imageCount: 3 }
      ])
    })

    const landscapes = await screen.findByRole('link', { name: 'Landscapes' })
    expect(landscapes).toHaveAttribute('href', '#/categories/landscapes')
    expect(screen.getByText('12')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Portraits' })).toHaveAttribute(
      'href',
      '#/categories/portraits'
    )
  })
})

describe('renderer shell lock flow', () => {
  it('clears renderer session and category state before returning to the locked splash', async () => {
    const user = userEvent.setup()
    const api = renderApp('/settings', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
      migrateVaultSchema: vi.fn<NaiVaultApi['migrateVaultSchema']>(async () => ({
        schemaVersion: 2,
        backcompatTarget: null,
        migrated: true
      })),
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => [
        { id: 'landscapes', title: 'Landscapes', imageCount: 12 }
      ])
    })

    expect(await screen.findByRole('link', { name: 'Landscapes' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Lock Vault' }))
    expect(await screen.findByRole('heading', { name: 'Lock this vault?' })).toBeInTheDocument()

    const lockButtons = screen.getAllByRole('button', { name: 'Lock Vault' })
    await user.click(lockButtons.at(-1)!)

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(api.closeVault).toHaveBeenCalledWith({ sessionId: activeSession.id })
    expect(screen.queryByRole('link', { name: 'Landscapes' })).not.toBeInTheDocument()
    await waitFor(() => expect(window.location.hash).toBe('#/'))
  })
})

describe('renderer settings tag rebuild', () => {
  it('confirms, reports progress, and refreshes tag and category views after rebuilding', async () => {
    const user = userEvent.setup()
    const rebuild = deferred<{ rebuiltCount: number }>()
    let progressListener: Parameters<NaiVaultApi['onTagRebuildProgress']>[0] | null = null
    const api = renderApp('/settings', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
      rebuildTags: vi.fn<NaiVaultApi['rebuildTags']>(() => rebuild.promise),
      onTagRebuildProgress: vi.fn<NaiVaultApi['onTagRebuildProgress']>((listener) => {
        progressListener = listener
        return () => undefined
      }),
      loadTagSummaries: vi.fn<NaiVaultApi['loadTagSummaries']>(async () => []),
      loadCategories: vi.fn<NaiVaultApi['loadCategories']>(async () => [])
    })

    await screen.findByRole('heading', { name: 'Vault Settings' })
    await user.click(screen.getByRole('button', { name: 'Rebuild tags from scratch' }))
    expect(
      await screen.findByRole('alertdialog', { name: 'Rebuild the tag index from scratch?' })
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Rebuild tags' }))

    await waitFor(() =>
      expect(api.rebuildTags).toHaveBeenCalledWith({ sessionId: activeSession.id })
    )
    expect(screen.getByRole('button', { name: 'Lock Vault' })).toBeDisabled()

    progressListener?.({
      sessionId: activeSession.id,
      phase: 'rebuilding',
      current: 4,
      total: 10,
      message: 'Reading image metadata'
    })
    expect(await screen.findByText('Reading image metadata')).toBeInTheDocument()
    expect(screen.getByRole('status')).toHaveTextContent('4 of 10')

    rebuild.resolve({ rebuiltCount: 12 })
    expect(await screen.findByText('Tag rebuild complete')).toBeInTheDocument()
    expect(screen.getByText('12 tags rebuilt and all views are refreshed.')).toBeInTheDocument()
    expect(api.loadTagSummaries).toHaveBeenCalledWith(activeSession.id)
    expect(api.loadCategories).toHaveBeenCalledWith(activeSession.id)
  })
})

describe('renderer settings vault compression', () => {
  it('loads vault sizes, confirms an algorithm change, and reports asynchronous progress', async () => {
    const user = userEvent.setup()
    const rewrite = deferred<Awaited<ReturnType<NaiVaultApi['compressVault']>>>()
    let progressListener: Parameters<NaiVaultApi['onCompressionProgress']>[0] | null = null
    const api = renderApp('/settings', {
      getSession: vi.fn<NaiVaultApi['getSession']>(async () => activeSession),
      getVaultCompression: vi.fn<NaiVaultApi['getVaultCompression']>(async () => ({
        algorithm: 'none',
        originalVaultSize: 10 * 1024 * 1024,
        currentVaultSize: 10 * 1024 * 1024,
        originalPayloadBytes: 8 * 1024 * 1024,
        storedPayloadBytes: 8 * 1024 * 1024
      })),
      compressVault: vi.fn<NaiVaultApi['compressVault']>(() => rewrite.promise),
      onCompressionProgress: vi.fn<NaiVaultApi['onCompressionProgress']>((listener) => {
        progressListener = listener
        return () => undefined
      })
    })

    expect(await screen.findAllByText('10 MB → 10 MB')).toHaveLength(1)
    expect(screen.getByText('8.0 MB → 8.0 MB')).toBeInTheDocument()
    expect(api.getVaultCompression).toHaveBeenCalledWith({ sessionId: activeSession.id })

    await user.click(screen.getByRole('combobox', { name: 'Compression algorithm' }))
    expect(
      await screen.findByRole('option', { name: 'Zstandard Maximum (byte-exact)' })
    ).toBeInTheDocument()
    await user.click(await screen.findByRole('option', { name: 'Zstandard (byte-exact)' }))
    await user.click(screen.getByRole('button', { name: 'Apply compression' }))
    expect(
      await screen.findByRole('alertdialog', { name: 'Rewrite this vault with compression?' })
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Rewrite vault' }))

    await waitFor(() =>
      expect(api.compressVault).toHaveBeenCalledWith({
        sessionId: activeSession.id,
        algorithm: 'zstd'
      })
    )

    progressListener?.({
      sessionId: activeSession.id,
      algorithm: 'zstd',
      originalVaultSize: 10 * 1024 * 1024,
      currentVaultSize: 8 * 1024 * 1024,
      originalPayloadBytes: 8 * 1024 * 1024,
      storedPayloadBytes: 6 * 1024 * 1024,
      processed: 4,
      remaining: 6,
      total: 10,
      finalized: false,
      queuedItems: 4,
      queuedBytes: 2 * 1024 * 1024,
      queueByteBudget: 128 * 1024 * 1024,
      availableMemoryBytes: 4 * 1024 * 1024 * 1024,
      state: 'running',
      progress: 40,
      detail: 'Rewriting payloads'
    })
    expect(await screen.findByRole('status')).toHaveTextContent('4 of 10')
    expect(screen.getByRole('progressbar', { name: 'Vault compression progress' })).toHaveAttribute(
      'aria-valuenow',
      '40'
    )
    expect(screen.getByText('Dynamic compression queue')).toBeInTheDocument()
    expect(
      screen.getByText('4 images · 2.0 MB queued / 128 MB budget · 4.0 GB free')
    ).toBeInTheDocument()

    rewrite.resolve({
      algorithm: 'zstd',
      originalVaultSize: 10 * 1024 * 1024,
      currentVaultSize: 6 * 1024 * 1024,
      originalPayloadBytes: 8 * 1024 * 1024,
      storedPayloadBytes: 4 * 1024 * 1024,
      processed: 10,
      remaining: 0,
      total: 10,
      finalized: true
    })

    expect(await screen.findByText('Vault rewrite complete')).toBeInTheDocument()
    expect(
      screen.getByRole('progressbar', { name: 'Vault file size' }).parentElement
    ).toHaveTextContent('10 MB → 6.0 MB')
    expect(screen.getByText('4.0 MB saved after SQLite compaction (40.0%)')).toBeInTheDocument()
    expect(
      screen.getByRole('progressbar', { name: 'Stored image payload size' }).parentElement
    ).toHaveTextContent('8.0 MB → 4.0 MB')
    expect(screen.getByText('4.0 MB payload bytes saved (50.0%)')).toBeInTheDocument()
  })
})
