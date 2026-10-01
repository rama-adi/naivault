import type { Locator } from '@playwright/test'
import { expect, test, type NaiVaultApp } from './harness/fixtures'
import { gotoRoute } from './harness/pages'

/** The vault switcher's list, opened from the card at the bottom of the detail sidebar. */
async function openSwitcher(naivault: NaiVaultApp): Promise<Locator> {
  await naivault.page.getByRole('button', { name: 'Switch vault' }).click()
  const menu = naivault.page.getByRole('dialog', { name: 'Open vaults' })
  await expect(menu).toBeVisible()
  return menu
}

async function openVaultIds(naivault: NaiVaultApp): Promise<string[]> {
  return naivault.page.evaluate(async () => {
    const state = await window.naivault.listOpenVaults()
    return state.sessions.map((session) => session.vaultPath.split('/').at(-1) ?? '')
  })
}

test.describe('multi-vault', () => {
  test('keeps several vaults open, switches between them warm, and locks them one by one', async ({
    naivault
  }) => {
    const { page, gallery, locked } = naivault
    await naivault.createVault({ name: 'alpha' })
    await naivault.seedVault({
      images: 3,
      prompts: { 0: 'alpha one', 1: 'alpha two', 2: 'alpha three' }
    })
    // Opening a second vault keeps the first one open and makes the new one active.
    await naivault.createVault({ name: 'beta' })
    await naivault.seedVault({ images: 5, prompts: { 0: 'beta one' } })
    await page.reload()
    await gotoRoute(page, '/items')

    await gallery.expectItemCount(5)
    await expect(gallery.tile('beta one')).toBeVisible()
    expect(await openVaultIds(naivault)).toEqual(['alpha.naivl', 'beta.naivl'])
    const card = page.getByRole('button', { name: 'Switch vault' })
    await expect(card).toContainText('beta.naivl')
    await expect(card).toContainText('+1 open')

    // Switch from the switcher list.
    let menu = await openSwitcher(naivault)
    await menu
      .getByRole('button', { name: /alpha\.naivl/ })
      .first()
      .click()
    await gallery.expectItemCount(3)
    await expect(gallery.tile('alpha one')).toBeVisible()
    await expect(gallery.tile('beta one')).toHaveCount(0)
    await expect(card).toContainText('alpha.naivl')

    // ⌘2 / Ctrl+2 goes to the second open vault; its gallery comes back from memory.
    await page.keyboard.press('ControlOrMeta+2')
    await expect(gallery.itemCountLabel(5)).toBeVisible({ timeout: 1_000 })
    await expect(gallery.tile('beta one')).toBeVisible()
    await expect(gallery.loading).toHaveCount(0)
    await expect(locked.heading).toHaveCount(0)

    // And straight back, again without a loading state or the splash in between.
    await page.keyboard.press('ControlOrMeta+1')
    await expect(gallery.itemCountLabel(3)).toBeVisible({ timeout: 1_000 })
    await expect(gallery.tile('alpha one')).toBeVisible()
    await expect(gallery.loading).toHaveCount(0)
    await expect(locked.heading).toHaveCount(0)

    // Locking beta from its row closes only beta; alpha stays open and active.
    menu = await openSwitcher(naivault)
    const betaRow = menu.getByRole('listitem').filter({ hasText: 'beta.naivl' })
    await betaRow.hover()
    await betaRow.getByRole('button', { name: 'Lock beta.naivl' }).click()
    await expect.poll(() => openVaultIds(naivault)).toEqual(['alpha.naivl'])
    // The list stays open for locking more than one; it now only lists alpha.
    await expect(menu.getByRole('listitem')).toHaveCount(1)
    await page.keyboard.press('Escape')
    await expect(menu).toBeHidden()
    await expect(card).not.toContainText('+1 open')
    await expect(card).toContainText('alpha.naivl')
    await gallery.expectItemCount(3)
    await expect(locked.heading).toHaveCount(0)

    // Locking the last one returns to the splash.
    menu = await openSwitcher(naivault)
    const alphaRow = menu.getByRole('listitem').filter({ hasText: 'alpha.naivl' })
    await alphaRow.hover()
    await alphaRow.getByRole('button', { name: 'Lock alpha.naivl' }).click()
    await locked.expectVisible()
    expect(await openVaultIds(naivault)).toEqual([])
  })

  test('the rail tile switches vaults on the NovelAI page without reloading its webview', async ({
    naivault
  }) => {
    const { page } = naivault
    await naivault.createVault({ name: 'alpha' })
    await naivault.createVault({ name: 'beta' })
    await page.evaluate(() => {
      window.location.hash = '#/novelai'
    })
    const webview = page.locator('webview')
    await expect(webview).toHaveCount(1)
    // Tag the live element: a remount would replace it with an untagged one.
    await webview.evaluate((element) => element.setAttribute('data-e2e-warm', '1'))

    const rail = page.getByRole('navigation', { name: 'Sections' })
    const tile = rail.getByRole('button', { name: 'Vault switcher' })
    await expect(tile).toContainText('2')
    await tile.click()
    const menu = page.getByRole('dialog', { name: 'Open vaults' })
    await menu
      .getByRole('button', { name: /alpha\.naivl/ })
      .first()
      .click()
    await expect(menu).toBeHidden()

    await expect
      .poll(() => page.evaluate(() => window.naivault.getSession().then((s) => s?.vaultPath)))
      .toMatch(/alpha\.naivl$/)
    expect(await page.evaluate(() => window.location.hash)).toBe('#/novelai')
    await expect(page.locator('webview[data-e2e-warm="1"]')).toHaveCount(1)

    await page.keyboard.press('ControlOrMeta+2')
    await expect
      .poll(() => page.evaluate(() => window.naivault.getSession().then((s) => s?.vaultPath)))
      .toMatch(/beta\.naivl$/)
    await expect(page.locator('webview[data-e2e-warm="1"]')).toHaveCount(1)
  })
})
