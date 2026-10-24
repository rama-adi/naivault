/* @vitest-environment jsdom */
import {
  activeSession,
  createFakeVault,
  dummyImages,
  findGrid,
  renderApp,
  shellMounted
} from './harness'
import { cleanup, screen, waitFor, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { naivaultErrorMessages } from '../../src/shared'

const categories = [
  { id: 'favorites', title: 'Favorites' },
  { id: 'landscapes', title: 'Landscapes' }
]

function rail(): HTMLElement {
  return screen.getByRole('navigation', { name: 'Sections' })
}

function detailSidebar(): HTMLElement {
  return screen.getByRole('complementary', { name: 'Page navigation' })
}

function findDetailSidebar(): Promise<HTMLElement> {
  return screen.findByRole('complementary', { name: 'Page navigation' })
}

/** The page title as assistive tech sees it; empty when no visible title is shown. */
function pageTitle(): string {
  const visible = screen
    .queryAllByTestId('page-title')
    .filter((node) => !node.closest('[aria-hidden="true"]'))
  return visible.map((node) => node.textContent).join(' | ')
}

describe('shell route guards', () => {
  it('sends a locked user from a vault route to the splash', async () => {
    renderApp('/items', { seed: { session: null } })

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    await waitFor(() => expect(window.location.hash).toBe('#/'))
    expect(screen.queryByRole('navigation', { name: 'Sections' })).not.toBeInTheDocument()
  })

  it('sends an unlocked user from the splash into the library', async () => {
    renderApp('/')

    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    expect(await screen.findByRole('navigation', { name: 'Sections' })).toBeInTheDocument()
  })

  it('falls back to the splash when restoring the session fails', async () => {
    const vault = createFakeVault()
    vault.faults.fail('listOpenVaults', { code: 'native_failure' })
    renderApp('/items', { vault })

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
  })
})

describe('shell navigation', () => {
  it('reaches every section from the rail and titles each page', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(2), categories } })
    await screen.findByRole('navigation', { name: 'Sections' })
    expect(within(rail()).getByRole('button', { name: 'Lock vault' })).toBeInTheDocument()

    const sections: Array<[string, string, string]> = [
      ['All Tags', '#/tags', 'All Tags'],
      ['Manage Categories', '#/categories', 'Manage Categories'],
      // Bulk Ingest is a full-width page: no detail sidebar, so no visible page title.
      ['Bulk Ingest', '#/bulk-ingest', ''],
      ['Vault Settings', '#/settings', 'Vault Settings'],
      ['Library', '#/items', 'All Items']
    ]
    for (const [label, hash, title] of sections) {
      const link = within(rail()).getByRole('link', { name: label })
      await user.click(link)
      await waitFor(() => expect(window.location.hash).toBe(hash))
      expect(pageTitle()).toBe(title)
      expect(link).toHaveAttribute('aria-current', 'page')
    }
  })

  it('goes back and forward through visited pages from the tab bar', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(2), categories } })
    await screen.findByRole('navigation', { name: 'Sections' })
    const back = screen.getByRole('button', { name: 'Back' })
    const forward = screen.getByRole('button', { name: 'Forward' })
    expect(back).toBeDisabled()
    expect(forward).toBeDisabled()

    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    await waitFor(() => expect(window.location.hash).toBe('#/settings'))
    expect(back).toBeEnabled()
    expect(forward).toBeDisabled()

    await user.click(back)
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))
    await user.click(back)
    await waitFor(() => expect(window.location.hash).toBe('#/items'))
    expect(back).toBeDisabled()
    expect(forward).toBeEnabled()

    await user.click(forward)
    await waitFor(() => expect(window.location.hash).toBe('#/tags'))
    // A new page drops the forward entries.
    await user.click(within(rail()).getByRole('link', { name: 'Manage Categories' }))
    await waitFor(() => expect(window.location.hash).toBe('#/categories'))
    expect(forward).toBeDisabled()
    expect(back).toBeEnabled()
  })

  it('shows page-specific navigation in the detail sidebar and restores the library after', async () => {
    const { user } = renderApp('/items', {
      seed: {
        images: dummyImages(2, (index) => ({
          captions: [{ type: 'generic', text: `tag-${index}` }]
        })),
        categories
      }
    })
    const library = await within(await findDetailSidebar()).findByRole('link', {
      name: 'Favorites'
    })
    expect(within(detailSidebar()).getByRole('link', { name: 'All Items' })).toBeInTheDocument()
    expect(within(detailSidebar()).getByRole('link', { name: 'Uncategorized' })).toBeInTheDocument()
    expect(library).toHaveAttribute('href', '#/categories/favorites')

    await user.click(within(rail()).getByRole('link', { name: 'All Tags' }))
    const tagList = await within(detailSidebar()).findByRole('list', { name: 'Tags' })
    expect(await within(tagList).findByRole('button', { name: 'tag-0' })).toBeInTheDocument()
    expect(within(detailSidebar()).queryByRole('link', { name: 'Favorites' })).toBeNull()

    await user.click(within(rail()).getByRole('link', { name: 'Vault Settings' }))
    const sections = await within(detailSidebar()).findByRole('list', { name: 'Settings sections' })
    expect(
      within(sections)
        .getAllByRole('button')
        .map((button) => button.textContent)
    ).toEqual(['Vault', 'LAN Access', 'Compression', 'Tag index'])

    await user.click(within(rail()).getByRole('link', { name: 'Library' }))
    expect(
      await within(detailSidebar()).findByRole('link', { name: 'Favorites' })
    ).toBeInTheDocument()
    expect(within(detailSidebar()).queryByRole('list', { name: 'Settings sections' })).toBeNull()
  })

  it('titles a category gallery with the category name and highlights Library in the rail', async () => {
    renderApp('/categories/favorites', { seed: { images: dummyImages(1), categories } })
    await waitFor(() => expect(pageTitle()).toBe('Favorites'))

    const manage = within(rail()).getByRole('link', { name: 'Manage Categories' })
    const library = within(rail()).getByRole('link', { name: 'Library' })
    // The visual highlight is driven by the shell's own route match.
    expect(manage.classList.contains('bg-sidebar-accent')).toBe(false)
    expect(library.classList.contains('bg-sidebar-accent')).toBe(true)
  })

  // BUG: RailLink passes `aria-current={isActive ? 'page' : undefined}` to NavLink
  // (routes/shell.tsx RailLink). NavLink defaults `aria-current` to 'page' when given undefined
  // and applies it by its own prefix match, so on /categories/:id "Manage Categories" is
  // announced as the current page while "Library" (NavLink to /items) gets no aria-current.
  it('announces Library, not Manage Categories, as current on a category gallery', async () => {
    renderApp('/categories/favorites', { seed: { images: dummyImages(1), categories } })
    await waitFor(() => expect(pageTitle()).toBe('Favorites'))

    expect(within(rail()).getByRole('link', { name: 'Manage Categories' })).not.toHaveAttribute(
      'aria-current'
    )
    expect(within(rail()).getByRole('link', { name: 'Library' })).toHaveAttribute(
      'aria-current',
      'page'
    )
  })

  it('collapses the detail sidebar and remembers the choice across launches', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1), categories } })
    await findDetailSidebar()

    await user.click(screen.getByRole('button', { name: 'Hide sidebar' }))

    expect(screen.queryByRole('complementary', { name: 'Page navigation' })).toBeNull()
    expect(pageTitle()).toBe('')
    expect(within(screen.getByRole('banner')).queryByTestId('page-title')).toBeNull()
    expect(screen.getByRole('button', { name: 'Show sidebar' })).toHaveAttribute(
      'aria-expanded',
      'false'
    )

    cleanup()
    const { user: nextUser } = renderApp('/items', { seed: { images: dummyImages(1) } })
    const show = await screen.findByRole('button', { name: 'Show sidebar' })
    expect(screen.queryByRole('complementary', { name: 'Page navigation' })).toBeNull()

    await nextUser.click(show)
    expect(within(detailSidebar()).getByTestId('page-title')).toHaveTextContent('All Items')
  })

  it('hides the detail sidebar on Bulk Ingest without touching the saved preference', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1), categories } })
    await findDetailSidebar()

    await user.click(within(rail()).getByRole('link', { name: 'Bulk Ingest' }))
    await waitFor(() =>
      expect(screen.queryByRole('complementary', { name: 'Page navigation' })).toBeNull()
    )
    expect(pageTitle()).toBe('')
    // The page has no sidebar to toggle, so it offers no toggle.
    expect(screen.queryByRole('button', { name: 'Hide sidebar' })).toBeNull()
    expect(window.localStorage.getItem('naivault.shell.detail-sidebar-open')).not.toBe('false')

    await user.click(within(rail()).getByRole('link', { name: 'Library' }))
    expect(await findDetailSidebar()).toBeInTheDocument()
    expect(pageTitle()).toBe('All Items')
    expect(await screen.findByRole('button', { name: 'Hide sidebar' })).toBeEnabled()
  })

  it('keeps a collapsed sidebar collapsed after visiting Bulk Ingest', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findDetailSidebar()
    await user.click(screen.getByRole('button', { name: 'Hide sidebar' }))

    await user.click(within(rail()).getByRole('link', { name: 'Bulk Ingest' }))
    await user.click(within(rail()).getByRole('link', { name: 'Library' }))

    await findGrid()
    expect(screen.queryByRole('complementary', { name: 'Page navigation' })).toBeNull()
    expect(screen.getByRole('button', { name: 'Show sidebar' })).toBeEnabled()
  })

  it('toggles the sidebar with Ctrl+B, but not while typing', async () => {
    const { user } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()

    await user.click(screen.getByLabelText('Search captions'))
    await user.keyboard('{Control>}b{/Control}')
    expect(screen.getByRole('complementary', { name: 'Page navigation' })).toBeInTheDocument()

    await user.click(screen.getByTestId('virtual-grid-spacer'))
    await user.keyboard('{Control>}b{/Control}')
    expect(screen.queryByRole('complementary', { name: 'Page navigation' })).toBeNull()
  })
})

describe('shell category list', () => {
  it('keeps the last good category list when a background reload fails', async () => {
    const { user, vault } = renderApp('/categories', { seed: { categories } })
    expect(
      await within(await findDetailSidebar()).findByRole('link', { name: 'Favorites' })
    ).toBeInTheDocument()

    vault.faults.failTimes('loadCategories', 1, { code: 'native_failure' })
    await user.type(screen.getByLabelText('Category title'), 'Portraits{Enter}')
    await waitFor(() => expect(vault.api.loadCategories).toHaveBeenCalledTimes(2))

    expect(within(detailSidebar()).getByRole('link', { name: 'Favorites' })).toBeInTheDocument()
    expect(within(detailSidebar()).queryByRole('button', { name: /Couldn.t load/ })).toBeNull()

    // The next reload picks up everything, including the category added during the fault.
    await user.type(screen.getByLabelText('Category title'), 'Sketches{Enter}')
    expect(
      await within(detailSidebar()).findByRole('link', { name: 'Portraits' })
    ).toBeInTheDocument()
    expect(within(detailSidebar()).getByRole('link', { name: 'Sketches' })).toBeInTheDocument()
  })

  it('offers a retry when the first category load fails, and recovers', async () => {
    const vault = createFakeVault({ categories })
    vault.faults.failTimes('loadCategories', 1, { code: 'native_failure' })
    const { user } = renderApp('/categories', { vault })

    const retry = await within(await findDetailSidebar()).findByRole('button', {
      name: /Couldn.t load categories/
    })
    await user.click(retry)

    expect(
      await within(detailSidebar()).findByRole('link', { name: 'Favorites' })
    ).toBeInTheDocument()
    expect(within(detailSidebar()).queryByRole('button', { name: /Couldn.t load/ })).toBeNull()
  })
})

describe('shell lock flow', () => {
  it('returns to the splash and clears vault data when the vault engine dies', async () => {
    const { vault } = renderApp('/items', { seed: { images: dummyImages(2), categories } })
    await findGrid()

    vault.emit.sessionLost()

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(
      await screen.findByText('The vault engine stopped unexpectedly, so the vault was closed.')
    ).toBeInTheDocument()
    expect(screen.queryByText('Prompt 0')).toBeNull()
    expect(screen.queryByText('Favorites')).toBeNull()
  })

  it('ignores a session-lost event for a vault that is no longer open', async () => {
    const { api } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()
    const [listener] = api.onSessionLost.mock.calls[0]

    listener({ sessionId: 'an-older-session', reason: 'worker exited' })

    expect(shellMounted()).toBe(true)
    expect(screen.getByRole('navigation', { name: 'Sections' })).toBeInTheDocument()
  })

  it('asks before locking, then clears the session and every loaded category', async () => {
    const { user, api, vault } = renderApp('/items', {
      seed: { images: dummyImages(2), categories }
    })
    await within(await findDetailSidebar()).findByRole('link', { name: 'Favorites' })

    await user.click(within(rail()).getByRole('button', { name: 'Lock vault' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock this vault?' })
    expect(api.closeVault).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Lock Vault' }))

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(api.closeVault).toHaveBeenCalledWith({ sessionId: activeSession.id })
    expect(vault.state.session).toBeNull()
    expect(screen.queryByText('Favorites')).toBeNull()
    expect(screen.queryByText('Prompt 0')).toBeNull()

    // A deep link back into the vault is refused once locked.
    window.location.hash = '#/items'
    await waitFor(() => expect(window.location.hash).toBe('#/'))
  })

  it('cancelling the lock dialog keeps the vault open', async () => {
    const { user, api } = renderApp('/items', { seed: { images: dummyImages(1) } })
    await findGrid()

    await user.click(within(rail()).getByRole('button', { name: 'Lock vault' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock this vault?' })
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))

    expect(api.closeVault).not.toHaveBeenCalled()
    expect(screen.getByRole('navigation', { name: 'Sections' })).toBeInTheDocument()
  })

  // BUG: session.tsx lockVault() clears the session and sets status 'locked' before awaiting
  // closeVault, so a failed close drops the user on the splash (the dialog unmounts with its
  // error) while the vault may still be open in the main process.
  it('stays unlocked and shows the error when closing the vault fails', async () => {
    const vault = createFakeVault({ images: dummyImages(1) })
    vault.faults.fail('closeVault', { code: 'native_failure' })
    const { user } = renderApp('/items', { vault })
    await findGrid()

    await user.click(within(rail()).getByRole('button', { name: 'Lock vault' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock this vault?' })
    await user.click(within(dialog).getByRole('button', { name: 'Lock Vault' }))

    expect(
      await within(dialog).findByText(naivaultErrorMessages.native_failure)
    ).toBeInTheDocument()
    expect(shellMounted()).toBe(true)
  })

  it('only offers "Lock this app" while the LAN server runs, and confirms before locking', async () => {
    const running = {
      state: 'running' as const,
      lanEnabled: true,
      networkAddresses: ['http://192.168.1.10:45823']
    }
    const { user, api } = renderApp('/settings', { seed: { server: running } })

    const lockApp = await screen.findByRole('button', { name: 'Lock this app' })
    await user.click(lockApp)
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock this app?' })
    expect(api.lockVaultServer).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Lock this app' }))

    expect(await screen.findByRole('heading', { name: 'NaiVault' })).toBeInTheDocument()
    expect(api.lockVaultServer).toHaveBeenCalledWith({ sessionId: activeSession.id })
    expect(api.closeVault).not.toHaveBeenCalled()
  })

  it('keeps the app unlocked with an error when locking the hosted app fails', async () => {
    const vault = createFakeVault({ server: { state: 'running', lanEnabled: true } })
    vault.faults.fail('lockVaultServer', { code: 'native_failure' })
    const { user } = renderApp('/settings', { vault })

    await user.click(await screen.findByRole('button', { name: 'Lock this app' }))
    const dialog = await screen.findByRole('alertdialog', { name: 'Lock this app?' })
    await user.click(within(dialog).getByRole('button', { name: 'Lock this app' }))

    expect(
      await within(dialog).findByText(naivaultErrorMessages.native_failure)
    ).toBeInTheDocument()
    expect(shellMounted()).toBe(true)
  })

  it('hides "Lock this app" while the vault is local only', async () => {
    renderApp('/settings')
    expect(await screen.findByRole('button', { name: 'Open to LAN' })).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Lock this app' })).toBeNull()
  })
})
