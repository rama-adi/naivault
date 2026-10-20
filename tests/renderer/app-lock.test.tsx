/* @vitest-environment jsdom */
import {
  createFakeVault,
  dummyImages,
  findGrid,
  renderApp,
  shellMounted,
  type RenderedApp
} from './harness'
import { screen, waitFor, within } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { clearAppLock } from '../../src/renderer/src/stores/app-lock'

beforeEach(() => {
  clearAppLock()
})

async function lockWith(user: RenderedApp['user'], passcode: string): Promise<void> {
  await user.click(await screen.findByRole('button', { name: 'Vault switcher' }))
  const menu = await screen.findByRole('dialog', { name: 'Open vaults' })
  await user.click(within(menu).getByRole('button', { name: 'Lock app…' }))
  const dialog = await screen.findByRole('dialog', { name: 'Lock the app' })
  await user.type(within(dialog).getByLabelText('Passcode'), passcode)
  await user.type(within(dialog).getByLabelText('Confirm passcode'), passcode)
  await user.click(within(dialog).getByRole('button', { name: 'Lock app' }))
  await screen.findByRole('heading', { name: 'NaiVault is locked' })
}

describe('app lock', () => {
  it('hides the app behind a passcode without closing the vault', async () => {
    const { user, api } = renderApp('/items', { seed: { images: dummyImages(2) } })
    await findGrid()
    await lockWith(user, 'hunter2')

    // Still mounted underneath, but out of reach.
    expect(shellMounted()).toBe(true)
    expect(document.querySelector('nav[aria-label="Sections"]')?.closest('[inert]')).not.toBeNull()
    expect(api.closeVault).not.toHaveBeenCalled()
    expect(api.closeAllVaults).not.toHaveBeenCalled()
    expect(screen.getByLabelText('Passcode')).toHaveFocus()

    await user.type(screen.getByLabelText('Passcode'), 'wrong')
    await user.click(screen.getByRole('button', { name: 'Unlock' }))
    expect(await screen.findByText('That passcode is not right.')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'NaiVault is locked' })).toBeInTheDocument()

    await user.clear(screen.getByLabelText('Passcode'))
    await user.type(screen.getByLabelText('Passcode'), 'hunter2{Enter}')
    await waitFor(() =>
      expect(screen.queryByRole('heading', { name: 'NaiVault is locked' })).toBeNull()
    )
    expect(document.querySelector('nav[aria-label="Sections"]')?.closest('[inert]')).toBeNull()
    expect(await findGrid()).toBeInTheDocument()
  })

  it('checks the new passcode before locking', async () => {
    const { user } = renderApp('/items')
    await screen.findByRole('navigation', { name: 'Sections' })
    await user.click(screen.getByRole('button', { name: 'Vault switcher' }))
    await user.click(await screen.findByRole('button', { name: 'Lock app…' }))
    const dialog = await screen.findByRole('dialog', { name: 'Lock the app' })

    await user.type(within(dialog).getByLabelText('Passcode'), 'abc')
    await user.click(within(dialog).getByRole('button', { name: 'Lock app' }))
    expect(await within(dialog).findByText('Use at least 4 characters.')).toBeInTheDocument()

    await user.type(within(dialog).getByLabelText('Passcode'), 'd')
    await user.type(within(dialog).getByLabelText('Confirm passcode'), 'abce')
    await user.click(within(dialog).getByRole('button', { name: 'Lock app' }))
    expect(await within(dialog).findByText('The passcodes do not match.')).toBeInTheDocument()
    expect(screen.queryByRole('heading', { name: 'NaiVault is locked' })).toBeNull()
  })

  it('ignores app shortcuts while locked', async () => {
    const { user } = renderApp('/items')
    await screen.findByRole('navigation', { name: 'Sections' })
    const toggle = screen.getByRole('button', { name: 'Hide sidebar' })
    await lockWith(user, 'hunter2')

    await user.keyboard('{Control>}b{/Control}')
    await user.click(screen.getByRole('heading', { name: 'NaiVault is locked' }))
    await user.keyboard('{Control>}b{/Control}')
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
  })

  it('without the passcode, unlocks only by closing every vault', async () => {
    const vault = createFakeVault({
      vaults: [{ vaultPath: '/vaults/ideas.naivl', sessionId: 'session-2', open: true }]
    })
    const { user, api } = renderApp('/items', { vault })
    await lockWith(user, 'hunter2')

    await user.click(screen.getByRole('button', { name: 'Forgot the passcode?' }))
    expect(screen.getByText(/closing all 2 open vaults/)).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Close vaults and unlock' }))

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(api.closeAllVaults).toHaveBeenCalledTimes(1)
    expect(screen.queryByRole('heading', { name: 'NaiVault is locked' })).toBeNull()
  })
})
