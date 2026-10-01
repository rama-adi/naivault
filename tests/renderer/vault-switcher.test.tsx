/* @vitest-environment jsdom */
import {
  createFakeVault,
  dummyImages,
  findGrid,
  renderApp,
  shellMounted,
  tileIds,
  type FakeVault,
  type FakeVaultSeed,
  type RenderedApp
} from './harness'
import { fireEvent, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { setPrivacyMode } from '../../src/renderer/src/stores/privacy-mode'

const MAIN = 'session-1'
const IDEAS = 'session-2'
const HOSTED = 'hosted-1'

function twoVaults(overrides: FakeVaultSeed = {}): FakeVault {
  return createFakeVault({
    images: dummyImages(3),
    vaults: [
      {
        vaultPath: '/vaults/ideas.naivl',
        sessionId: IDEAS,
        displayName: 'Ideas',
        images: dummyImages(2, (index) => ({ imageId: `idea-${index}` })),
        open: true
      }
    ],
    ...overrides
  })
}

function switcher(): HTMLElement {
  return screen.getByRole('button', { name: 'Switch vault' })
}

async function openSwitcher(user: RenderedApp['user']): Promise<HTMLElement> {
  await user.click(await screen.findByRole('button', { name: 'Switch vault' }))
  return screen.findByRole('dialog', { name: 'Open vaults' })
}

function rows(menu: HTMLElement): HTMLElement[] {
  const list = within(menu).getByRole('list', { name: 'Open vaults' })
  return within(list).getAllByRole('listitem')
}

function rail(): HTMLElement {
  return screen.getByRole('navigation', { name: 'Sections' })
}

function webviews(): HTMLElement[] {
  return Array.from(document.querySelectorAll<HTMLElement>('webview'))
}

describe('vault switcher', () => {
  it('shows the active vault on the card and lists every open vault', async () => {
    const { user } = renderApp('/items', { vault: twoVaults() })
    await findGrid()

    expect(switcher()).toHaveTextContent('main.naivl')
    expect(switcher()).toHaveTextContent('Unlocked · Local')
    expect(switcher()).toHaveTextContent('+1 open')

    const menu = await openSwitcher(user)
    const [main, ideas] = rows(menu)
    expect(rows(menu)).toHaveLength(2)
    expect(within(main).getAllByRole('button')[0]).toHaveAttribute('aria-current', 'true')
    expect(main).toHaveTextContent('main.naivl')
    expect(ideas).toHaveTextContent('Ideas')
    expect(ideas).toHaveTextContent('vaults')
    // The active vault's row starts focused.
    expect(within(main).getAllByRole('button')[0]).toHaveFocus()
  })

  it('switches to a vault picked from the list', async () => {
    const { user, vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    const menu = await openSwitcher(user)

    await user.click(within(rows(menu)[1]).getAllByRole('button')[0])

    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))
    await waitFor(() => expect(tileIds()).toEqual(['idea-0', 'idea-1']))
    expect(screen.queryByRole('dialog', { name: 'Open vaults' })).toBeNull()
    expect(switcher()).toHaveTextContent('Ideas')
  })

  it('locks one vault from its row without switching to it', async () => {
    const { user, api, vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    const menu = await openSwitcher(user)

    await user.click(within(menu).getByRole('button', { name: 'Lock Ideas' }))

    await waitFor(() => expect(vault.state.openSessions.map(({ id }) => id)).toEqual([MAIN]))
    expect(api.closeVault).toHaveBeenCalledWith({ sessionId: IDEAS })
    expect(api.setActiveVault).not.toHaveBeenCalled()
    expect(vault.state.activeSessionId).toBe(MAIN)
    expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2'])
    await waitFor(() => expect(switcher()).not.toHaveTextContent('+1 open'))
  })

  it('switches with ⌘2 and steps with ⌘⇧[ ], but not while typing', async () => {
    const { user, vault } = renderApp('/items', { vault: twoVaults() })
    await findGrid()

    await user.keyboard('{Meta>}2{/Meta}')
    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))

    await user.keyboard('{Control>}{Shift>}[BracketLeft]{/Shift}{/Control}')
    await waitFor(() => expect(vault.state.activeSessionId).toBe(MAIN))

    const field = document.createElement('input')
    document.body.append(field)
    fireEvent.keyDown(field, { key: '2', code: 'Digit2', metaKey: true })
    expect(vault.state.activeSessionId).toBe(MAIN)
    field.remove()
  })

  it('shows a locked hosted vault in the list and unlocks it with its password', async () => {
    const vault = twoVaults({
      vaultPassword: 'hunter2',
      vaults: [
        {
          vaultPath: '/vaults/hosted.naivl',
          sessionId: HOSTED,
          displayName: 'Hosted',
          locked: true
        }
      ]
    })
    const { user, api } = renderApp('/items', { vault })
    await findGrid()
    const menu = await openSwitcher(user)
    const hosted = rows(menu)[1]
    expect(hosted).toHaveTextContent('Locked · Hosted')

    await user.click(within(hosted).getAllByRole('button')[0])
    const dialog = await screen.findByRole('dialog', { name: 'Unlock Hosted' })
    await user.click(within(dialog).getByRole('button', { name: 'Unlock' }))
    expect(
      await within(dialog).findByText(
        'This vault is password protected. Enter its password to unlock it.'
      )
    ).toBeInTheDocument()
    const password = within(dialog).getByLabelText('Vault password (optional)')
    expect(password).toHaveFocus()

    await user.type(password, 'hunter2')
    await user.click(within(dialog).getByRole('button', { name: 'Unlock' }))

    await waitFor(() => expect(vault.state.activeSessionId).toBe(HOSTED))
    expect(api.unlockVaultServer).toHaveBeenLastCalledWith({
      sessionId: HOSTED,
      password: 'hunter2'
    })
    expect(api.setActiveVault).not.toHaveBeenCalled()
  })

  it('locks every vault after confirming "Lock all"', async () => {
    const { user, api } = renderApp('/items', { vault: twoVaults() })
    await findGrid()
    const menu = await openSwitcher(user)

    await user.click(within(menu).getByRole('button', { name: 'Lock all' }))
    const confirm = await screen.findByRole('alertdialog', { name: 'Lock all 2 vaults?' })
    await user.click(within(confirm).getByRole('button', { name: 'Lock all' }))

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(api.closeAllVaults).toHaveBeenCalledTimes(1)
  })

  it('keeps vault names and locations visible in privacy mode', async () => {
    // Privacy mode only covers image content; vault identity is never hidden.
    setPrivacyMode(true)
    const { user } = renderApp('/items', { vault: twoVaults() })
    await findGrid()

    expect(switcher()).toHaveTextContent('main.naivl')
    expect(within(switcher()).getByText('main.naivl')).not.toHaveAttribute('aria-hidden')
    const menu = await openSwitcher(user)
    const [main, ideas] = rows(menu)
    expect(main).toHaveTextContent('main.naivl')
    expect(ideas).toHaveTextContent('Ideas')
    expect(ideas).toHaveTextContent('vaults')
    expect(within(menu).getByRole('button', { name: 'Lock Ideas' })).toBeInTheDocument()
    expect(within(menu).queryByRole('button', { name: /vault 2/i })).toBeNull()
  })
})

describe('vault switcher: on the NovelAI page', () => {
  it('switches from the rail tile while the webview stays warm', async () => {
    const { user, vault } = renderApp('/novelai', { vault: twoVaults() })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const warm = webviews()[0]
    // The sidebar card is hidden on this page; the rail tile is the way in.
    const tile = within(rail()).getByRole('button', { name: 'Vault switcher' })
    expect(tile).toHaveTextContent('2')

    await user.click(tile)
    const menu = await screen.findByRole('dialog', { name: 'Open vaults' })
    await user.click(within(rows(menu)[1]).getAllByRole('button')[0])

    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))
    expect(window.location.hash).toBe('#/novelai')
    expect(webviews()).toEqual([warm])
    expect(screen.queryByRole('dialog', { name: 'Open vaults' })).toBeNull()

    // With focus on the chrome around the webview, the shortcut works too.
    within(rail()).getByRole('link', { name: 'NovelAI' }).focus()
    await user.keyboard('{Meta>}1{/Meta}')
    await waitFor(() => expect(vault.state.activeSessionId).toBe(MAIN))
    expect(webviews()).toEqual([warm])
  })
})

describe('vault switcher: lock from the rail', () => {
  it('names the vault and offers "Lock all" while others are open', async () => {
    const { user, api } = renderApp('/items', { vault: twoVaults() })
    await findGrid()

    await user.click(within(rail()).getByRole('button', { name: 'Lock vault' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock main.naivl?' })
    expect(dialog).toHaveTextContent('Your other open vault stays open.')
    await user.click(within(dialog).getByRole('button', { name: 'Lock all' }))

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(api.closeAllVaults).toHaveBeenCalledTimes(1)
    expect(api.closeVault).not.toHaveBeenCalled()
  })

  it('keeps the single-vault copy with no "Lock all" when only one vault is open', async () => {
    const { user } = renderApp('/items', { vault: createFakeVault({ images: dummyImages(1) }) })
    await findGrid()

    await user.click(within(rail()).getByRole('button', { name: 'Lock vault' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock this vault?' })
    expect(dialog).toHaveTextContent('returns to the splash screen')
    expect(within(dialog).queryByRole('button', { name: 'Lock all' })).toBeNull()
  })
})

describe('vault switcher: add a vault', () => {
  it('opens another vault from inside the shell, keeping the shell and NovelAI mounted', async () => {
    const vault = twoVaults({
      vaults: [
        {
          vaultPath: '/vaults/ideas.naivl',
          sessionId: IDEAS,
          displayName: 'Ideas',
          images: dummyImages(2, (index) => ({ imageId: `idea-${index}` }))
        }
      ]
    })
    const { user, api } = renderApp('/novelai', { vault })
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const warm = webviews()[0]
    await user.click(within(rail()).getByRole('link', { name: 'Library' }))
    await findGrid()
    const shell = document.querySelector('nav[aria-label="Sections"]')

    const menu = await openSwitcher(user)
    await user.click(within(menu).getByRole('button', { name: 'Open or create vault…' }))
    const add = await screen.findByRole('dialog', { name: 'Add a vault' })
    await user.click(within(add).getByRole('button', { name: /Open existing vault/ }))
    const open = await screen.findByRole('dialog', { name: 'Open Vault' })
    const path = within(open).getByLabelText('Vault file path')
    await user.clear(path)
    await user.type(path, '/vaults/ideas.naivl')
    await user.click(within(open).getByRole('button', { name: 'Unlock Vault' }))

    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))
    expect(api.openVault).toHaveBeenCalledWith({
      vaultPath: '/vaults/ideas.naivl',
      password: undefined
    })
    await waitFor(() => expect(tileIds()).toEqual(['idea-0', 'idea-1']))
    expect(shellMounted()).toBe(true)
    expect(document.querySelector('nav[aria-label="Sections"]')).toBe(shell)
    expect(webviews()).toEqual([warm])
    expect(vault.state.openSessions.map(({ id }) => id)).toEqual([MAIN, IDEAS])
  })

  it('marks recent vaults that are already open and switches to them', async () => {
    window.localStorage.setItem(
      'naivault.recentVaults',
      JSON.stringify([
        { vaultPath: '/vaults/ideas.naivl', lockMode: 'open', openedAt: '' },
        { vaultPath: '/vaults/other.naivl', lockMode: 'open', openedAt: '' }
      ])
    )
    const vault = twoVaults()
    const { user, api } = renderApp('/items', { vault })
    await findGrid()
    // Checking which recent files still exist is not what this test is about.
    api.checkVaultPathsExist.mockImplementation(async ({ vaultPaths }) => ({
      existing: vaultPaths
    }))

    const menu = await openSwitcher(user)
    await user.click(within(menu).getByRole('button', { name: 'Open or create vault…' }))
    const add = await screen.findByRole('dialog', { name: 'Add a vault' })
    const ideas = within(add).getByRole('button', { name: /ideas\.naivl/ })
    expect(ideas).toHaveTextContent('Open')
    expect(within(add).getByRole('button', { name: /other\.naivl/ })).not.toHaveTextContent(/Open$/)

    await user.click(ideas)
    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))
    expect(api.openVault).not.toHaveBeenCalled()
    expect(screen.queryByRole('dialog', { name: 'Add a vault' })).toBeNull()
  })
})
