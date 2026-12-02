import { expect, test } from './harness/fixtures'

test.describe('core workflow on a seeded vault', () => {
  test('creates a vault through the UI, browses seeded images, filters, and locks', async ({
    naivault
  }) => {
    const { locked, gallery } = naivault
    await locked.createVault(naivault.vaultPath('ui-created'))
    await expect(
      gallery.grid.or(naivault.page.getByText('No images', { exact: true }))
    ).toBeVisible()

    await naivault.seedVault({
      images: 40,
      categories: ['Favorites', 'Landscapes'],
      prompts: { 13: 'needle in the haystack' }
    })
    // The change feed pushes the inserts to the renderer; no reload needed.
    await gallery.expectItemCount(40)
    await gallery.expectThumbnailsRendered()

    await gallery.search('needle in the haystack')
    await expect(gallery.tiles).toHaveCount(1)
    await gallery.search('')
    await gallery.expectItemCount(40)

    await naivault.settings.lockVault()
    await locked.expectVisible()
    await expect.poll(() => naivault.page.evaluate(() => window.naivault.getSession())).toBeNull()
  })
})
