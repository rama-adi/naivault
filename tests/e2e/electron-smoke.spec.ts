import {
  _electron as electron,
  expect,
  test,
  type ElectronApplication,
  type Page
} from '@playwright/test'
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { deflateSync } from 'node:zlib'

const visualArtifactDir = join(
  process.cwd(),
  'docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa'
)

test.describe('Electron app smoke workflow', () => {
  let app: ElectronApplication | null = null
  let tempDir: string | null = null

  test.afterEach(async () => {
    if (app) await app.close()
    if (tempDir) await rm(tempDir, { recursive: true, force: true })
    app = null
    tempDir = null
  })

  test('creates a temp vault, seeds images through preload, browses, filters, and locks', async () => {
    tempDir = await mkdtemp(join(tmpdir(), 'naivault-e2e-'))
    const vaultPath = join(tempDir, 'e2e.naivl')
    app = await electron.launch({
      args: ['.', `--user-data-dir=${join(tempDir, 'profile')}`],
      cwd: process.cwd(),
      env: {
        ...process.env,
        NODE_ENV: 'test'
      }
    })

    const page = await app.firstWindow()
    await expect(page.getByRole('heading', { name: 'NaiVault' })).toBeVisible()
    await dismissWelcome(page)

    await page.getByRole('button', { name: /Create New Vault/ }).click()
    await page.getByLabel('Vault file path').fill(vaultPath)
    await page.getByRole('button', { name: 'Create and Unlock' }).click()

    await expect(page.getByRole('heading', { name: 'All Items' })).toBeVisible()
    await page.evaluate(
      async (pngBytes) => {
        const session = await window.naivault.getSession()
        if (!session) throw new Error('Expected active test session')
        const category = await window.naivault.addCategory({
          sessionId: session.id,
          title: 'E2E Category'
        })
        for (let index = 0; index < 18; index += 1) {
          const marker = index === 13 ? 'e2e-special' : `e2e-${index}`
          const imageId = `e2e-image-${String(index).padStart(2, '0')}`
          await window.naivault.insertImage({
            sessionId: session.id,
            imageId,
            metadataCommentJson: JSON.stringify({
              prompt: `electron smoke, ${marker}`,
              prompt_structure: {
                caption: {
                  base_caption: `electron smoke, ${marker}`,
                  char_captions: [{ char_caption: 'test character' }]
                }
              }
            }),
            imageType: 'image/png',
            image: new Uint8Array(pngBytes),
            thumbnail: new Uint8Array(pngBytes),
            createdAt: 1_768_478_400 - index
          })
          if (index % 2 === 0) {
            await window.naivault.assignCategory({
              sessionId: session.id,
              imageId,
              categoryId: category.categoryId
            })
          }
        }
      },
      [...createPng({ width: 18, height: 18, rgb: [106, 156, 255], text: {} })]
    )

    await page.reload()
    await page.getByRole('link', { name: 'All Items' }).click()
    await expect(page.getByRole('grid', { name: 'Virtualized thumbnail grid' })).toBeVisible()
    await expectLoadedGalleryImage(page)
    await expect(
      page.evaluate(async () => {
        const session = await window.naivault.getSession()
        if (!session) throw new Error('Expected active test session after reload')
        const page = await window.naivault.loadThumbnailPage({ sessionId: session.id, limit: 50 })
        return page.total
      })
    ).resolves.toBe(18)

    await page.getByLabel('Search captions').fill('e2e-special')
    await expect(page.getByTestId('thumbnail-tile').getByText('e2e-special')).toBeVisible()

    await page.getByRole('link', { name: 'Vault Settings' }).click()
    await page.getByRole('button', { name: 'Lock Vault' }).click()
    await page
      .getByRole('alertdialog', { name: 'Lock this vault?' })
      .getByRole('button', {
        name: 'Lock Vault'
      })
      .click()
    await expect(page.getByRole('heading', { name: 'NaiVault' })).toBeVisible()
  })

  test('records visual QA evidence for core workflows', async () => {
    tempDir = await mkdtemp(join(tmpdir(), 'naivault-visual-qa-'))
    const vaultPath = join(tempDir, 'visual-qa.naivl')
    await mkdir(visualArtifactDir, { recursive: true })

    app = await electron.launch({
      args: ['.', `--user-data-dir=${join(tempDir, 'profile')}`],
      cwd: process.cwd(),
      env: {
        ...process.env,
        NODE_ENV: 'test'
      }
    })

    const page = await app.firstWindow()
    await page.setViewportSize({ width: 1280, height: 900 })
    await expect(page.getByRole('heading', { name: 'NaiVault' })).toBeVisible()
    await dismissWelcome(page)
    const screenshots: string[] = []
    screenshots.push(await screenshotStep(page, '01-locked-shell'))

    await page.getByRole('button', { name: /Create New Vault/ }).click()
    await page.getByLabel('Vault file path').fill(vaultPath)
    await page.getByRole('button', { name: 'Create and Unlock' }).click()
    await expect(page.getByRole('heading', { name: 'All Items' })).toBeVisible()

    await seedVisualQaVault(page)
    await page.reload()
    await page.getByRole('link', { name: 'All Items' }).click()
    await expect(page.getByRole('grid', { name: 'Virtualized thumbnail grid' })).toBeVisible()
    await expectLoadedGalleryImage(page)
    screenshots.push(await screenshotStep(page, '02-gallery-grid'))

    await page.getByTestId('thumbnail-tile').first().click()
    await page.getByRole('button', { name: 'Inspector' }).click()
    await expect(page.getByRole('heading', { name: 'Inspector' })).toBeVisible()
    screenshots.push(await screenshotStep(page, '03-inspector'))
    await page.keyboard.press('Escape')

    await page.getByRole('link', { name: 'All Tags' }).click()
    await expect(page.getByRole('heading', { name: 'All Tags' })).toBeVisible()
    await expect(page.getByText('Generic Tags')).toBeVisible()
    screenshots.push(await screenshotStep(page, '04-tags'))

    await page.getByRole('link', { name: 'Manage Categories' }).click()
    await expect(page.getByRole('heading', { name: 'Manage Categories' })).toBeVisible()
    screenshots.push(await screenshotStep(page, '05-categories'))

    await page.getByRole('link', { name: 'Bulk Ingest' }).click()
    await expect(page.getByRole('heading', { name: 'Bulk Ingest' })).toBeVisible()
    await page.getByRole('button', { name: 'Start Bulk Ingest' }).click()
    const uploadPath = await page.getByText(/UPLOAD IMAGES HERE/).innerText()
    await writeFile(
      join(uploadPath, 'visual-import.png'),
      createPng({
        width: 24,
        height: 24,
        rgb: [92, 146, 255],
        text: {
          Comment: JSON.stringify({
            prompt: 'visual qa import, blue archive',
            uc: 'low quality',
            seed: 715,
            steps: 28,
            width: 24,
            height: 24,
            sampler: 'k_euler',
            cfg_scale: 6.5,
            prompt_structure: {
              caption: {
                base_caption: 'visual qa import, blue archive',
                char_captions: [{ char_caption: 'visual tester' }]
              }
            }
          })
        }
      })
    )
    await page.getByRole('button', { name: 'Scan', exact: true }).click()
    await expect(page.getByText('visual-import.png')).toBeVisible()
    await expect(page.getByText('Metadata ready')).toBeVisible()
    screenshots.push(await screenshotStep(page, '06-bulk-ingest'))

    await page.getByRole('link', { name: 'Vault Settings' }).click()
    await expect(page.getByRole('heading', { name: 'Vault Settings' })).toBeVisible()
    screenshots.push(await screenshotStep(page, '07-settings'))

    await writeFile(
      join(visualArtifactDir, 'T015-visual-qa-report.md'),
      [
        '# T015 Visual QA Evidence',
        '',
        `Date: ${new Date().toISOString()}`,
        '',
        'Captured with Playwright Electron from a real temp vault seeded through the preload API.',
        '',
        ...screenshots.map((screenshot) => `- ${screenshot}`),
        '',
        'Workflow coverage: locked shell, gallery grid, inspector sheet, tags, manage categories, bulk ingest scan, and settings.'
      ].join('\n')
    )

    await rm(dirname(uploadPath), { recursive: true, force: true })
  })
})

async function dismissWelcome(page: Page): Promise<void> {
  const welcome = page.getByRole('dialog', { name: 'Welcome to NaiVault' })
  if (await welcome.isVisible().catch(() => false)) {
    await welcome.getByRole('button', { name: 'Continue' }).click()
  }
}

async function expectLoadedGalleryImage(page: Page): Promise<void> {
  await expect
    .poll(async () =>
      page
        .getByTestId('thumbnail-tile')
        .first()
        .locator('img')
        .evaluate((image) => {
          // SAFETY: the tile markup renders a plain <img> element, so the node
          // Playwright hands back is an HTMLImageElement with currentSrc.
          return (image as HTMLImageElement).currentSrc || image.getAttribute('src')
        })
    )
    .toMatch(/^(blob:|data:|naivault-image:\/\/thumbnail\/)/)

  await expect
    .poll(() =>
      page
        .getByTestId('thumbnail-tile')
        .first()
        .locator('img')
        .evaluate((image) => {
          // SAFETY: the tile markup renders a plain <img> element, so the node
          // Playwright hands back is an HTMLImageElement with naturalWidth.
          return (image as HTMLImageElement).naturalWidth
        })
    )
    .toBeGreaterThan(0)
}

async function seedVisualQaVault(page: Page): Promise<void> {
  await page.evaluate(
    async (pngBytes) => {
      const session = await window.naivault.getSession()
      if (!session) throw new Error('Expected active visual QA session')
      const favorites = await window.naivault.addCategory({
        sessionId: session.id,
        title: 'Visual Favorites'
      })
      const references = await window.naivault.addCategory({
        sessionId: session.id,
        title: 'Reference Set'
      })

      for (let index = 0; index < 16; index += 1) {
        const imageId = `visual-image-${String(index).padStart(2, '0')}`
        const prompt =
          index === 3 ? 'visual qa focal, gallery special' : `visual qa prompt ${index}`
        await window.naivault.insertImage({
          sessionId: session.id,
          imageId,
          metadataCommentJson: JSON.stringify({
            prompt,
            uc: 'low quality, blurry',
            seed: 9000 + index,
            steps: 24,
            width: 24,
            height: 24,
            sampler: 'k_euler',
            cfg_scale: 6,
            prompt_structure: {
              caption: {
                base_caption: prompt,
                char_captions: [{ char_caption: index % 2 === 0 ? 'alice' : 'bob' }]
              }
            }
          }),
          imageType: 'image/png',
          image: new Uint8Array(pngBytes),
          thumbnail: new Uint8Array(pngBytes),
          createdAt: 1_768_478_400 - index * 60
        })
        if (index % 2 === 0) {
          await window.naivault.assignCategory({
            sessionId: session.id,
            imageId,
            categoryId: favorites.categoryId
          })
        }
        if (index % 3 === 0) {
          await window.naivault.assignCategory({
            sessionId: session.id,
            imageId,
            categoryId: references.categoryId
          })
        }
      }
    },
    [...createPng({ width: 24, height: 24, rgb: [226, 102, 104], text: {} })]
  )
}

async function screenshotStep(page: Page, name: string): Promise<string> {
  const filePath = join(visualArtifactDir, `${name}.png`)
  await page.screenshot({ path: filePath, fullPage: true })
  return filePath
}

function createPng({
  width,
  height,
  rgb,
  text
}: {
  width: number
  height: number
  rgb: [number, number, number]
  text: Record<string, string>
}): Buffer {
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])
  const rawRows = Buffer.alloc((width * 3 + 1) * height)
  for (let row = 0; row < height; row += 1) {
    const rowOffset = row * (width * 3 + 1)
    rawRows[rowOffset] = 0
    for (let column = 0; column < width; column += 1) {
      const pixelOffset = rowOffset + 1 + column * 3
      rawRows[pixelOffset] = rgb[0]
      rawRows[pixelOffset + 1] = rgb[1]
      rawRows[pixelOffset + 2] = rgb[2]
    }
  }

  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8
  ihdr[9] = 2
  ihdr[10] = 0
  ihdr[11] = 0
  ihdr[12] = 0

  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    ...Object.entries(text).map(([key, value]) =>
      pngChunk(
        'tEXt',
        Buffer.concat([Buffer.from(key, 'latin1'), Buffer.from([0]), Buffer.from(value)])
      )
    ),
    pngChunk('IDAT', deflateSync(rawRows)),
    pngChunk('IEND', Buffer.alloc(0))
  ])
}

function pngChunk(type: string, data: Buffer): Buffer {
  const typeBytes = Buffer.from(type, 'latin1')
  const length = Buffer.alloc(4)
  length.writeUInt32BE(data.length, 0)
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(Buffer.concat([typeBytes, data])), 0)
  return Buffer.concat([length, typeBytes, data, crc])
}

function crc32(buffer: Buffer): number {
  let crc = 0xffffffff
  for (const byte of buffer) {
    crc ^= byte
    for (let bit = 0; bit < 8; bit += 1) {
      crc = crc & 1 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1
    }
  }
  return (crc ^ 0xffffffff) >>> 0
}
