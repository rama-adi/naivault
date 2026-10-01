/* @vitest-environment jsdom */
import { activeSession, createFakeVault, dummyImages, renderApp } from './harness'
import { act, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import {
  naivaultErrorMessages,
  type CompressionProgressEvent,
  type PairedDevice,
  type VaultServerInfo
} from '../../src/shared'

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

/** A hosted vault already open to the LAN. */
const lanOpen: Partial<VaultServerInfo> = {
  state: 'running',
  lanEnabled: true,
  port: 45823,
  localAddress: 'http://127.0.0.1:45823',
  networkAddresses: ['http://192.168.1.10:45823']
}

const LAPTOP: PairedDevice = {
  id: 'device-laptop',
  name: 'Ramas-Laptop',
  pairedAt: '2026-09-30T08:00:00.000Z',
  lastSeenAt: '2026-10-01T09:30:00.000Z'
}
const DESK_PC: PairedDevice = {
  id: 'device-desk',
  name: 'Desk-PC',
  pairedAt: '2026-10-01T07:00:00.000Z'
}

/** Moves fake time on and lets the card's polls land. */
async function advance(ms: number): Promise<void> {
  await act(async () => void (await vi.advanceTimersByTimeAsync(ms)))
}

describe('settings: LAN access security', () => {
  it('says the password protects a password vault, with no pairing switch', async () => {
    const vault = createFakeVault({
      session: { ...activeSession, lockMode: 'password' },
      vaultPassword: 'pw'
    })
    const { user } = renderApp('/settings', { vault })

    await user.click(await screen.findByRole('button', { name: 'Open to LAN' }))

    expect(
      await screen.findByText(
        'Encrypted with your vault password. The password never leaves this device.'
      )
    ).toBeInTheDocument()
    expect(screen.queryByRole('checkbox', { name: 'Require pairing code' })).toBeNull()
    expect(screen.queryByText(/HTTP/)).toBeNull()
  })

  it('warns that an open vault lets anyone in, until pairing is turned on', async () => {
    const { user, api } = renderApp('/settings')

    await user.click(await screen.findByRole('button', { name: 'Open to LAN' }))
    const warning = await screen.findByText(
      'Encrypted, but anyone on your network can connect. Set a vault password or turn on pairing.'
    )
    expect(warning.closest('[data-slot=alert]')).toHaveClass('text-amber-700')
    const toggle = screen.getByRole('checkbox', { name: 'Require pairing code' })
    expect(toggle).not.toBeChecked()
    expect(screen.queryByLabelText('Pairing code')).toBeNull()

    await user.click(toggle)

    expect(api.setPairingRequired).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      required: true
    })
    expect(
      await screen.findByText('Encrypted. New devices need the pairing code shown here.')
    ).toBeInTheDocument()
    expect(screen.queryByText(/anyone on your network/)).toBeNull()
    expect(screen.getByLabelText('Pairing code')).toHaveTextContent('482915')
    expect(screen.getByText('New code in 60 s. Each code works once.')).toBeInTheDocument()
    expect(screen.getByText('No devices have paired yet.')).toBeInTheDocument()

    await user.click(screen.getByRole('checkbox', { name: 'Require pairing code' }))
    expect(await screen.findByText(/anyone on your network can connect/)).toBeInTheDocument()
    expect(screen.queryByLabelText('Pairing code')).toBeNull()
  })

  it('keeps the code and countdown current, and lists a device once it pairs', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      const vault = createFakeVault({
        server: lanOpen,
        pairing: { required: true, code: '135790', expiresInMs: 42_000 }
      })
      renderApp('/settings', { vault })

      expect(await screen.findByLabelText('Pairing code')).toHaveTextContent('135790')
      expect(screen.getByText('New code in 42 s. Each code works once.')).toBeInTheDocument()

      vault.pairing.setExpiresInMs(41_000)
      await advance(1_000)
      expect(screen.getByText('New code in 41 s. Each code works once.')).toBeInTheDocument()

      // A device used the code: the server pairs it and shows a fresh code.
      vault.pairing.addDevice(LAPTOP)
      vault.pairing.setCode('246802')
      await advance(1_000)
      expect(screen.getByLabelText('Pairing code')).toHaveTextContent('246802')
      const devices = await screen.findByRole('list', { name: 'Paired devices' })
      expect(within(devices).getByText('Ramas-Laptop')).toBeInTheDocument()
    } finally {
      vi.useRealTimers()
    }
  })

  it('polls only while pairing is on', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    try {
      const { api } = renderApp('/settings', { seed: { server: lanOpen } })
      await screen.findByRole('checkbox', { name: 'Require pairing code' })
      const calls = api.getPairingStatus.mock.calls.length

      await advance(3_000)

      expect(api.getPairingStatus.mock.calls.length).toBe(calls)
    } finally {
      vi.useRealTimers()
    }
  })

  it('lists paired devices with when they paired and last connected, and removes one', async () => {
    const vault = createFakeVault({
      server: lanOpen,
      pairing: { required: true, devices: [LAPTOP, DESK_PC] }
    })
    const { user, api } = renderApp('/settings', { vault })

    const devices = await screen.findByRole('list', { name: 'Paired devices' })
    const laptop = within(devices).getByText('Ramas-Laptop').closest('li')
    const desk = within(devices).getByText('Desk-PC').closest('li')
    expect(laptop).toHaveTextContent(
      `Last seen ${new Date(LAPTOP.lastSeenAt ?? '').toLocaleString()}`
    )
    expect(desk).toHaveTextContent(`Paired ${new Date(DESK_PC.pairedAt).toLocaleString()}`)
    expect(desk).toHaveTextContent('Not seen since pairing')

    await user.click(within(devices).getByRole('button', { name: 'Remove Desk-PC' }))

    await waitFor(() => expect(within(devices).queryByText('Desk-PC')).toBeNull())
    expect(api.removePairedDevice).toHaveBeenCalledWith({
      sessionId: activeSession.id,
      deviceId: DESK_PC.id
    })
    expect(vault.pairing.devices().map((device) => device.id)).toEqual([LAPTOP.id])
  })

  it('shows why a device could not be removed', async () => {
    const vault = createFakeVault({
      server: lanOpen,
      pairing: { required: true, devices: [LAPTOP] }
    })
    vault.faults.failTimes('removePairedDevice', 1, { code: 'native_failure' })
    const { user } = renderApp('/settings', { vault })

    await user.click(await screen.findByRole('button', { name: 'Remove Ramas-Laptop' }))

    expect(await screen.findByText(naivaultErrorMessages.native_failure)).toBeInTheDocument()
    expect(screen.getByText('Ramas-Laptop')).toBeInTheDocument()
  })
})
