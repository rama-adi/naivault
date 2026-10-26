/* @vitest-environment jsdom */
import {
  createFakeVault,
  renderApp,
  shellMounted,
  type FakeLanVault,
  type FakeVault,
  type RenderedApp
} from './harness'
import { screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { setPrivacyMode } from '../../src/renderer/src/stores/privacy-mode'
import { naivaultErrorMessages } from '../../src/shared'

/** Desk-PC shares several vaults on one address. */
const DESK_HOST = {
  instanceId: 'desk',
  addresses: ['http://192.168.1.20:45823'],
  computerName: 'Desk-PC'
}
const DESK: FakeLanVault = { ...DESK_HOST, vaultId: 'desk-archive', fileName: 'archive.naivl' }
const DESK_PRIVATE: FakeLanVault = {
  ...DESK_HOST,
  vaultId: 'desk-private',
  fileName: 'private.naivl',
  password: 'hunter2'
}
const LAPTOP_SECRET: FakeLanVault = {
  instanceId: 'laptop-secret',
  addresses: ['http://10.8.0.2:45823', 'http://192.168.1.30:45823'],
  // The VPN address is announced first but never answers.
  unreachable: ['http://10.8.0.2:45823'],
  computerName: 'Laptop',
  fileName: 'secret.naivl',
  password: 'swordfish'
}

const DESK_SHARED: FakeLanVault = {
  ...DESK_HOST,
  vaultId: 'desk-shared',
  fileName: 'shared.naivl',
  pairingCode: '246810'
}

function splashVault(lan: FakeLanVault[]): FakeVault {
  return createFakeVault({ session: null, lan })
}

async function openFromSplash(user: RenderedApp['user']): Promise<HTMLElement> {
  await user.click(await screen.findByRole('button', { name: /Connect to Server/ }))
  return screen.findByRole('dialog', { name: 'Network vaults' })
}

function row(dialog: HTMLElement, name: string): HTMLElement {
  const label = within(dialog).getByText(name)
  const item = label.closest('li')
  if (!item) throw new Error(`No row for ${name}`)
  return item
}

async function scanned(dialog: HTMLElement): Promise<void> {
  await within(dialog).findByText(/vaults? found/)
}

describe('network vaults dialog: scanning', () => {
  it('scans on open and groups vaults by computer, with password-free vaults ready', async () => {
    const vault = splashVault([LAPTOP_SECRET, DESK, DESK_PRIVATE])
    const scan = vault.faults.hold('scanRemoteVaults', { times: 1 })
    const { user, api } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)

    expect(await within(dialog).findByText('Scanning…')).toBeInTheDocument()
    ;(await scan.next()).release()
    await scanned(dialog)
    expect(api.scanRemoteVaults).toHaveBeenCalledTimes(1)

    const groups = within(dialog)
      .getAllByRole('heading', { level: 3 })
      .map((heading) => heading.textContent)
    expect(groups).toEqual(['Desk-PC', 'Laptop'])
    expect(within(row(dialog, 'archive.naivl')).getByRole('checkbox')).toBeChecked()
    expect(within(row(dialog, 'private.naivl')).getByRole('checkbox')).not.toBeChecked()
    expect(within(row(dialog, 'private.naivl')).getByLabelText(/Password for/)).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Open 1 vault' })).toBeEnabled()

    await user.click(within(dialog).getByRole('button', { name: 'Rescan' }))
    await waitFor(() => expect(api.scanRemoteVaults).toHaveBeenCalledTimes(2))
    await scanned(dialog)
    // Merged by host and vault: nothing is listed twice.
    expect(within(dialog).getAllByText('archive.naivl')).toHaveLength(1)
  })

  it('explains an empty scan and offers the address field', async () => {
    const { user } = renderApp('/', { vault: splashVault([]) })
    const dialog = await openFromSplash(user)

    expect(await within(dialog).findByText('No vaults found')).toBeInTheDocument()
    expect(within(dialog).getByText(/same Wi-Fi/)).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Open vaults' })).toBeDisabled()
    expect(within(dialog).getByRole('button', { name: 'Enter address' })).toHaveAttribute(
      'aria-expanded',
      'false'
    )
  })

  it('keeps computer names, vault names and addresses visible in privacy mode', async () => {
    // Privacy mode only covers image content; vault identity is never hidden.
    setPrivacyMode(true)
    const { user } = renderApp('/', { vault: splashVault([DESK, DESK_PRIVATE]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)

    const groups = within(dialog)
      .getAllByRole('heading', { level: 3 })
      .map((heading) => heading.textContent)
    expect(groups).toEqual(['Desk-PC'])
    const archive = row(dialog, 'archive.naivl')
    expect(within(archive).getByText('archive.naivl')).not.toHaveAttribute('aria-hidden')
    expect(archive).toHaveTextContent('192.168.1.20:45823')
    expect(within(archive).getByRole('checkbox', { name: /archive\.naivl/ })).toBeChecked()
    expect(
      within(row(dialog, 'private.naivl')).getByLabelText('Password for private.naivl')
    ).toBeInTheDocument()
  })
})

describe('network vaults dialog: passwords', () => {
  it('keeps the field with an error on a wrong password, then accepts the right one', async () => {
    const { user, api } = renderApp('/', { vault: splashVault([DESK_PRIVATE]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    const entry = row(dialog, 'private.naivl')
    const password = within(entry).getByLabelText(/Password for/)

    await user.type(password, 'wrong{Enter}')
    expect(await within(entry).findByText('Wrong password')).toBeInTheDocument()
    expect(password).toHaveAttribute('aria-invalid', 'true')
    expect(password).toHaveAccessibleDescription('Wrong password')
    expect(password).toHaveFocus()
    expect(password).toHaveValue('wrong')
    expect(api.connectRemoteVault).not.toHaveBeenCalled()

    await user.clear(password)
    await user.type(password, 'hunter2')
    await user.click(within(entry).getByRole('button', { name: 'Check password' }))

    expect(await within(entry).findByText('Password correct')).toBeInTheDocument()
    expect(within(entry).queryByLabelText(/Password for/)).toBeNull()
    expect(within(entry).getByRole('checkbox')).toBeChecked()
    expect(api.verifyRemoteVault).toHaveBeenLastCalledWith({
      host: 'http://192.168.1.20:45823',
      vaultId: 'desk-private',
      password: 'hunter2'
    })
    // Verifying never opens anything.
    expect(api.connectRemoteVault).not.toHaveBeenCalled()
  })

  it('moves to the next password field after Enter, trying every announced address', async () => {
    const { user, api } = renderApp('/', { vault: splashVault([DESK_PRIVATE, LAPTOP_SECRET]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)

    await user.type(
      within(row(dialog, 'private.naivl')).getByLabelText(/Password for/),
      'hunter2{Enter}'
    )
    const next = within(row(dialog, 'secret.naivl')).getByLabelText(/Password for/)
    await waitFor(() => expect(next).toHaveFocus())

    await user.type(next, 'swordfish{Enter}')
    expect(
      await within(row(dialog, 'secret.naivl')).findByText('Password correct')
    ).toBeInTheDocument()
    // The VPN address did not answer, so the LAN one was tried next.
    expect(api.verifyRemoteVault).toHaveBeenCalledWith({
      host: 'http://10.8.0.2:45823',
      vaultId: 'laptop-secret',
      password: 'swordfish'
    })
    expect(api.verifyRemoteVault).toHaveBeenLastCalledWith({
      host: 'http://192.168.1.30:45823',
      vaultId: 'laptop-secret',
      password: 'swordfish'
    })
    await waitFor(() =>
      expect(within(dialog).getByRole('button', { name: 'Open 2 vaults' })).toHaveFocus()
    )
  })

  it('selecting a vault that needs a password focuses its password field', async () => {
    const { user } = renderApp('/', { vault: splashVault([DESK_PRIVATE]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    const entry = row(dialog, 'private.naivl')

    await user.click(within(entry).getByRole('checkbox'))

    expect(within(entry).getByLabelText(/Password for/)).toHaveFocus()
    // Selected but not ready until the password checks out.
    expect(within(dialog).getByRole('button', { name: 'Open vaults' })).toBeDisabled()
  })

  it('says when a vault cannot be reached and retries on request', async () => {
    const vault = splashVault([DESK_PRIVATE])
    vault.faults.failTimes('verifyRemoteVault', 1, { code: 'unreachable_host' })
    const { user } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    const entry = row(dialog, 'private.naivl')

    await user.type(within(entry).getByLabelText(/Password for/), 'hunter2{Enter}')
    expect(await within(entry).findByText(/Can't reach this vault/)).toBeInTheDocument()

    await user.click(within(entry).getByRole('button', { name: 'Retry' }))
    expect(await within(entry).findByText('Password correct')).toBeInTheDocument()
  })
})

describe('network vaults dialog: opening', () => {
  it('opens every selected vault in the background, then shows the first one', async () => {
    const { user, api, vault } = renderApp('/', { vault: splashVault([DESK, DESK_PRIVATE]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    await user.type(
      within(row(dialog, 'private.naivl')).getByLabelText(/Password for/),
      'hunter2{Enter}'
    )
    await within(row(dialog, 'private.naivl')).findByText('Password correct')

    await user.click(within(dialog).getByRole('button', { name: 'Open 2 vaults' }))

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(api.connectRemoteVault).toHaveBeenNthCalledWith(1, {
      host: 'http://192.168.1.20:45823',
      vaultId: 'desk-archive',
      activate: false,
      displayName: 'archive.naivl',
      computerName: 'Desk-PC'
    })
    expect(api.connectRemoteVault).toHaveBeenNthCalledWith(2, {
      host: 'http://192.168.1.20:45823',
      vaultId: 'desk-private',
      password: 'hunter2',
      activate: false,
      displayName: 'private.naivl',
      computerName: 'Desk-PC'
    })
    await waitFor(() => expect(shellMounted()).toBe(true))
    const [first, second] = vault.state.openSessions
    expect(vault.state.openSessions).toHaveLength(2)
    expect(vault.state.activeSessionId).toBe(first.id)
    expect(second.displayName).toBe('private.naivl')
    // The host is remembered by its computer name; the password never is.
    const recent = window.localStorage.getItem('naivault.recentRemoteClients') ?? ''
    expect(recent).toContain('Desk-PC')
    expect(recent).not.toContain('hunter2')
  })

  it('keeps the dialog open with the failed vault marked when one connect fails', async () => {
    const vault = splashVault([DESK, { ...DESK, vaultId: 'desk-b', fileName: 'b.naivl' }])
    vault.faults.failWhen('connectRemoteVault', (request) => request.vaultId === 'desk-b', {
      code: 'access_denied'
    })
    const { user, api } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)
    await scanned(dialog)

    await user.click(within(dialog).getByRole('button', { name: 'Open 2 vaults' }))

    const failed = row(dialog, 'b.naivl')
    expect(await within(failed).findByText(naivaultErrorMessages.access_denied)).toBeInTheDocument()
    expect(within(row(dialog, 'archive.naivl')).getByText('Opened')).toBeInTheDocument()
    expect(screen.getByRole('dialog', { name: 'Network vaults' })).toBeInTheDocument()

    // Retrying opens only the one that failed.
    vault.faults.clear()
    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(api.connectRemoteVault).toHaveBeenCalledTimes(3)
  })

  it('marks a vault that is already open and does not offer it again', async () => {
    const vault = createFakeVault({
      lan: [DESK, DESK_PRIVATE],
      vaults: [
        {
          vaultPath: 'http://192.168.1.20:45823',
          sessionId: 'remote-archive',
          source: 'remote',
          remoteVaultId: 'desk-archive',
          displayName: 'archive.naivl',
          open: true
        }
      ]
    })
    const { user } = renderApp('/items', { vault })
    await user.click(await screen.findByRole('button', { name: 'Switch vault' }))
    await user.click(await screen.findByRole('button', { name: 'Network vaults…' }))
    const dialog = await screen.findByRole('dialog', { name: 'Network vaults' })
    await scanned(dialog)

    const open = row(dialog, 'archive.naivl')
    expect(within(open).getByText('Already open')).toBeInTheDocument()
    expect(within(open).queryByRole('checkbox')).toBeNull()
    // The same host's other vault is a vault of its own.
    expect(within(row(dialog, 'private.naivl')).queryByText('Already open')).toBeNull()
    expect(within(dialog).getByRole('button', { name: 'Open vaults' })).toBeDisabled()
  })

  it('adds the vaults of a host entered by address', async () => {
    const { user, api } = renderApp('/', { vault: splashVault([]) })
    const dialog = await openFromSplash(user)
    await within(dialog).findByText('No vaults found')

    await user.click(within(dialog).getByRole('button', { name: 'Enter address' }))
    await user.type(within(dialog).getByLabelText('Server address'), '192.168.1.40:45823')
    await user.click(within(dialog).getByRole('button', { name: 'Add' }))

    const entry = await within(dialog)
      .findByText('remote.naivl')
      .then((label) => label.closest('li'))
    if (!entry) throw new Error('No row for remote.naivl')
    expect(entry).toHaveTextContent('192.168.1.40:45823')
    expect(within(entry).getByText('Added')).toBeInTheDocument()
    expect(within(entry).getByRole('checkbox')).toBeChecked()
    expect(api.connectRemoteVault).not.toHaveBeenCalled()

    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.listRemoteVaults).toHaveBeenCalledWith({ host: '192.168.1.40:45823' })
    expect(api.connectRemoteVault).toHaveBeenCalledWith({
      host: 'http://192.168.1.40:45823',
      vaultId: 'vault-manual',
      activate: false,
      displayName: 'remote.naivl',
      computerName: 'Server'
    })
  })

  it('lists every vault of an entered host, each asking for its own password', async () => {
    const lan: FakeLanVault[] = [
      { ...DESK_PRIVATE, addresses: ['http://192.168.1.50:45823'] },
      { ...DESK, addresses: ['http://192.168.1.50:45823'] }
    ]
    const vault = createFakeVault({ session: null, lan })
    vault.api.scanRemoteVaults.mockResolvedValueOnce([])
    const { user } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)
    await within(dialog).findByText('No vaults found')

    await user.click(within(dialog).getByRole('button', { name: 'Enter address' }))
    await user.type(within(dialog).getByLabelText('Server address'), 'http://192.168.1.50:45823')
    await user.click(within(dialog).getByRole('button', { name: 'Add' }))

    // Grouped under the host; the password vault's field takes focus.
    const password = await within(row(dialog, 'private.naivl')).findByLabelText(
      'Password for private.naivl'
    )
    await waitFor(() => expect(password).toHaveFocus())
    expect(within(row(dialog, 'archive.naivl')).getByRole('checkbox')).toBeChecked()
    expect(
      within(dialog)
        .getAllByRole('heading', { level: 3 })
        .map((heading) => heading.textContent)
    ).toEqual(['Desk-PC'])

    await user.type(password, 'hunter2{Enter}')
    expect(
      await within(row(dialog, 'private.naivl')).findByText('Password correct')
    ).toBeInTheDocument()

    // Adding the host again lists nothing twice.
    await user.type(within(dialog).getByLabelText('Server address'), '192.168.1.50:45823')
    await user.click(within(dialog).getByRole('button', { name: 'Add' }))
    await waitFor(() => expect(within(dialog).getAllByText('private.naivl')).toHaveLength(1))
  })
})

describe('network vaults dialog: pairing', () => {
  it('asks for the pairing code when a vault needs it and opens the vault with it', async () => {
    const { user, api, vault } = renderApp('/', { vault: splashVault([DESK_SHARED]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    // A scan cannot tell that pairing is on: the vault looks ready.
    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))

    const entry = row(dialog, 'shared.naivl')
    const code = await within(entry).findByLabelText('Pairing code for shared.naivl')
    expect(code).toHaveFocus()
    expect(code).toHaveAccessibleDescription(/Enter the 6-digit code shown on the host/)
    expect(screen.getByRole('dialog', { name: 'Network vaults' })).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Open vaults' })).toBeDisabled()

    // Only digits count, and the check waits for all six.
    await user.type(code, '1a2b3')
    expect(code).toHaveValue('123')
    expect(within(entry).getByRole('button', { name: 'Pair and open' })).toBeDisabled()
    await user.type(code, '456{Enter}')

    expect(await within(entry).findByText(/Wrong code/)).toBeInTheDocument()
    expect(code).toHaveAccessibleDescription(/enter the one the host shows now/)
    expect(code).toHaveAttribute('aria-invalid', 'true')
    expect(code).toHaveFocus()
    expect(api.connectRemoteVault).toHaveBeenLastCalledWith({
      host: 'http://192.168.1.20:45823',
      vaultId: 'desk-shared',
      activate: false,
      pairingCode: '123456',
      displayName: 'shared.naivl',
      computerName: 'Desk-PC'
    })

    // The right code pairs this device and opens the vault in one step.
    await user.clear(code)
    await user.type(code, '246810{Enter}')
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(vault.pairing.pairedLanVaults).toEqual(['desk-shared'])
    expect(api.verifyRemoteVault).not.toHaveBeenCalled()
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(window.localStorage.getItem('naivault.recentRemoteClients') ?? '').not.toContain(
      '246810'
    )
  })

  it('stays open after pairing while another picked vault still needs its password', async () => {
    const { user } = renderApp('/', { vault: splashVault([DESK_SHARED, DESK_PRIVATE]) })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))
    const shared = row(dialog, 'shared.naivl')
    const code = await within(shared).findByLabelText('Pairing code for shared.naivl')
    await user.click(within(row(dialog, 'private.naivl')).getByRole('checkbox'))

    await user.type(code, '246810{Enter}')

    const password = within(row(dialog, 'private.naivl')).getByLabelText(
      'Password for private.naivl'
    )
    await waitFor(() => expect(password).toHaveFocus())
    expect(screen.getByRole('dialog', { name: 'Network vaults' })).toBeInTheDocument()
    expect(within(shared).queryByLabelText(/Pairing code/)).toBeNull()
  })

  it('does not ask again once this device has paired', async () => {
    const { user, api } = renderApp('/', {
      vault: splashVault([{ ...DESK_SHARED, paired: true }])
    })
    const dialog = await openFromSplash(user)
    await scanned(dialog)

    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))

    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
    expect(api.verifyRemoteVault).not.toHaveBeenCalled()
    expect(api.connectRemoteVault).toHaveBeenCalledTimes(1)
  })

  it('asks the user to wait after too many wrong codes', async () => {
    const vault = splashVault([DESK_SHARED])
    const { user } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)
    await scanned(dialog)
    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))
    const entry = row(dialog, 'shared.naivl')
    const code = await within(entry).findByLabelText(/Pairing code for/)
    vault.faults.failTimes('connectRemoteVault', 1, { code: 'rate_limited' })

    await user.type(code, '246810{Enter}')
    expect(
      await within(entry).findByText('Too many tries. Wait a moment, then try again.')
    ).toBeInTheDocument()
    expect(code).toHaveValue('246810')

    await user.click(within(entry).getByRole('button', { name: 'Pair and open' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  })

  it('pairs a vault of a host entered by address', async () => {
    const lan: FakeLanVault = { ...DESK_SHARED, addresses: ['http://192.168.1.60:45823'] }
    const vault = createFakeVault({ session: null, lan: [lan] })
    vault.api.scanRemoteVaults.mockResolvedValueOnce([])
    const { user, api } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)
    await within(dialog).findByText('No vaults found')

    await user.click(within(dialog).getByRole('button', { name: 'Enter address' }))
    await user.type(within(dialog).getByLabelText('Server address'), '192.168.1.60:45823')
    await user.click(within(dialog).getByRole('button', { name: 'Add' }))
    await within(dialog).findByText('shared.naivl')
    // Like a scanned vault, it asks for the code once opening finds out pairing is on.
    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))

    const code = await within(row(dialog, 'shared.naivl')).findByLabelText(
      'Pairing code for shared.naivl'
    )
    await waitFor(() => expect(code).toHaveFocus())
    await user.type(code, '246810{Enter}')
    await waitFor(() => expect(shellMounted()).toBe(true))
    expect(api.connectRemoteVault).toHaveBeenLastCalledWith({
      host: 'http://192.168.1.60:45823',
      vaultId: 'desk-shared',
      activate: false,
      pairingCode: '246810',
      displayName: 'shared.naivl',
      computerName: 'Desk-PC'
    })
  })

  it('tells the user when a paired vault cannot be opened for another reason', async () => {
    const vault = splashVault([{ ...DESK_SHARED, paired: true }])
    vault.faults.failTimes('connectRemoteVault', 1, { code: 'rate_limited' })
    const { user } = renderApp('/', { vault })
    const dialog = await openFromSplash(user)
    await scanned(dialog)

    await user.click(within(dialog).getByRole('button', { name: 'Open 1 vault' }))

    expect(
      await within(row(dialog, 'shared.naivl')).findByText(naivaultErrorMessages.rate_limited)
    ).toBeInTheDocument()
    expect(within(row(dialog, 'shared.naivl')).queryByLabelText(/Pairing code/)).toBeNull()
  })
})
