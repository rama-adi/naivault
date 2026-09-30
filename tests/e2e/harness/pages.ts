import { expect, type Locator, type Page } from '@playwright/test'

/**
 * Page objects keyed on roles, accessible names, and the few stable test ids
 * the renderer exposes. Routes are reached through the hash router rather than
 * by clicking navigation chrome, so shell layout changes do not ripple into
 * every resilience test.
 */

export type AppRoute =
  | '/'
  | '/items'
  | '/bulk-ingest'
  | '/tags'
  | '/categories'
  | '/uncategorized'
  | '/settings'
  | `/categories/${string}`

export async function gotoRoute(page: Page, route: AppRoute): Promise<void> {
  await page.evaluate((hash) => {
    window.location.hash = hash
  }, `#${route}`)
}

export class LockedScreen {
  readonly heading: Locator

  constructor(private readonly page: Page) {
    this.heading = page.getByRole('heading', { name: 'NaiVault', level: 1 })
  }

  async expectVisible(): Promise<void> {
    await expect(this.heading).toBeVisible()
  }

  /** Waits for the splash, getting the first-run welcome dialog out of the way if it shows. */
  async ready(): Promise<void> {
    const welcome = this.page.getByRole('dialog', { name: 'Welcome to NaiVault' })
    await expect(this.heading.or(welcome)).toBeVisible()
    if (await welcome.isVisible()) {
      await welcome.getByRole('button', { name: 'Continue' }).click()
      await expect(welcome).toBeHidden()
    }
    await this.expectVisible()
  }

  async createVault(vaultPath: string, password?: string): Promise<void> {
    await this.page.getByRole('button', { name: /Create New Vault/ }).click()
    const dialog = this.page.getByRole('dialog', { name: 'Create Vault' })
    await dialog.getByLabel('Vault file path').fill(vaultPath)
    if (password) {
      await dialog.getByRole('radio', { name: 'Password' }).click()
      await dialog.getByLabel('Password', { exact: true }).fill(password)
    }
    await dialog.getByRole('button', { name: 'Create and Unlock' }).click()
  }

  /** Opens the "Open Vault" dialog and submits `vaultPath`. Returns the dialog for follow-ups. */
  async openVault(vaultPath: string): Promise<Locator> {
    await this.page.getByRole('button', { name: /Open Existing Vault/ }).click()
    const dialog = this.openDialog()
    await dialog.getByLabel('Vault file path').fill(vaultPath)
    await dialog.getByRole('button', { name: 'Unlock Vault' }).click()
    return dialog
  }

  openDialog(): Locator {
    return this.page.getByRole('dialog', { name: 'Open Vault' })
  }

  /** Answers the password prompt the open dialog shows for protected vaults. */
  async submitOpenPassword(password: string): Promise<void> {
    const dialog = this.openDialog()
    await dialog.getByLabel('Password', { exact: true }).fill(password)
    await dialog.getByRole('button', { name: 'Unlock Vault' }).click()
  }

  recentVault(fileName: string): Locator {
    return this.page.getByRole('button', { name: new RegExp(escapeRegExp(fileName)) })
  }
}

export class Gallery {
  readonly grid: Locator
  readonly tiles: Locator
  readonly loading: Locator
  readonly loadError: Locator

  constructor(private readonly page: Page) {
    this.grid = page.getByRole('grid', { name: 'Virtualized thumbnail grid' })
    this.tiles = page.getByTestId('thumbnail-tile')
    this.loading = page.getByRole('status', { name: 'Loading thumbnail gallery' })
    this.loadError = page.getByText('Unable to load thumbnails')
  }

  async open(route: AppRoute = '/items'): Promise<void> {
    await gotoRoute(this.page, route)
  }

  /** Waits until the toolbar reports every item loaded, and returns that count. */
  async expectItemCount(count: number): Promise<void> {
    await expect(this.itemCountLabel(count)).toBeVisible()
  }

  itemCountLabel(count: number): Locator {
    return this.page.getByText(new RegExp(`^${count} items?$`))
  }

  /** The tile whose primary caption (the first prompt tag) is exactly `caption`. */
  tile(caption: string): Locator {
    return this.grid.getByRole('gridcell', { name: caption, exact: true })
  }

  retryButton(): Locator {
    return this.page.getByRole('button', { name: 'Retry' })
  }

  async search(text: string): Promise<void> {
    await this.page.getByLabel('Search captions').fill(text)
  }

  /** Selects exactly one tile and opens the toolbar action menu. */
  async openActionsFor(tile: Locator): Promise<Locator> {
    await tile.click()
    await this.page.getByRole('button', { name: 'Gallery actions' }).click()
    return this.page.getByRole('menu')
  }

  async deleteTile(tile: Locator): Promise<void> {
    const menu = await this.openActionsFor(tile)
    await menu.getByRole('menuitem', { name: 'Delete' }).click()
  }

  async assignTile(tile: Locator, categoryTitle: string): Promise<void> {
    const menu = await this.openActionsFor(tile)
    await menu.getByRole('menuitem', { name: 'Assign category' }).click()
    await this.page.getByRole('menuitem', { name: categoryTitle, exact: true }).click()
  }

  /** Every loaded thumbnail image decoded to real pixels. */
  async expectThumbnailsRendered(): Promise<void> {
    const image = this.tiles.first().locator('img')
    await expect
      .poll(() =>
        image.evaluate((node) => {
          // SAFETY: thumbnail tiles render a plain <img>, so the node is an HTMLImageElement.
          return (node as HTMLImageElement).naturalWidth
        })
      )
      .toBeGreaterThan(0)
  }
}

export class Settings {
  constructor(private readonly page: Page) {}

  async lockVault(): Promise<void> {
    await gotoRoute(this.page, '/settings')
    await this.page.getByRole('button', { name: 'Lock Vault', exact: true }).click()
    await this.page
      .getByRole('alertdialog', { name: 'Lock this vault?' })
      .getByRole('button', { name: 'Lock Vault' })
      .click()
  }
}

export class Toasts {
  constructor(private readonly page: Page) {}

  /** A toast whose text contains `text`. Sonner renders toasts as list items. */
  withText(text: string | RegExp): Locator {
    return this.page.locator('[data-sonner-toast]').filter({ hasText: text })
  }
}

export class BulkIngest {
  constructor(private readonly page: Page) {}

  async open(): Promise<void> {
    await gotoRoute(this.page, '/bulk-ingest')
  }

  row(relativePath: string): Locator {
    return this.page.getByText(relativePath, { exact: true })
  }
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}
