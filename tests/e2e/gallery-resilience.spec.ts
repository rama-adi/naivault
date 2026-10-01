import { expect, test } from './harness/fixtures'

const CATEGORIES = ['Favorites', 'Landscapes', 'Portraits']

test.describe('gallery under backend faults', () => {
  test('a failing thumbnail page shows a retryable error and recovers on retry', async ({
    naivault
  }) => {
    const { gallery, faults, page } = naivault
    await naivault.createVault()
    await naivault.seedVault({ images: 120, categories: CATEGORIES })

    await faults.inject({
      target: 'backend.loadThumbnailPage',
      action: 'reject',
      code: 'native_failure'
    })
    await page.reload()
    await gallery.open('/items')
    await expect(gallery.loadError).toBeVisible()
    await expect(
      page.getByText('The vault engine hit an unexpected error.', { exact: false })
    ).toBeVisible()

    await faults.clear()
    await gallery.retryButton().click()
    await gallery.expectItemCount(120)
    await gallery.expectThumbnailsRendered()
    await expect(gallery.loadError).toBeHidden()
  })

  test('intermittent page failures (fail twice, then succeed) recover after retries', async ({
    naivault
  }) => {
    const { gallery, faults, page } = naivault
    // Seeding writes push vaultChanged to the page open during the seed, and its
    // throttled trailing refresh can still be loading pages up to 250 ms later. A
    // count-limited fault armed then would be spent on that refresh, so reload onto a
    // settled gallery before arming it.
    await naivault.openSeededVault({ images: 30 })

    await faults.inject({
      target: 'backend.loadThumbnailPage',
      action: 'reject',
      code: 'native_failure',
      match: { includeThumbnailBytes: false },
      times: 2
    })
    await page.reload()
    await gallery.open('/items')
    await expect(gallery.loadError).toBeVisible()
    await gallery.retryButton().click()
    await expect(gallery.loadError).toBeVisible()
    await gallery.retryButton().click()
    await gallery.expectItemCount(30)
  })

  test('a hung thumbnail load shows loading state without blocking other work', async ({
    naivault
  }) => {
    const { gallery, faults, page } = naivault
    await naivault.createVault()
    await naivault.seedVault({ images: 60, categories: CATEGORIES })

    const hang = await faults.inject({
      target: 'backend.loadThumbnailPage',
      action: 'hang',
      match: { includeThumbnailBytes: false }
    })
    await page.reload()
    await gallery.open('/items')
    await faults.waitForParked(1)
    await expect(gallery.loading).toBeVisible()

    // The main process keeps serving other requests while the page load is parked.
    const categories = await page.evaluate(async () => {
      const session = await window.naivault.getSession()
      if (!session) throw new Error('No session')
      return (await window.naivault.loadCategories(session.id)).map((category) => category.title)
    })
    expect(categories.sort()).toEqual([...CATEGORIES].sort())

    // The renderer stays interactive: route changes and form input still work.
    await gallery.open('/categories')
    await expect(naivault.pageTitle).toHaveText('Manage Categories')
    await gallery.open('/items')

    await faults.release(hang)
    await gallery.expectItemCount(60)
  })

  test('a slow backend delays but does not break hydration of a large vault', async ({
    naivault
  }) => {
    const { gallery, faults, page } = naivault
    await naivault.createVault()
    await naivault.seedVault({
      images: 300,
      categories: CATEGORIES,
      prompts: { 299: 'oldest image' }
    })

    await faults.inject({ target: 'backend.loadThumbnailPage', action: 'delay', ms: 400 })
    await page.reload()
    await gallery.open('/items')
    await expect(gallery.loading).toBeVisible()
    await gallery.expectItemCount(300)

    // Scroll the virtualized grid to the end: the oldest seeded image renders.
    await gallery.grid.evaluate((grid) => grid.scrollTo({ top: grid.scrollHeight }))
    await expect(gallery.tile('oldest image')).toBeVisible()
  })

  test('a failed delete keeps the image; the retry after recovery deletes it for good', async ({
    naivault
  }) => {
    const { gallery, faults, toasts } = naivault
    await naivault.openSeededVault({ images: 12, prompts: { 4: 'doomed image' } })
    const doomed = gallery.tile('doomed image')

    await faults.inject({ target: 'backend.deleteImage', action: 'reject', code: 'native_failure' })
    await gallery.deleteTile(doomed)
    await expect(toasts.withText('The vault engine hit an unexpected error.')).toBeVisible()
    await expect(doomed).toBeVisible()
    await gallery.expectItemCount(12)
    expect(await naivault.backendImageCount()).toBe(12)

    await faults.clear()
    await gallery.deleteTile(doomed)
    await expect(doomed).toHaveCount(0)
    await gallery.expectItemCount(11)
    expect(await naivault.backendImageCount()).toBe(11)
  })

  test('a failed category assignment leaves the vault unchanged and succeeds on retry', async ({
    naivault
  }) => {
    const { gallery, faults, toasts } = naivault
    const seeded = await naivault.openSeededVault({
      images: 6,
      categories: ['Keepers'],
      prompts: { 1: 'unassigned image' }
    })
    const keepers = seeded.categories[0]
    const target = gallery.tile('unassigned image')

    await faults.inject({
      target: 'backend.assignCategory',
      action: 'reject',
      code: 'native_failure'
    })
    await gallery.assignTile(target, 'Keepers')
    await expect(toasts.withText('The vault engine hit an unexpected error.')).toBeVisible()
    expect(await naivault.backendCategoryCounts()).toEqual({ Keepers: keepers.imageCount })

    await faults.clear()
    await gallery.assignTile(target, 'Keepers')
    await expect(toasts.withText('Assigned category')).toBeVisible()
    await expect
      .poll(() => naivault.backendCategoryCounts())
      .toEqual({ Keepers: keepers.imageCount + 1 })
  })

  // One transient loadCategories failure must not stick for the session: the library
  // sidebar retries on the next navigation.
  test('categories recover after a transient load failure', async ({ naivault }) => {
    const { faults, page, gallery } = naivault
    await naivault.createVault()
    await naivault.seedVault({ images: 6, categories: ['Favorites'] })
    await faults.inject({ target: 'backend.loadCategories', action: 'reject', times: 1 })
    await page.reload()
    await gallery.open('/items')
    await gallery.expectItemCount(6)

    await gallery.open('/tags')
    await gallery.open('/items')
    await expect(
      page
        .getByRole('complementary', { name: 'Page navigation' })
        .getByRole('link', { name: 'Favorites' })
    ).toBeVisible()
  })
})
