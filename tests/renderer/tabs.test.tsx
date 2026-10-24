/* @vitest-environment jsdom */
import { createFakeVault, dummyImages, findGrid, renderApp } from './harness'
import { act, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { runShellCommand } from '../../src/renderer/src/routes/tabs/shell-commands'

const MAIN = 'session-1'
const IDEAS = 'session-2'

function tabStrip(): HTMLElement {
  return screen.getByRole('tablist', { name: 'Open tabs' })
}

function tabLabels(): string[] {
  return within(tabStrip())
    .getAllByRole('tab')
    .map((tab) => tab.textContent ?? '')
}

function selectedTab(): HTMLElement {
  return within(tabStrip()).getByRole('tab', { selected: true })
}

function rail(): HTMLElement {
  return screen.getByRole('navigation', { name: 'Sections' })
}

/** Tiles in the showing tab; hidden tabs keep their own grids mounted. */
function tileIds(): string[] {
  const panel = screen.getByRole('tabpanel')
  return within(panel)
    .queryAllByRole('gridcell')
    .map((cell) => cell.dataset.imageId ?? '')
}

function searchBox(): HTMLElement {
  return within(screen.getByRole('tabpanel')).getByRole('textbox', { name: 'Search captions' })
}

function webviews(): HTMLElement[] {
  return Array.from(document.querySelectorAll('webview'))
}

function command(name: Parameters<typeof runShellCommand>[0]): void {
  act(() => runShellCommand(name))
}

describe('shell tabs', () => {
  it('opens a tab beside the current one and keeps each tab as it was left', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(3) } })
    await findGrid()
    expect(tabLabels()).toEqual(['All Items'])
    // A lone tab cannot close: the shell always shows a page.
    expect(within(tabStrip()).queryByRole('button', { name: /^Close/ })).toBeNull()

    await user.type(searchBox(), 'Prompt 1')
    await waitFor(() => expect(tileIds()).toEqual(['image-1']))

    await user.click(screen.getByRole('button', { name: 'New tab' }))
    expect(tabLabels()).toEqual(['All Items', 'All Items'])
    expect(selectedTab()).toBe(within(tabStrip()).getAllByRole('tab')[1])
    // The new tab filters the vault through its own view.
    expect(await findGrid()).toBeInTheDocument()
    await waitFor(() => expect(tileIds()).toEqual(['image-0', 'image-1', 'image-2']))
    expect(searchBox()).toHaveValue('')

    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))
    expect(tabLabels()).toEqual(['All Items', 'All Tags'])

    await user.click(within(tabStrip()).getAllByRole('tab')[0])
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    expect(searchBox()).toHaveValue('Prompt 1')
    expect(tileIds()).toEqual(['image-1'])
  })

  it('gives every tab its own back and forward history', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()
    const history = screen.getByRole('group', { name: 'History' })
    const back = within(history).getByRole('button', { name: 'Back' })
    const forward = within(history).getByRole('button', { name: 'Forward' })

    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    await waitFor(() => expect(back).toBeEnabled())

    command('new-tab')
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    expect(back).toBeDisabled()
    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    await user.click(back)
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    expect(forward).toBeEnabled()

    await user.click(within(tabStrip()).getAllByRole('tab')[0])
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))
    expect(forward).toBeDisabled()
    command('back')
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    command('forward')
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))
  })

  it('closes tabs, shows the neighbour, and reopens the last one closed', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()
    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    await waitFor(() => expect(tabLabels()).toEqual(['All Items', 'All Tags', 'Vault Settings']))

    await user.click(within(tabStrip()).getAllByRole('tab')[1])
    await user.click(within(tabStrip()).getByRole('button', { name: 'Close All Tags' }))
    expect(tabLabels()).toEqual(['All Items', 'Vault Settings'])
    expect(selectedTab()).toHaveTextContent('Vault Settings')
    await waitFor(() => expect(window.location.hash).toBe('#/settings'))

    command('close-tab')
    expect(tabLabels()).toEqual(['All Items'])
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    command('close-tab')
    expect(tabLabels()).toEqual(['All Items'])

    command('reopen-closed-tab')
    expect(tabLabels()).toEqual(['All Items', 'Vault Settings'])
    command('reopen-closed-tab')
    expect(tabLabels()).toEqual(['All Items', 'All Tags', 'Vault Settings'])
    expect(selectedTab()).toHaveTextContent('All Tags')
    // The reopened tab brings its history back too.
    command('back')
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
  })

  it('cycles through tabs and wraps around', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()
    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))

    command('next-tab')
    expect(selectedTab()).toHaveTextContent('All Items')
    command('previous-tab')
    expect(selectedTab()).toHaveTextContent('All Tags')

    within(tabStrip()).getAllByRole('tab')[1].focus()
    await user.keyboard('{ArrowLeft}')
    expect(selectedTab()).toHaveTextContent('All Items')
    expect(selectedTab()).toHaveFocus()
  })

  it('opens a ⌘/Ctrl-clicked or middle-clicked link in a background tab', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()

    await user.keyboard('{Control>}')
    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    await user.keyboard('{/Control}')
    expect(tabLabels()).toEqual(['All Items', 'All Tags'])
    expect(selectedTab()).toHaveTextContent('All Items')
    expect(window.location.hash).toBe('#/items')

    await user.pointer({
      keys: '[MouseMiddle]',
      target: within(rail()).getByRole('link', { name: 'Vault Settings' })
    })
    expect(tabLabels()).toEqual(['All Items', 'Vault Settings', 'All Tags'])
    expect(selectedTab()).toHaveTextContent('All Items')
  })

  it('runs a NovelAI session per tab and drops its webview when the tab closes', async () => {
    const { user } = renderApp('/novelai')
    await waitFor(() => expect(webviews()).toHaveLength(1))
    const first = webviews()[0]

    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'NovelAI' }))
    await waitFor(() => expect(webviews()).toHaveLength(2))
    const second = webviews().find((webview) => webview !== first)
    expect(second?.closest('[data-novelai-page]')).not.toHaveAttribute('inert')
    expect(first.closest('[data-novelai-page]')).toHaveAttribute('inert')

    await user.click(within(tabStrip()).getAllByRole('tab')[0])
    expect(first.closest('[data-novelai-page]')).not.toHaveAttribute('inert')
    expect(webviews()).toContain(second)

    command('next-tab')
    command('close-tab')
    expect(webviews()).toEqual([first])
  })

  it('keeps every tab on its own page in each vault', async () => {
    const vault = createFakeVault({
      images: dummyImages(2),
      vaults: [
        {
          vaultPath: '/vaults/ideas.naivl',
          sessionId: IDEAS,
          displayName: 'Ideas',
          images: dummyImages(1, () => ({ imageId: 'idea-0' })),
          open: true
        }
      ]
    })
    const { user } = renderApp('/items', { vault })
    await findGrid()
    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    await waitFor(() => expect(tabLabels()).toEqual(['All Tags', 'Vault Settings']))

    within(rail()).getByRole('link', { name: 'Library' }).focus()
    await user.keyboard('{Control>}2{/Control}')
    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))
    // First visit: each tab keeps its section.
    expect(tabLabels()).toEqual(['All Tags', 'Vault Settings'])
    await user.click(within(rail()).getByRole('link', { name: 'Library' }))
    await waitFor(() => expect(tabLabels()).toEqual(['All Tags', 'All Items']))

    await user.keyboard('{Control>}1{/Control}')
    await waitFor(() => expect(vault.state.activeSessionId).toBe(MAIN))
    expect(tabLabels()).toEqual(['All Tags', 'Vault Settings'])
    await waitFor(() => expect(window.location.hash).toBe('#/settings'))

    await user.keyboard('{Control>}2{/Control}')
    await waitFor(() => expect(vault.state.activeSessionId).toBe(IDEAS))
    expect(tabLabels()).toEqual(['All Tags', 'All Items'])
  })

  it('snaps two tabs side by side and keeps the pair for when either shows again', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(2) } })
    await findGrid()
    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    command('new-tab')
    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    await waitFor(() => expect(tabLabels()).toEqual(['All Items', 'All Tags', 'Vault Settings']))

    // From the active tab: All Tags (used before it) opens on the left.
    await user.pointer({ keys: '[MouseRight]', target: selectedTab() })
    await user.click(await screen.findByRole('menuitem', { name: 'Split Left' }))
    expect(tabLabels()).toEqual(['All Items', 'All Tags', 'Vault Settings'])
    expect(screen.getAllByRole('tabpanel').map((panel) => panel.dataset.placement)).toEqual([
      'left',
      'right'
    ])
    expect(selectedTab()).toHaveTextContent('Vault Settings')

    // Working in the other pane focuses it.
    const [left] = screen.getAllByRole('tabpanel')
    await user.click(left)
    expect(selectedTab()).toHaveTextContent('All Tags')
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))

    await user.click(within(tabStrip()).getByRole('tab', { name: /All Items/ }))
    expect(screen.getAllByRole('tabpanel')).toHaveLength(1)
    await user.click(within(tabStrip()).getByRole('tab', { name: /Vault Settings/ }))
    expect(screen.getAllByRole('tabpanel')).toHaveLength(2)

    command('toggle-split')
    expect(screen.getAllByRole('tabpanel')).toHaveLength(1)
    expect(selectedTab()).toHaveTextContent('Vault Settings')
  })
})
