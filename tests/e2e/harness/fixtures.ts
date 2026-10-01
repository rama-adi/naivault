import {
  _electron as electron,
  expect,
  test as base,
  type ElectronApplication,
  type Locator,
  type Page
} from '@playwright/test'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import type { VaultSession } from '../../../src/shared'
import { createPng, DUMMY_PALETTE, dummyPrompt, novelAiComment } from './dummy-data'
import { Faults } from './faults'
import { BulkIngest, Gallery, LockedScreen, Settings, Toasts, gotoRoute } from './pages'

export interface SeedOptions {
  images: number
  /** Image `i` joins category `i % (categories.length + 1)`; the last bucket stays uncategorized. */
  categories?: string[]
  /** Overrides the caption of specific image indexes, e.g. `{ 13: 'needle' }`. */
  prompts?: Record<number, string>
}

export interface SeededCategory {
  id: string
  title: string
  imageCount: number
}

export interface SeedSummary {
  session: VaultSession
  imageIds: string[]
  categories: SeededCategory[]
  uncategorized: number
}

export interface VaultOptions {
  name?: string
  password?: string
}

interface SeedImage {
  imageId: string
  comment: string
  variant: number
  createdAt: number
  category: number | null
}

interface SeedPayload {
  images: SeedImage[]
  categories: string[]
  variants: number[][]
}

/**
 * One running NaiVault instance with a private sandbox directory and Electron
 * profile. Nothing it launches can see the developer's real vaults: the main
 * process refuses vault and dialog paths outside `sandbox`.
 */
export class NaiVaultApp {
  readonly faults = new Faults(() => this.app)
  readonly pageErrors: string[] = []
  /** Main-process stdout/stderr across every launch, attached to failing tests. */
  readonly mainLog: string[] = []
  private electronApp: ElectronApplication | null = null
  private window: Page | null = null

  constructor(readonly sandbox: string) {}

  get app(): ElectronApplication {
    if (!this.electronApp) throw new Error('NaiVault is not running')
    return this.electronApp
  }

  get page(): Page {
    if (!this.window) throw new Error('NaiVault has no window')
    return this.window
  }

  get locked(): LockedScreen {
    return new LockedScreen(this.page)
  }

  get gallery(): Gallery {
    return new Gallery(this.page)
  }

  get settings(): Settings {
    return new Settings(this.page)
  }

  get toasts(): Toasts {
    return new Toasts(this.page)
  }

  /** The current page's title, rendered in the detail sidebar. */
  get pageTitle(): Locator {
    return this.page.getByTestId('page-title')
  }

  get bulkIngest(): BulkIngest {
    return new BulkIngest(this.page)
  }

  get profileDir(): string {
    return join(this.sandbox, 'profile')
  }

  vaultPath(name = 'e2e'): string {
    return join(this.sandbox, 'vaults', `${name}.naivl`)
  }

  async launch(): Promise<void> {
    await mkdir(join(this.sandbox, 'vaults'), { recursive: true })
    const env = { ...process.env }
    delete env['ELECTRON_RENDERER_URL']
    delete env['ELECTRON_RUN_AS_NODE']
    this.electronApp = await electron.launch({
      args: ['.', `--user-data-dir=${this.profileDir}`],
      cwd: process.cwd(),
      env: {
        ...env,
        NODE_ENV: 'test',
        NAIVAULT_E2E_HARNESS: '1',
        NAIVAULT_E2E_SANDBOX: this.sandbox
      }
    })
    const child = this.electronApp.process()
    child.stdout?.on('data', (chunk: Buffer) => this.mainLog.push(chunk.toString()))
    child.stderr?.on('data', (chunk: Buffer) => this.mainLog.push(chunk.toString()))
    child.once('exit', (code, signal) =>
      this.mainLog.push(`[main exited code=${code} signal=${signal}]\n`)
    )
    this.window = await this.electronApp.firstWindow()
    await this.ignoreOsPointer()
    this.window.on('pageerror', (error) => this.pageErrors.push(error.message))
    if (!(await this.faults.installed())) {
      throw new Error(
        'The e2e harness did not install; is out/ stale? Run `npx electron-vite build`.'
      )
    }
    await this.page.waitForLoadState('domcontentloaded')
  }

  /**
   * Test windows open on the real desktop, where the physical mouse cursor can rest over
   * them. Whenever another test window opens over this one or closes off it, macOS sends
   * a real mouse exit/enter/move at the cursor's position. Radix reads that as the
   * pointer leaving an open submenu away from it and closes the submenu mid-click.
   * Playwright drives input over CDP, which bypasses the OS window, so click-through
   * windows lose only those stray physical events.
   */
  private async ignoreOsPointer(): Promise<void> {
    await this.app.evaluate(({ app, BrowserWindow }) => {
      for (const window of BrowserWindow.getAllWindows()) window.setIgnoreMouseEvents(true)
      app.on('browser-window-created', (_event, window) => window.setIgnoreMouseEvents(true))
    })
  }

  /** Quits the app (closing the vault the way a user quit does) and starts it on the same profile. */
  async restart(): Promise<void> {
    await this.close()
    await this.launch()
  }

  async close(): Promise<void> {
    const app = this.electronApp
    this.electronApp = null
    this.window = null
    await app?.close()
  }

  /** Creates and unlocks a vault through the preload API, bypassing the create dialog. */
  async createVault(options: VaultOptions = {}): Promise<VaultSession> {
    const vaultPath = this.vaultPath(options.name)
    return this.page.evaluate(
      ({ path, password }) =>
        window.naivault.createVault({
          vaultPath: path,
          lockMode: password ? 'password' : 'open',
          password
        }),
      { path: vaultPath, password: options.password }
    )
  }

  /** Inserts deterministic NovelAI-style images and categories into the active session. */
  async seedVault(options: SeedOptions): Promise<SeedSummary> {
    const categories = options.categories ?? []
    const bucketCount = categories.length + 1
    const baseCreatedAt = Math.floor(Date.UTC(2026, 0, 15) / 1000)
    const images: SeedImage[] = Array.from({ length: options.images }, (_, index) => {
      const bucket = index % bucketCount
      return {
        imageId: `seed-${String(index).padStart(5, '0')}`,
        comment: novelAiComment(index, options.prompts?.[index] ?? dummyPrompt(index)),
        variant: index % DUMMY_PALETTE.length,
        createdAt: baseCreatedAt - index * 60,
        category: bucket < categories.length ? bucket : null
      }
    })
    const payload: SeedPayload = {
      images,
      categories,
      variants: DUMMY_PALETTE.map((rgb) => [...createPng({ width: 32, height: 32, rgb })])
    }

    const seeded = await this.page.evaluate(async (seed: SeedPayload) => {
      const session = await window.naivault.getSession()
      if (!session) throw new Error('seedVault needs an unlocked session')
      const categoryIds: string[] = []
      for (const title of seed.categories) {
        const { categoryId } = await window.naivault.addCategory({ sessionId: session.id, title })
        categoryIds.push(categoryId)
      }
      const variants = seed.variants.map((bytes) => new Uint8Array(bytes))
      const batchSize = 24
      for (let start = 0; start < seed.images.length; start += batchSize) {
        await Promise.all(
          seed.images.slice(start, start + batchSize).map(async (image) => {
            const png = variants[image.variant]
            await window.naivault.insertImage({
              sessionId: session.id,
              imageId: image.imageId,
              metadataCommentJson: image.comment,
              imageType: 'image/png',
              image: png,
              thumbnail: png,
              createdAt: image.createdAt
            })
            if (image.category !== null) {
              await window.naivault.assignCategory({
                sessionId: session.id,
                imageId: image.imageId,
                categoryId: categoryIds[image.category]
              })
            }
          })
        )
      }
      return { session, categoryIds }
    }, payload)

    return {
      session: seeded.session,
      imageIds: images.map((image) => image.imageId),
      categories: categories.map((title, index) => ({
        id: seeded.categoryIds[index],
        title,
        imageCount: images.filter((image) => image.category === index).length
      })),
      uncategorized: images.filter((image) => image.category === null).length
    }
  }

  /**
   * The common starting point: a fresh vault seeded with dummy data, the
   * renderer reloaded onto it, and the All Items gallery fully hydrated.
   */
  async openSeededVault(options: SeedOptions & VaultOptions): Promise<SeedSummary> {
    await this.createVault(options)
    const summary = await this.seedVault(options)
    await this.page.reload()
    await gotoRoute(this.page, '/items')
    await this.gallery.expectItemCount(options.images)
    return summary
  }

  /** Ground truth straight from the backend, independent of what the renderer shows. */
  async backendImageCount(): Promise<number> {
    return this.page.evaluate(async () => {
      const session = await window.naivault.getSession()
      if (!session) throw new Error('No active session')
      const page = await window.naivault.loadThumbnailPage({
        sessionId: session.id,
        limit: 1,
        includeThumbnailBytes: false
      })
      return page.total ?? page.items.length
    })
  }

  async backendCategoryCounts(): Promise<Record<string, number>> {
    return this.page.evaluate(async () => {
      const session = await window.naivault.getSession()
      if (!session) throw new Error('No active session')
      const categories = await window.naivault.loadCategories(session.id)
      const counts: Record<string, number> = {}
      for (const category of categories) {
        const page = await window.naivault.loadThumbnailPage({
          sessionId: session.id,
          categoryId: category.id,
          limit: 1,
          includeThumbnailBytes: false
        })
        counts[category.title] = page.total ?? page.items.length
      }
      return counts
    })
  }
}

export interface NaiVaultFixtures {
  naivault: NaiVaultApp
}

export const test = base.extend<NaiVaultFixtures>({
  // Playwright requires the destructuring pattern even when no fixtures are used.
  // eslint-disable-next-line no-empty-pattern
  // `provide` is Playwright's fixture callback (usually named `use`, which trips the
  // React hooks lint rule).
  // eslint-disable-next-line no-empty-pattern -- Playwright resolves fixtures from this pattern
  naivault: async ({}, provide, testInfo) => {
    const sandbox = await mkdtemp(join(tmpdir(), 'naivault-e2e-'))
    const naivault = new NaiVaultApp(sandbox)
    try {
      await naivault.launch()
      await naivault.locked.ready()
      await provide(naivault)
      // Recoverable faults must surface as UI state, never as uncaught renderer errors.
      expect(naivault.pageErrors, 'uncaught renderer errors').toEqual([])
    } finally {
      await naivault.close().catch(() => undefined)
      if (testInfo.status !== testInfo.expectedStatus && naivault.mainLog.length > 0) {
        await testInfo.attach('main-process.log', { body: naivault.mainLog.join('') })
      }
      if (testInfo.status === testInfo.expectedStatus) {
        await rm(sandbox, { recursive: true, force: true })
      } else {
        testInfo.annotations.push({ type: 'sandbox', description: sandbox })
      }
    }
  }
})

export { expect }
