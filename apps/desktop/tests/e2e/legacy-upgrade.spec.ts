import { copyFile, mkdir, readdir } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { expect, test } from './harness/fixtures'

test.describe('legacy vault upgrade', () => {
  test('a .naivl opens on the upgrade page and continues as its .nvlhd', async ({ naivault }) => {
    const { locked, gallery, page } = naivault
    // The Swift-made fixture: a legacy vault with two images, password 123456.
    const legacyPath = naivault.vaultPath('swift').replace(/\.nvlhd$/, '.naivl')
    await mkdir(dirname(legacyPath), { recursive: true })
    await copyFile(
      join(
        process.cwd(),
        '../../crates/naivault-vault/tests/fixtures/swift-vaults/vault-locked.naivl'
      ),
      legacyPath
    )

    const dialog = await locked.openVault(legacyPath)
    await expect(dialog.getByLabel('Password', { exact: true })).toBeVisible()
    await locked.submitOpenPassword('123456')
    await expect(dialog).toBeHidden()

    // Nothing of the old vault opens until it is upgraded.
    await expect(page.getByRole('heading', { name: 'Upgrade swift.naivl' })).toBeVisible()
    await expect(page.getByText('swift.nvlhd', { exact: true })).toBeVisible()
    await page.getByRole('button', { name: 'Upgrade vault' }).click()
    await page.getByRole('button', { name: 'Upgrade', exact: true }).click()
    await expect(page.getByRole('button', { name: 'Upgrade complete' })).toBeVisible({
      timeout: 60_000
    })
    await page.getByRole('button', { name: 'Return to gallery' }).click()
    await gallery.expectItemCount(2)

    // No upgrade leftovers. The upgraded vault is still open for writing, so its
    // index log (swift.nvlhd-wal) may sit beside it until close.
    const files = (await readdir(dirname(legacyPath))).filter((name) => name !== 'swift.nvlhd-wal')
    expect(files.sort()).toEqual(['swift.naivl', 'swift.nvlhd'])
  })
})
