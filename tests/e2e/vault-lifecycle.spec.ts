import { rename, rm } from 'node:fs/promises'
import { basename } from 'node:path'
import { expect, test } from './harness/fixtures'

test.describe('vault lifecycle', () => {
  test('a password vault rejects a wrong password, then unlocks with the right one', async ({
    naivault
  }) => {
    const { locked, gallery, page } = naivault
    const vaultPath = naivault.vaultPath('guarded')
    await locked.createVault(vaultPath, 'correct horse battery')
    await expect(gallery.grid.or(page.getByText('No images yet'))).toBeVisible()
    await naivault.seedVault({ images: 8 })
    await naivault.settings.lockVault()
    await locked.expectVisible()

    const dialog = await locked.openVault(vaultPath)
    // Without a password the dialog asks for one instead of failing outright.
    await expect(dialog.getByLabel('Password', { exact: true })).toBeVisible()
    await locked.submitOpenPassword('wrong password')
    await expect(
      dialog.getByText('That password is incorrect. Check it and try again.')
    ).toBeVisible()
    await expect(dialog).toBeVisible()

    await locked.submitOpenPassword('correct horse battery')
    await expect(dialog).toBeHidden()
    await gallery.expectItemCount(8)
  })

  test('seeded images and categories survive an app restart', async ({ naivault }) => {
    const seeded = await naivault.openSeededVault({
      images: 300,
      categories: ['Favorites', 'Landscapes', 'Portraits']
    })
    const countsBefore = await naivault.backendCategoryCounts()
    expect(countsBefore).toEqual(
      Object.fromEntries(seeded.categories.map((category) => [category.title, category.imageCount]))
    )

    await naivault.restart()
    await naivault.locked.ready()
    // The recent-vault shortcut lives in the (sandboxed) profile and survives the restart.
    await naivault.locked.recentVault(basename(naivault.vaultPath())).click()
    await naivault.gallery.expectItemCount(300)
    expect(await naivault.backendImageCount()).toBe(300)
    expect(await naivault.backendCategoryCounts()).toEqual(countsBefore)
  })

  test('a vault deleted while unlocked cannot be reopened and drops out of recents', async ({
    naivault
  }) => {
    const { locked } = naivault
    const vaultPath = naivault.vaultPath()
    await naivault.openSeededVault({ images: 10 })

    await rm(vaultPath)
    await naivault.settings.lockVault()
    await locked.expectVisible()
    // The splash prunes recent entries whose file is gone.
    await expect(locked.recentVault(basename(vaultPath))).toHaveCount(0)

    const dialog = await locked.openVault(vaultPath)
    await expect(
      dialog.getByText('The vault file no longer exists at that location.')
    ).toBeVisible()
  })

  test('a vault moved while locked opens from its new location with data intact', async ({
    naivault
  }) => {
    const { locked, gallery } = naivault
    await naivault.openSeededVault({ images: 25, categories: ['Moved'] })
    await naivault.settings.lockVault()
    await locked.expectVisible()

    const movedPath = naivault.vaultPath('moved-elsewhere')
    await rename(naivault.vaultPath(), movedPath)
    const dialog = await locked.openVault(naivault.vaultPath())
    await expect(
      dialog.getByText('The vault file no longer exists at that location.')
    ).toBeVisible()

    await dialog.getByLabel('Vault file path').fill(movedPath)
    await dialog.getByRole('button', { name: 'Unlock Vault' }).click()
    await gallery.expectItemCount(25)
    expect(await naivault.backendCategoryCounts()).toEqual({ Moved: 13 })
  })

  test('the harness refuses vault paths outside its sandbox', async ({ naivault }) => {
    const outside = await naivault.page.evaluate(() =>
      window.naivault.openVault({ vaultPath: '/tmp/definitely-not-in-the-sandbox.nvlhd' }).then(
        () => 'opened',
        (error: Error) => error.message
      )
    )
    expect(outside).toBe(
      'That is not a valid NaiVault vault. Check the file path or server address.'
    )
  })
})
