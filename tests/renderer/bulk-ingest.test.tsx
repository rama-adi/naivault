/* @vitest-environment jsdom */
import {
  activeSession,
  createFakeVault,
  dummyFile,
  renderApp,
  type FakeVault,
  type RenderedApp
} from './harness'
import { fireEvent, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { naivaultErrorMessages, type ImportImageFileRequest } from '../../src/shared'

const categories = [
  { id: 'favorites', title: 'Favorites' },
  { id: 'landscapes', title: 'Landscapes' }
]

const TEMP_FOLDER = '/tmp/naivault-bulk-1'
const TEMP_UPLOAD = `${TEMP_FOLDER}/UPLOAD IMAGES HERE`
const PHOTOS = { folderPath: '/photos', uploadPath: '/photos', external: true }

function bulkVault(files: string[], options: { withoutMetadata?: string[] } = {}): FakeVault {
  return createFakeVault({
    categories,
    files: files.map((path) =>
      options.withoutMetadata?.includes(path) ? dummyFile(path, null) : dummyFile(path)
    )
  })
}

function importGrid(): HTMLElement | null {
  return screen.queryByRole('grid', { name: 'Images to import' })
}

/** Relative paths of the rows waiting in the import list, in display order. */
function rowPaths(): string[] {
  const grid = importGrid()
  if (!grid) return []
  return within(grid)
    .getAllByRole('row')
    .map((row) => {
      const label = within(row).getByRole('checkbox').getAttribute('aria-label') ?? ''
      return label.replace(/^Import /, '').replace(/ has invalid metadata$/, '')
    })
}

function failedRows(): string[] {
  const grid = importGrid()
  if (!grid) return []
  return within(grid)
    .getAllByRole('row')
    .filter((row) => within(row).queryByText('Import failed'))
    .map((row) => (within(row).getByRole('checkbox').getAttribute('aria-label') ?? '').slice(7))
}

function importedFiles(vault: FakeVault): string[] {
  return vault.api.importImageFile.mock.calls.map(([request]) => request.filePath)
}

function options(): HTMLElement {
  return screen.getByRole('complementary', { name: 'Import options' })
}

async function pickCategory(user: RenderedApp['user'], title: string): Promise<void> {
  const group = within(options()).getByRole('group', {
    name: 'Assign categories to imported images'
  })
  await user.click(within(group).getByRole('button', { name: title }))
}

async function ingestAll(user: RenderedApp['user'], count: number): Promise<void> {
  await user.click(screen.getByRole('button', { name: `Ingest ${count}` }))
  const dialog = await screen.findByRole('alertdialog', { name: `Ingest ${count} image(s)?` })
  await user.click(within(dialog).getByRole('button', { name: 'Ingest' }))
}

async function waitForIngestToSettle(): Promise<void> {
  await waitFor(() =>
    expect(screen.queryByRole('progressbar', { name: 'Bulk import progress' })).toBeNull()
  )
}

/** Drops files from elsewhere on disk onto the temp-folder drop zone, as Electron reports them. */
function dropFiles(paths: string[]): void {
  const files = paths.map((path) => {
    const file = new File(['png'], path.split('/').at(-1) ?? path, { type: 'image/png' })
    Object.defineProperty(file, 'path', { value: path })
    return file
  })
  fireEvent.drop(screen.getByTestId('bulk-drop-zone'), { dataTransfer: { files } })
}

async function startTempBatch(vault: FakeVault, paths: string[]): Promise<RenderedApp> {
  const app = renderApp('/bulk-ingest', { vault })
  await app.user.click(await screen.findByRole('button', { name: /Import via temp folder/ }))
  await screen.findByText(TEMP_UPLOAD)
  dropFiles(paths)
  await waitFor(() => expect(rowPaths()).toHaveLength(paths.length))
  return app
}

describe('bulk ingest: select images', () => {
  it('merges repeated picks without duplicates, drops removed rows, and imports the rest', async () => {
    const vault = bulkVault(['/downloads/a.png', '/downloads/b.png', '/downloads/c.png'])
    vault.dialogs.selectImportFiles.push(
      ['/downloads/a.png', '/downloads/b.png'],
      ['/downloads/b.png', '/downloads/c.png']
    )
    const { user } = renderApp('/bulk-ingest', { vault })

    await user.click(await screen.findByRole('button', { name: /Select images/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png', 'b.png']))
    await user.click(screen.getByRole('button', { name: 'Add images' }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png', 'b.png', 'c.png']))

    await user.click(screen.getByRole('button', { name: 'Remove b.png' }))
    expect(rowPaths()).toEqual(['a.png', 'c.png'])

    await pickCategory(user, 'Landscapes')
    await ingestAll(user, 2)
    await waitForIngestToSettle()

    expect(importedFiles(vault)).toEqual(['/downloads/a.png', '/downloads/c.png'])
    const importedIds = vault.state.imageIds()
    expect(importedIds).toHaveLength(2)
    for (const imageId of importedIds) {
      expect(vault.state.categoryIdsOf(imageId)).toEqual(['landscapes'])
    }
    expect(rowPaths()).toEqual([])
    expect(screen.getByText('Import complete')).toBeInTheDocument()
    expect(vault.api.cleanupBulkIngestFolder).not.toHaveBeenCalled()
  })

  it('keeps the current rows when the file picker is cancelled or preview fails', async () => {
    const vault = bulkVault(['/downloads/a.png'])
    vault.dialogs.selectImportFiles.push(['/downloads/a.png'])
    const { user } = renderApp('/bulk-ingest', { vault })
    await user.click(await screen.findByRole('button', { name: /Select images/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))

    // The dialog queue is empty now: the user cancels the picker.
    await user.click(screen.getByRole('button', { name: 'Add images' }))
    expect(rowPaths()).toEqual(['a.png'])

    vault.dialogs.selectImportFiles.push(['/downloads/a.png'])
    vault.faults.failTimes('previewBulkIngestFiles', 1, { code: 'native_failure' })
    await user.click(screen.getByRole('button', { name: 'Add images' }))
    expect(await screen.findByText(naivaultErrorMessages.native_failure)).toBeInTheDocument()
    expect(rowPaths()).toEqual(['a.png'])
    expect(screen.getByRole('button', { name: 'Ingest 1' })).toBeEnabled()
  })

  it('creates a category inline and assigns it to the imported images', async () => {
    const vault = bulkVault(['/downloads/a.png'])
    vault.dialogs.selectImportFiles.push(['/downloads/a.png'])
    const { user } = renderApp('/bulk-ingest', { vault })
    await user.click(await screen.findByRole('button', { name: /Select images/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))

    await user.type(within(options()).getByRole('textbox', { name: 'New category' }), 'Portraits')
    await user.click(within(options()).getByRole('button', { name: 'Create category' }))
    const created = await within(options()).findByRole('button', { name: 'Portraits' })
    expect(created).toHaveAttribute('aria-pressed', 'true')

    await ingestAll(user, 1)
    await waitForIngestToSettle()
    const [imageId] = vault.state.imageIds()
    const portraits = vault.state.categories().find((category) => category.title === 'Portraits')
    expect(vault.state.categoryIdsOf(imageId)).toEqual([portraits?.id])
  })
})

describe('bulk ingest: temp folder', () => {
  it('imports dropped files, assigns categories, and removes the folder once all are in', async () => {
    const vault = bulkVault(['/downloads/a.png', '/downloads/b.png'])
    const { user } = await startTempBatch(vault, ['/downloads/a.png', '/downloads/b.png'])
    expect(vault.api.openBulkIngestFolder).toHaveBeenCalledWith({ folderPath: TEMP_FOLDER })

    await pickCategory(user, 'Favorites')
    await ingestAll(user, 2)
    await waitForIngestToSettle()

    expect(importedFiles(vault)).toEqual([`${TEMP_UPLOAD}/a.png`, `${TEMP_UPLOAD}/b.png`])
    for (const imageId of vault.state.imageIds()) {
      expect(vault.state.categoryIdsOf(imageId)).toEqual(['favorites'])
    }
    expect(vault.state.cleanedFolders).toEqual([TEMP_FOLDER])
    expect(await screen.findByText('Batch imported')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Start another batch' })).toBeInTheDocument()
  })

  it('picks up files copied into the folder by hand on rescan', async () => {
    const vault = bulkVault([])
    const { user } = renderApp('/bulk-ingest', { vault })
    await user.click(await screen.findByRole('button', { name: /Import via temp folder/ }))
    await screen.findByText(TEMP_UPLOAD)

    vault.external.addFile(dummyFile(`${TEMP_UPLOAD}/nested/copied.png`))
    await user.click(screen.getByRole('button', { name: 'Scan folder' }))

    await waitFor(() => expect(rowPaths()).toEqual(['nested/copied.png']))
  })

  it('keeps going past a failed file, keeps it (and the folder) for a retry, never re-imports', async () => {
    const vault = bulkVault(['/downloads/a.png', '/downloads/b.png', '/downloads/c.png'])
    const { user } = await startTempBatch(vault, [
      '/downloads/a.png',
      '/downloads/b.png',
      '/downloads/c.png'
    ])
    vault.faults.failTimes('importImageFile', 1, { code: 'invalid_import' })

    await ingestAll(user, 3)
    await waitForIngestToSettle()

    // a.png failed first; b.png and c.png still went in.
    expect(importedFiles(vault)).toHaveLength(3)
    expect(vault.state.imageIds()).toHaveLength(2)
    expect(rowPaths()).toEqual(['a.png'])
    expect(failedRows()).toEqual(['a.png'])
    expect(screen.getByText('Import finished with issues')).toBeInTheDocument()
    expect(vault.state.cleanedFolders).toEqual([])

    await ingestAll(user, 1)
    await waitForIngestToSettle()
    expect(importedFiles(vault).filter((path) => path.endsWith('/b.png'))).toHaveLength(1)
    expect(vault.state.imageIds()).toHaveLength(3)
    expect(vault.state.cleanedFolders).toEqual([TEMP_FOLDER])
  })

  it('stops after the current file when cancelled and keeps what was not imported', async () => {
    const vault = bulkVault(['/downloads/a.png', '/downloads/b.png', '/downloads/c.png'])
    const { user } = await startTempBatch(vault, [
      '/downloads/a.png',
      '/downloads/b.png',
      '/downloads/c.png'
    ])
    const imports = vault.faults.hold('importImageFile', { times: 1 })

    await ingestAll(user, 3)
    const first = await imports.next()
    const progressBar = await screen.findByRole('progressbar', { name: 'Bulk import progress' })
    const progress = progressBar.closest<HTMLElement>('[role="status"]')
    if (!progress) throw new Error('The import progress panel is missing')
    await user.click(within(progress).getByRole('button', { name: 'Cancel' }))
    first.release()
    await waitForIngestToSettle()

    expect(importedFiles(vault)).toEqual([`${TEMP_UPLOAD}/a.png`])
    expect(rowPaths()).toEqual(['b.png', 'c.png'])
    expect(screen.getByText('Import finished with issues')).toBeInTheDocument()
    expect(vault.state.cleanedFolders).toEqual([])
  })

  it('aborts when the page closes mid-import and removes the folder only after the file finishes', async () => {
    const vault = bulkVault(['/downloads/a.png', '/downloads/b.png'])
    const { user } = await startTempBatch(vault, ['/downloads/a.png', '/downloads/b.png'])
    const imports = vault.faults.hold('importImageFile', { times: 1 })

    await ingestAll(user, 2)
    const inFlight = await imports.next()
    await user.click(screen.getByRole('link', { name: 'Library' }))
    await waitFor(() => expect(window.location.hash).toBe('#/items'))

    // The import still reads from the folder, so it must not be deleted yet.
    expect(vault.api.cleanupBulkIngestFolder).not.toHaveBeenCalled()

    inFlight.release()
    await waitFor(() =>
      expect(vault.api.cleanupBulkIngestFolder).toHaveBeenCalledWith({ folderPath: TEMP_FOLDER })
    )
    expect(importedFiles(vault)).toEqual([`${TEMP_UPLOAD}/a.png`])
  })

  it('asks before switching modes would discard staged files', async () => {
    const vault = bulkVault(['/downloads/a.png'])
    vault.dialogs.selectBulkIngestFolder.push(PHOTOS)
    const { user } = await startTempBatch(vault, ['/downloads/a.png'])
    const modes = screen.getByRole('group', { name: 'Import mode' })

    await user.click(within(modes).getByRole('radio', { name: 'Scan folder' }))
    const keep = await screen.findByRole('alertdialog', { name: 'Discard the temp folder?' })
    await user.click(within(keep).getByRole('button', { name: 'Keep working' }))
    expect(rowPaths()).toEqual(['a.png'])
    expect(vault.api.cleanupBulkIngestFolder).not.toHaveBeenCalled()
    expect(within(modes).getByRole('radio', { name: 'Temp folder' })).toBeChecked()

    await user.click(within(modes).getByRole('radio', { name: 'Scan folder' }))
    const discard = await screen.findByRole('alertdialog', { name: 'Discard the temp folder?' })
    await user.click(within(discard).getByRole('button', { name: 'Discard and switch' }))

    await waitFor(() =>
      expect(vault.api.cleanupBulkIngestFolder).toHaveBeenCalledWith({ folderPath: TEMP_FOLDER })
    )
    expect(vault.api.selectBulkIngestFolder).toHaveBeenCalled()
  })

  it('offers a retry when the temp folder cannot be created', async () => {
    const vault = bulkVault([])
    vault.faults.failTimes('createBulkIngestFolder', 1, { code: 'native_failure' })
    const { user } = renderApp('/bulk-ingest', { vault })

    await user.click(await screen.findByRole('button', { name: /Import via temp folder/ }))
    expect(await screen.findByText(naivaultErrorMessages.native_failure)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Retry' }))

    expect(await screen.findByText(TEMP_UPLOAD)).toBeInTheDocument()
  })
})

describe('bulk ingest: scan folder', () => {
  const photos = ['/photos/a.png', '/photos/b.png', '/photos/plain.png', '/photos/sub/c.png']

  it('scans only the folder itself and trashes exactly the imported sources', async () => {
    const vault = bulkVault(photos, { withoutMetadata: ['/photos/plain.png'] })
    vault.dialogs.selectBulkIngestFolder.push(PHOTOS)
    vault.faults.failWhen(
      'importImageFile',
      (request: ImportImageFileRequest) => request.filePath === '/photos/b.png',
      { code: 'native_failure' }
    )
    const { user } = renderApp('/bulk-ingest', { vault })

    await user.click(await screen.findByRole('button', { name: /Scan a folder/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png', 'b.png', 'plain.png']))
    expect(screen.getByRole('checkbox', { name: 'plain.png has invalid metadata' })).toBeDisabled()

    await user.click(
      within(options()).getByRole('checkbox', { name: 'Move imported files to the trash' })
    )
    await pickCategory(user, 'Favorites')
    await ingestAll(user, 2)
    await waitForIngestToSettle()

    expect(importedFiles(vault)).toEqual(['/photos/a.png', '/photos/b.png'])
    expect(vault.api.trashBulkIngestSources).toHaveBeenCalledWith({
      folderPath: '/photos',
      filePaths: ['/photos/a.png']
    })
    expect(vault.state.filePaths()).toEqual([
      '/photos/b.png',
      '/photos/plain.png',
      '/photos/sub/c.png'
    ])
    expect(vault.state.categoryIdsOf(vault.state.imageIds()[0])).toEqual(['favorites'])
    expect(rowPaths()).toEqual(['b.png', 'plain.png'])
    expect(vault.api.cleanupBulkIngestFolder).not.toHaveBeenCalled()
  })

  it('leaves source files alone unless trashing is chosen', async () => {
    const vault = bulkVault(['/photos/a.png'])
    vault.dialogs.selectBulkIngestFolder.push(PHOTOS)
    const { user } = renderApp('/bulk-ingest', { vault })

    await user.click(await screen.findByRole('button', { name: /Scan a folder/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))
    await ingestAll(user, 1)
    await waitForIngestToSettle()

    expect(vault.api.trashBulkIngestSources).not.toHaveBeenCalled()
    expect(vault.state.filePaths()).toEqual(['/photos/a.png'])
  })

  it('keeps the current folder and rows when choosing another folder is cancelled', async () => {
    const vault = bulkVault(['/photos/a.png'])
    vault.dialogs.selectBulkIngestFolder.push(PHOTOS)
    const { user } = renderApp('/bulk-ingest', { vault })
    await user.click(await screen.findByRole('button', { name: /Scan a folder/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))

    await user.click(screen.getByRole('button', { name: 'Change folder' }))

    expect(vault.api.selectBulkIngestFolder).toHaveBeenCalledTimes(2)
    expect(rowPaths()).toEqual(['a.png'])
    expect(screen.getByText('/photos')).toBeInTheDocument()
  })

  it('recovers from a failed scan with a rescan', async () => {
    const vault = bulkVault(['/photos/a.png'])
    vault.dialogs.selectBulkIngestFolder.push(PHOTOS)
    vault.faults.failTimes('scanBulkIngestFolder', 1, { code: 'missing_file' })
    const { user } = renderApp('/bulk-ingest', { vault })

    await user.click(await screen.findByRole('button', { name: /Scan a folder/ }))
    expect(await screen.findByText(naivaultErrorMessages.missing_file)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Scan again' }))

    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))
  })
})

describe('bulk ingest: partial failures', () => {
  // BUG: when importImageFile succeeds but a category assignment for that image then fails,
  // bulk-ingest.tsx counts the row as failed and keeps it (the assign loop shares the
  // import's try/catch), so a retry imports the same file a second time.
  it.fails('does not import a file twice when only its category assignment failed', async () => {
    const vault = bulkVault(['/downloads/a.png'])
    vault.dialogs.selectImportFiles.push(['/downloads/a.png'])
    vault.faults.failTimes('assignCategory', 1, { code: 'native_failure' })
    const { user } = renderApp('/bulk-ingest', { vault })
    await user.click(await screen.findByRole('button', { name: /Select images/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))
    await pickCategory(user, 'Favorites')

    await ingestAll(user, 1)
    await waitForIngestToSettle()
    if (rowPaths().length > 0) {
      await ingestAll(user, 1)
      await waitForIngestToSettle()
    }

    expect(vault.state.imageIds()).toHaveLength(1)
    expect(vault.state.categoryIdsOf(vault.state.imageIds()[0])).toEqual(['favorites'])
  })

  it('refreshes the gallery with the imported images', async () => {
    const vault = bulkVault(['/downloads/a.png'])
    vault.dialogs.selectImportFiles.push(['/downloads/a.png'])
    const { user } = renderApp('/bulk-ingest', { vault })
    await user.click(await screen.findByRole('button', { name: /Select images/ }))
    await waitFor(() => expect(rowPaths()).toEqual(['a.png']))

    await ingestAll(user, 1)
    await waitForIngestToSettle()
    await user.click(screen.getByRole('link', { name: 'Library' }))

    expect(await screen.findByRole('gridcell', { name: 'prompt for a.png' })).toBeInTheDocument()
    expect(vault.api.loadThumbnailPage).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId: activeSession.id })
    )
  })
})
