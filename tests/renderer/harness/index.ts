/**
 * Renderer test harness. Import it before anything under `src/renderer`: the bridge below has
 * to exist when the gallery cache module subscribes to vault change events.
 *
 * - `createFakeVault(seed)` builds an in-memory vault behind a typed fake `NaiVaultApi`.
 *   Reads reflect writes (delete, assign, import, category edits), and `vault.faults` injects
 *   failures, latency and parked calls per IPC method.
 * - `renderApp(route, { vault })` installs that fake as `window.naivault` and mounts `<App/>`.
 *
 * Importing this module also registers per-test setup and teardown for browser stubs and the
 * renderer's module-level stores.
 */
import './bridge'
import '@testing-library/jest-dom/vitest'
import { cleanup, render, screen, within, type RenderResult } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, beforeEach } from 'vitest'
import App from '../../../src/renderer/src/App'
import { clearGalleryCache } from '../../../src/renderer/src/stores/gallery-cache'
import { resetNetworkVaultsDialog } from '../../../src/renderer/src/stores/network-vaults-dialog'
import { setPrivacyMode } from '../../../src/renderer/src/stores/privacy-mode'
import { clearTagsCache } from '../../../src/renderer/src/stores/tags-cache'
import { createFakeVault, type FakeVault, type FakeVaultSeed } from './fake-vault'
import { installBrowserStubs } from './environment'

export {
  activeSession,
  createFakeVault,
  dummyFile,
  dummyImages,
  vaultError,
  type DummyFile,
  type DummyImage,
  type FakeLanVault,
  type FakeNaiVaultApi,
  type FakePairingSeed,
  type FakeVault,
  type FakeVaultSeed
} from './fake-vault'
export { type FaultError, type Hold, type HeldCall } from './faults'

beforeEach(() => {
  installBrowserStubs()
})

afterEach(() => {
  cleanup()
  clearGalleryCache()
  clearTagsCache()
  resetNetworkVaultsDialog()
  setPrivacyMode(false)
  window.localStorage.clear()
  window.location.hash = ''
})

/** Makes `vault.api` the live `window.naivault`, for tests that drive stores directly. */
export function installApi(vault: FakeVault): FakeVault {
  Object.defineProperty(window, 'naivault', {
    configurable: true,
    writable: true,
    value: vault.api
  })
  return vault
}

export interface RenderedApp extends RenderResult {
  vault: FakeVault
  api: FakeVault['api']
  user: UserEvent
}

export function renderApp(
  route = '/items',
  options: { vault?: FakeVault; seed?: FakeVaultSeed } = {}
): RenderedApp {
  const vault = installApi(options.vault ?? createFakeVault(options.seed))
  // HashRouter reads the route from the hash on mount.
  window.location.hash = route
  const user = userEvent.setup()
  const result = render(React.createElement(App))
  return { ...result, vault, api: vault.api, user }
}

/** The mounted thumbnail grid; waits for the first page to land. */
export function findGrid(): Promise<HTMLElement> {
  return screen.findByRole('grid', { name: 'Virtualized thumbnail grid' })
}

/** The grid even while a modal dialog hides it from the accessibility tree. */
export function queryGrid(): HTMLElement | null {
  // Radix marks background elements aria-hidden, which also blanks their accessible names.
  return document.querySelector<HTMLElement>(
    '[role="grid"][aria-label="Virtualized thumbnail grid"]'
  )
}

function gridCells(grid: HTMLElement): HTMLElement[] {
  return within(grid).queryAllByRole('gridcell', { hidden: true })
}

/** A grid tile by image id (tiles are labelled by caption, which tests may not know). */
export function tile(imageId: string): HTMLElement {
  const grid = queryGrid()
  const match = grid && gridCells(grid).find((cell) => cell.dataset.imageId === imageId)
  if (!match) throw new Error(`No grid tile for ${imageId}`)
  return match
}

export function tileIds(): string[] {
  const grid = queryGrid()
  if (!grid) return []
  return gridCells(grid).map((cell) => cell.dataset.imageId ?? '')
}

/** Ids of the tiles the grid marks as selected. */
export function selectedTileIds(): string[] {
  const grid = queryGrid()
  if (!grid) return []
  return gridCells(grid)
    .filter((cell) => cell.getAttribute('aria-selected') === 'true')
    .map((cell) => cell.dataset.imageId ?? '')
}

/** The selection count the toolbar reports; 0 when it shows no badge. */
export function selectedCount(): number {
  const badge = screen.queryByText(/^\d+ selected$/, { selector: '[data-slot=badge]' })
  return badge ? Number.parseInt(badge.textContent ?? '0', 10) : 0
}

/**
 * The label of the image the viewer is showing. The viewer stage labels exactly one image
 * (the current one); cross-fade layers are decorative and unlabelled.
 */
export function viewedImageLabel(): string | null {
  const previous = document.querySelector('button[aria-label="Previous image"]')
  const stage = previous?.parentElement
  if (!stage) return null
  const labelled = [...stage.querySelectorAll('img')].filter((image) => image.alt)
  return labelled[0]?.alt ?? null
}

export function isViewerOpen(): boolean {
  return document.querySelector('button[aria-label="Previous image"]') !== null
}

/** The unlocked shell is mounted, even while a modal dialog hides it. */
export function shellMounted(): boolean {
  return document.querySelector('nav[aria-label="Sections"]') !== null
}

/** Busy-state UI a background revalidation must never flash. */
export function loadingSkeletonVisible(): boolean {
  return screen.queryByRole('status', { name: 'Loading thumbnail gallery' }) !== null
}
