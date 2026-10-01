/* @vitest-environment jsdom */
import { activeSession, createFakeVault, dummyImages, renderApp } from './harness'
import { screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { naivaultErrorMessages, type CompressionProgressEvent } from '../../src/shared'

function progressEvent(processed: number, total: number): CompressionProgressEvent {
  return {
    sessionId: activeSession.id,
    algorithm: 'zstd',
    originalVaultSize: 10,
    currentVaultSize: 8,
    originalPayloadBytes: 8,
    storedPayloadBytes: 6,
    processed,
    remaining: total - processed,
    total,
    finalized: false,
    state: 'running',
    progress: Math.round((processed / total) * 100)
  }
}

describe('settings: tag index rebuild', () => {
  it('rebuilds only after confirmation, blocks locking meanwhile, and refreshes every view', async () => {
    const vault = createFakeVault({
      images: dummyImages(2),
      categories: [{ id: 'favorites', title: 'Favorites' }]
    })
    const rebuild = vault.faults.hold('rebuildTags')
    const { user, api } = renderApp('/settings', { vault })

    await user.click(await screen.findByRole('button', { name: 'Rebuild tags from scratch' }))
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Rebuild the tag index from scratch?'
    })
    expect(api.rebuildTags).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Rebuild tags' }))

    const call = await rebuild.next()
    expect(call.args[0]).toEqual({ sessionId: activeSession.id })
    expect(screen.getByRole('button', { name: 'Lock Vault' })).toBeDisabled()
    vault.emit.tagRebuildProgress({
      sessionId: activeSession.id,
      phase: 'rebuilding',
      current: 4,
      total: 10,
      message: 'Reading image metadata'
    })
    expect(
      await screen.findByRole('progressbar', { name: 'Tag rebuild progress' })
    ).toHaveAttribute('aria-valuenow', '40')

    const loadsBefore = {
      tags: api.loadTagSummaries.mock.calls.length,
      categories: api.loadCategories.mock.calls.length,
      thumbnails: api.loadThumbnailPage.mock.calls.length
    }
    call.release()

    expect(await screen.findByText('Tag rebuild complete')).toBeInTheDocument()
    expect(api.loadTagSummaries.mock.calls.length).toBeGreaterThan(loadsBefore.tags)
    expect(api.loadCategories.mock.calls.length).toBeGreaterThan(loadsBefore.categories)
    expect(screen.getByRole('button', { name: 'Lock Vault' })).toBeEnabled()
  })

  it('ignores progress events from another session', async () => {
    const vault = createFakeVault()
    const rebuild = vault.faults.hold('rebuildTags')
    const { user } = renderApp('/settings', { vault })
    await user.click(await screen.findByRole('button', { name: 'Rebuild tags from scratch' }))
    const dialog = await screen.findByRole('alertdialog')
    await user.click(within(dialog).getByRole('button', { name: 'Rebuild tags' }))
    await rebuild.next()

    vault.emit.tagRebuildProgress({
      sessionId: 'another-session',
      phase: 'rebuilding',
      current: 9,
      total: 10
    })

    expect(screen.getByRole('progressbar', { name: 'Tag rebuild progress' })).toHaveAttribute(
      'aria-valuenow',
      '0'
    )
    rebuild.releaseAll()
  })

  it('reports a failed rebuild and lets the user try again', async () => {
    const vault = createFakeVault()
    vault.faults.failTimes('rebuildTags', 1, { code: 'native_failure' })
    const { user } = renderApp('/settings', { vault })

    await user.click(await screen.findByRole('button', { name: 'Rebuild tags from scratch' }))
    await user.click(
      within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Rebuild tags' })
    )

    expect(await screen.findByText('Tag rebuild failed')).toBeInTheDocument()
    expect(screen.getByText(naivaultErrorMessages.native_failure)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Rebuild tags from scratch' }))
    await user.click(
      within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Rebuild tags' })
    )
    expect(await screen.findByText('Tag rebuild complete')).toBeInTheDocument()
  })
})

describe('settings: vault compression', () => {
  it('rewrites only after confirmation and tracks asynchronous progress to completion', async () => {
    const vault = createFakeVault({ images: dummyImages(10) })
    const rewrite = vault.faults.hold('compressVault')
    const { user, api } = renderApp('/settings', { vault })

    const apply = await screen.findByRole('button', { name: 'Apply compression' })
    await waitFor(() => expect(apply).toBeEnabled())
    await user.click(screen.getByRole('combobox', { name: 'Compression algorithm' }))
    await user.click(await screen.findByRole('option', { name: 'Zstandard (byte-exact)' }))
    await user.click(apply)
    const dialog = await screen.findByRole('alertdialog', {
      name: 'Rewrite this vault with compression?'
    })
    expect(api.compressVault).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Rewrite vault' }))

    const call = await rewrite.next()
    expect(call.args[0]).toEqual({ sessionId: activeSession.id, algorithm: 'zstd' })
    // A rewrite and a tag rebuild must never run at the same time.
    expect(screen.getByRole('button', { name: 'Rebuild tags from scratch' })).toBeDisabled()

    vault.emit.compressionProgress(progressEvent(4, 10))
    await waitFor(() =>
      expect(
        screen.getByRole('progressbar', { name: 'Vault compression progress' })
      ).toHaveAttribute('aria-valuenow', '40')
    )

    call.release()
    expect(await screen.findByText('Vault rewrite complete')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Rebuild tags from scratch' })).toBeEnabled()
  })

  it('reports a failed rewrite without leaving the page busy', async () => {
    const vault = createFakeVault()
    vault.faults.failTimes('compressVault', 1, { code: 'native_failure' })
    const { user } = renderApp('/settings', { vault })

    const apply = await screen.findByRole('button', { name: 'Apply compression' })
    await waitFor(() => expect(apply).toBeEnabled())
    await user.click(apply)
    await user.click(
      within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Rewrite vault' })
    )

    expect(await screen.findByText('Vault compression failed')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Apply compression' })).toBeEnabled()
    expect(screen.getByRole('button', { name: 'Lock Vault' })).toBeEnabled()
  })
})

describe('schema migration', () => {
  it('confirms, reports progress, and finishes the upgrade of an old vault', async () => {
    const vault = createFakeVault({
      session: null,
      images: dummyImages(1)
    })
    vault.api.openVault.mockResolvedValueOnce({
      ...activeSession,
      schemaVersion: 1,
      needsMigration: true
    })
    const migration = vault.faults.hold('migrateVaultSchema')
    const { user, api } = renderApp('/', { vault })

    await user.click(await screen.findByRole('button', { name: /Open Existing Vault/ }))
    await user.click(
      within(await screen.findByRole('dialog')).getByRole('button', { name: 'Unlock Vault' })
    )
    await user.click(await screen.findByRole('link', { name: 'Upgrade vault' }))
    expect(screen.getByRole('checkbox', { name: 'Keep v1 compatibility' })).not.toBeChecked()
    await user.click(await screen.findByRole('button', { name: 'Upgrade vault' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Start vault migration?' })
    expect(api.migrateVaultSchema).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Start migration' }))

    const call = await migration.next()
    expect(call.args[0]).toEqual({ sessionId: activeSession.id, backcompatTarget: null })
    vault.emit.migrationProgress({
      sessionId: activeSession.id,
      state: 'running',
      workId: 'backfill_metadata',
      label: 'Upgrading vault storage',
      detail: '128 of 256 images migrated',
      progress: 50,
      completedWorkIds: ['prepare', 'open_worker']
    })
    expect(await screen.findByText('128 of 256 images migrated')).toBeInTheDocument()

    call.release()
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Migration complete' })).toBeDisabled()
    )
    expect(screen.queryByRole('link', { name: 'Upgrade vault' })).toBeNull()
  })

  it('offers no v1 compatibility option for a schema 2 vault without v1 data', async () => {
    const vault = createFakeVault({ session: null, images: dummyImages(1) })
    vault.api.openVault.mockResolvedValueOnce({
      ...activeSession,
      schemaVersion: 2,
      backcompatTarget: null,
      needsMigration: true
    })
    const migration = vault.faults.hold('migrateVaultSchema')
    const { user } = renderApp('/', { vault })

    await user.click(await screen.findByRole('button', { name: /Open Existing Vault/ }))
    await user.click(
      within(await screen.findByRole('dialog')).getByRole('button', { name: 'Unlock Vault' })
    )
    await user.click(await screen.findByRole('link', { name: 'Upgrade vault' }))
    await user.click(await screen.findByRole('button', { name: 'Upgrade vault' }))
    expect(screen.queryByRole('checkbox', { name: 'Keep v1 compatibility' })).toBeNull()
    await user.click(
      within(await screen.findByRole('alertdialog')).getByRole('button', {
        name: 'Start migration'
      })
    )

    const call = await migration.next()
    expect(call.args[0]).toEqual({ sessionId: activeSession.id, backcompatTarget: null })
    call.release()
    await waitFor(() =>
      expect(screen.getByRole('button', { name: 'Migration complete' })).toBeDisabled()
    )
  })
})
