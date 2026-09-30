import { expect, test } from './harness/fixtures'

test.describe('native store worker faults', () => {
  test('a worker crash mid-session returns to the splash with an explanation and the vault reopens intact', async ({
    naivault
  }) => {
    const { gallery, faults, toasts, locked, page } = naivault
    await naivault.openSeededVault({ images: 20, prompts: { 3: 'survivor image' } })

    // The session dies underneath the UI: instead of every later action failing with
    // "session ended", the app says what happened and goes back to the splash.
    expect(await faults.crashWorker()).toBe(true)
    await expect(toasts.withText('The vault engine stopped unexpectedly')).toBeVisible()
    await locked.expectVisible()
    expect(await page.evaluate(() => window.naivault.getSession())).toBeNull()

    await locked.openVault(naivault.vaultPath())
    await gallery.expectItemCount(20)
    await expect(gallery.tile('survivor image')).toBeVisible()

    // Mutations work again on the replacement worker.
    await gallery.deleteTile(gallery.tile('survivor image'))
    await gallery.expectItemCount(19)
  })

  test('a crash while opening fails only that attempt; the next open starts a fresh worker', async ({
    naivault
  }) => {
    const { locked, gallery, faults, page } = naivault
    await naivault.openSeededVault({ images: 15 })
    await naivault.settings.lockVault()
    await locked.expectVisible()

    await faults.inject({ target: 'worker.openVault', action: 'crash', times: 1 })
    const dialog = await locked.openVault(naivault.vaultPath())
    await expect(
      dialog.getByText('The vault engine hit an unexpected error.', { exact: false })
    ).toBeVisible()
    await expect.poll(() => page.evaluate(() => window.naivault.getSession())).toBeNull()

    await dialog.getByRole('button', { name: 'Unlock Vault' }).click()
    await gallery.expectItemCount(15)
  })

  test('worker errors carrying vault codes reach the UI as those codes', async ({ naivault }) => {
    const { locked, faults } = naivault
    await naivault.openSeededVault({ images: 3 })
    await naivault.settings.lockVault()
    await locked.expectVisible()

    await faults.inject({
      target: 'worker.openVault',
      action: 'reject',
      code: 'invalid_vault',
      times: 1
    })
    const dialog = await locked.openVault(naivault.vaultPath())
    await expect(
      dialog.getByText('That is not a valid NaiVault vault. Check the file path or server address.')
    ).toBeVisible()
  })

  test('locking while a delete is in flight returns to the splash and the late delete is harmless', async ({
    naivault
  }) => {
    const { gallery, faults, locked, page } = naivault
    await naivault.openSeededVault({ images: 10, prompts: { 2: 'in flight image' } })

    const hang = await faults.inject({ target: 'backend.deleteImage', action: 'hang' })
    await gallery.deleteTile(gallery.tile('in flight image'))
    await faults.waitForParked(1)

    await naivault.settings.lockVault()
    await locked.expectVisible()
    await expect.poll(() => page.evaluate(() => window.naivault.getSession())).toBeNull()

    // The parked delete now reaches a closed backend and must fail cleanly.
    await faults.release(hang)
    await expect
      .poll(async () => (await faults.calls('backend.deleteImage')).map((call) => call.outcome))
      .toEqual(['error'])

    await locked.openVault(naivault.vaultPath())
    await gallery.expectItemCount(10)
    await expect(gallery.tile('in flight image')).toBeVisible()
  })
})
