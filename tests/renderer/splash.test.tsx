/* @vitest-environment jsdom */
import {
  activeSession,
  createFakeVault,
  renderApp,
  shellMounted,
  type FakeVault,
  type RenderedApp
} from './harness'
import { screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { defaultVaultPath } from '../../src/renderer/src/lib/session-utils'
import { setPrivacyMode } from '../../src/renderer/src/stores/privacy-mode'
import { naivaultErrorMessages } from '../../src/shared'

function lockedVault(options: { vaultPassword?: string; hosted?: boolean } = {}): FakeVault {
  return createFakeVault({
    session: null,
    vaultPassword: options.vaultPassword,
    server: options.hosted ? { state: 'running', lanEnabled: true } : undefined
  })
}

async function openDialog(user: RenderedApp['user'], card: RegExp): Promise<HTMLElement> {
  await user.click(await screen.findByRole('button', { name: card }))
  return screen.findByRole('dialog')
}

describe('splash: create vault', () => {
  it('requires a password for a password vault and sends exactly what was entered', async () => {
    const { user, api } = renderApp('/', { vault: lockedVault() })
    const dialog = await openDialog(user, /Create New Vault/)
    const submit = within(dialog).getByRole('button', { name: 'Create and Unlock' })

    await user.click(within(dialog).getByRole('radio', { name: 'Password' }))
    expect(submit).toBeDisabled()
    await user.clear(within(dialog).getByLabelText('Vault file path'))
    await user.type(within(dialog).getByLabelText('Vault file path'), '/vaults/new.naivl')
    await user.type(within(dialog).getByLabelText('Password'), 'hunter2')
    await user.click(submit)

    await waitFor(() =>
      expect(api.createVault).toHaveBeenCalledWith({
        vaultPath: '/vaults/new.naivl',
        lockMode: 'password',
        password: 'hunter2'
      })
    )
    await waitFor(() => expect(shellMounted()).toBe(true))
  })

  it('creates an open vault at the default path without a password', async () => {
    const { user, api } = renderApp('/', { vault: lockedVault() })
    const dialog = await openDialog(user, /Create New Vault/)

    expect(within(dialog).queryByLabelText('Password')).toBeNull()
    await user.click(within(dialog).getByRole('button', { name: 'Create and Unlock' }))

    await waitFor(() =>
      expect(api.createVault).toHaveBeenCalledWith({
        vaultPath: defaultVaultPath,
        lockMode: 'open',
        password: undefined
      })
    )
  })

  it('fills the path from the native save dialog and keeps it when the dialog is cancelled', async () => {
    const vault = lockedVault()
    vault.dialogs.selectCreateVaultPath.push('/vaults/picked.naivl')
    const { user } = renderApp('/', { vault })
    const dialog = await openDialog(user, /Create New Vault/)

    await user.click(within(dialog).getByRole('button', { name: 'Save As' }))
    expect(await within(dialog).findByDisplayValue('/vaults/picked.naivl')).toBeInTheDocument()

    await user.click(within(dialog).getByRole('button', { name: 'Save As' }))
    expect(within(dialog).getByDisplayValue('/vaults/picked.naivl')).toBeInTheDocument()
  })

  it('shows a create failure in the dialog and stays locked', async () => {
    const vault = lockedVault()
    vault.faults.failTimes('createVault', 1, { code: 'invalid_vault' })
    const { user } = renderApp('/', { vault })
    const dialog = await openDialog(user, /Create New Vault/)

    await user.click(within(dialog).getByRole('button', { name: 'Create and Unlock' }))

    expect(await within(dialog).findByText(naivaultErrorMessages.invalid_vault)).toBeInTheDocument()
    expect(shellMounted()).toBe(false)
    expect(vault.state.session).toBeNull()
  })
})

describe('splash: open vault', () => {
  it('opens a blank path as the default vault', async () => {
    const { user, api } = renderApp('/', { vault: lockedVault() })
    const dialog = await openDialog(user, /Open Existing Vault/)

    await user.clear(within(dialog).getByLabelText('Vault file path'))
    const submit = within(dialog).getByRole('button', { name: 'Unlock Vault' })
    expect(submit).toBeEnabled()
    await user.click(submit)

    await waitFor(() =>
      expect(api.openVault).toHaveBeenCalledWith({
        vaultPath: defaultVaultPath,
        password: undefined
      })
    )
    await waitFor(() => expect(shellMounted()).toBe(true))
  })

  it('asks for a password only after the vault reports one, and survives a wrong attempt', async () => {
    const { user, api } = renderApp('/', { vault: lockedVault({ vaultPassword: 'hunter2' }) })
    const dialog = await openDialog(user, /Open Existing Vault/)
    expect(within(dialog).queryByLabelText('Password')).toBeNull()

    await user.click(within(dialog).getByRole('button', { name: 'Unlock Vault' }))
    const password = await within(dialog).findByLabelText('Password')
    expect(api.openVault).toHaveBeenNthCalledWith(1, {
      vaultPath: defaultVaultPath,
      password: undefined
    })

    await user.type(password, 'wrong')
    await user.click(within(dialog).getByRole('button', { name: 'Unlock Vault' }))
    expect(
      await within(dialog).findByText(naivaultErrorMessages.wrong_password)
    ).toBeInTheDocument()
    expect(shellMounted()).toBe(false)

    await user.clear(password)
    await user.type(password, 'hunter2')
    await user.click(within(dialog).getByRole('button', { name: 'Unlock Vault' }))
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.openVault).toHaveBeenLastCalledWith({
      vaultPath: defaultVaultPath,
      password: 'hunter2'
    })
  })

  it('fills the path from the native open dialog', async () => {
    const vault = lockedVault()
    vault.dialogs.selectOpenVaultPath.push('/vaults/picked.naivl')
    const { user } = renderApp('/', { vault })
    const dialog = await openDialog(user, /Open Existing Vault/)

    await user.click(within(dialog).getByRole('button', { name: 'Browse' }))

    expect(await within(dialog).findByDisplayValue('/vaults/picked.naivl')).toBeInTheDocument()
  })

  it('reopens a recent vault in one click and asks for its password when needed', async () => {
    window.localStorage.setItem(
      'naivault.recentVaults',
      JSON.stringify([{ vaultPath: '/vaults/recent.naivl', lockMode: 'password', openedAt: '' }])
    )
    const { user, api } = renderApp('/', { vault: lockedVault({ vaultPassword: 'hunter2' }) })

    await user.click(await screen.findByRole('button', { name: /recent\.naivl/ }))
    const dialog = await screen.findByRole('dialog', { name: 'Unlock Vault' })
    await user.type(within(dialog).getByLabelText('Password'), 'hunter2')
    await user.click(within(dialog).getByRole('button', { name: 'Unlock' }))

    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.openVault).toHaveBeenLastCalledWith({
      vaultPath: '/vaults/recent.naivl',
      password: 'hunter2'
    })
  })

  it('keeps recent vault names and paths visible in privacy mode', async () => {
    // Privacy mode only covers image content; vault identity is never hidden.
    setPrivacyMode(true)
    window.localStorage.setItem(
      'naivault.recentVaults',
      JSON.stringify([{ vaultPath: '/vaults/recent.naivl', lockMode: 'password', openedAt: '' }])
    )
    const { user } = renderApp('/', { vault: lockedVault({ vaultPassword: 'hunter2' }) })

    const entry = await screen.findByRole('button', { name: /recent\.naivl/ })
    expect(entry).not.toHaveAttribute('aria-label')
    expect(within(entry).getByText('recent.naivl')).not.toHaveAttribute('aria-hidden')
    expect(within(entry).getByText('/vaults/recent.naivl')).not.toHaveAttribute('aria-hidden')

    await user.click(entry)
    const dialog = await screen.findByRole('dialog', { name: 'Unlock Vault' })
    expect(dialog).toHaveTextContent('Enter the master password for recent.naivl.')
  })
})

describe('splash: remote and hosted vaults', () => {
  it('prefills the address from a recent server, and starts empty from "Connect to Server"', async () => {
    window.localStorage.setItem(
      'naivault.recentRemoteClients',
      JSON.stringify([{ host: 'http://192.168.1.20:45823', connectedAt: '2026-05-01' }])
    )
    const { user } = renderApp('/', { vault: lockedVault() })

    await user.click(await screen.findByRole('button', { name: /192\.168\.1\.20/ }))
    const prefilled = await screen.findByRole('dialog', { name: 'Network vaults' })
    const host = within(prefilled).getByLabelText('Server address')
    expect(host).toHaveValue('http://192.168.1.20:45823')
    expect(host).toHaveFocus()
    await user.keyboard('{Escape}')
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())

    const fresh = await openDialog(user, /Connect to Server/)
    expect(within(fresh).queryByLabelText('Server address')).toBeNull()
    await user.click(within(fresh).getByRole('button', { name: 'Enter address' }))
    expect(within(fresh).getByLabelText('Server address')).toHaveValue('')
  })

  it('keeps the network dialog open with the error when an entered server is unreachable', async () => {
    const vault = lockedVault()
    vault.faults.failTimes('listRemoteVaults', 1, { code: 'unreachable_host' })
    const { user, api } = renderApp('/', { vault })
    const dialog = await openDialog(user, /Connect to Server/)

    await user.click(within(dialog).getByRole('button', { name: 'Enter address' }))
    await user.type(within(dialog).getByLabelText('Server address'), '  http://10.0.0.9:1  ')
    await user.click(within(dialog).getByRole('button', { name: 'Add' }))

    expect(
      await within(dialog).findByText(naivaultErrorMessages.unreachable_host)
    ).toBeInTheDocument()
    expect(api.listRemoteVaults).toHaveBeenCalledWith({ host: 'http://10.0.0.9:1' })
    expect(api.connectRemoteVault).not.toHaveBeenCalled()

    await user.click(within(dialog).getByRole('button', { name: 'Add' }))
    await user.click(await within(dialog).findByRole('button', { name: 'Open 1 vault' }))
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.connectRemoteVault).toHaveBeenCalledWith({
      host: 'http://10.0.0.9:1',
      vaultId: 'vault-manual',
      activate: false,
      displayName: 'remote.naivl',
      computerName: 'Server'
    })
  })

  it('resets the hosted unlock password and error each time the dialog opens', async () => {
    const { user, api } = renderApp('/', {
      vault: lockedVault({ vaultPassword: 'hunter2', hosted: true })
    })

    let dialog = await openDialog(user, /Unlock Hosted Vault/)
    await user.type(within(dialog).getByLabelText('Vault password (optional)'), 'wrong')
    await user.click(within(dialog).getByRole('button', { name: 'Unlock' }))
    expect(
      await within(dialog).findByText(naivaultErrorMessages.wrong_password)
    ).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())

    dialog = await openDialog(user, /Unlock Hosted Vault/)
    expect(within(dialog).getByLabelText('Vault password (optional)')).toHaveValue('')
    expect(within(dialog).queryByText(naivaultErrorMessages.wrong_password)).toBeNull()

    await user.type(within(dialog).getByLabelText('Vault password (optional)'), 'hunter2')
    await user.click(within(dialog).getByRole('button', { name: 'Unlock' }))
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.unlockVaultServer).toHaveBeenLastCalledWith({ password: 'hunter2' })
  })

  it('shows one unlock card per locked hosted vault and unlocks the one picked', async () => {
    const vault = createFakeVault({
      session: null,
      vaults: [
        {
          vaultPath: '/vaults/alpha.naivl',
          sessionId: 'hosted-a',
          displayName: 'Alpha',
          locked: true
        },
        {
          vaultPath: '/vaults/beta.naivl',
          sessionId: 'hosted-b',
          displayName: 'Beta',
          locked: true
        }
      ]
    })
    const { user, api } = renderApp('/', { vault })

    const cards = await screen.findAllByRole('button', { name: /Unlock Hosted Vault/ })
    expect(cards.map((card) => card.textContent)).toEqual([
      expect.stringContaining('Alpha'),
      expect.stringContaining('Beta')
    ])

    await user.click(cards[1])
    const dialog = await screen.findByRole('dialog', { name: 'Unlock Beta' })
    await user.click(within(dialog).getByRole('button', { name: 'Unlock' }))

    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.unlockVaultServer).toHaveBeenCalledWith({
      sessionId: 'hosted-b',
      password: undefined
    })
    expect(vault.state.activeSessionId).toBe('hosted-b')
  })

  it('offers the hosted unlock only while this app hosts a running server', async () => {
    renderApp('/', { vault: lockedVault() })
    expect(await screen.findByRole('button', { name: /Open Existing Vault/ })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Unlock Hosted Vault/ })).toBeNull()
  })
})

describe('splash: session restore', () => {
  it('resumes an already open session without showing the splash', async () => {
    renderApp('/', { seed: { session: activeSession } })
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(screen.queryByRole('button', { name: /Open Existing Vault/ })).toBeNull()
  })
})
