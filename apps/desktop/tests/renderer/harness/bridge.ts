import type { NovelAiDownload, NovelAiFileChooser, VaultChangedEvent } from '../../../src/shared'

/**
 * The gallery cache subscribes to `window.naivault.onVaultChanged` once, when its module is
 * first evaluated. Tests swap the fake API per test, so the subscription has to land on
 * something that outlives any single fake: this hub. Every fake API routes both its own
 * `onVaultChanged` subscriptions and its `emitVaultChanged` calls through it.
 *
 * This module must be evaluated before any renderer module; `harness/index.tsx` imports it
 * first, and test files import the harness before anything under `src/renderer`.
 */
type VaultChangedListener = (event: VaultChangedEvent) => void

const vaultChangedListeners = new Set<VaultChangedListener>()

export function subscribeVaultChanged(listener: VaultChangedListener): () => void {
  vaultChangedListeners.add(listener)
  return () => {
    vaultChangedListeners.delete(listener)
  }
}

export function emitVaultChangedToHub(event: VaultChangedEvent): void {
  for (const listener of Array.from(vaultChangedListeners)) listener(event)
}

/** Same idea for the NovelAI download store, which also subscribes at module load. */
type NovelAiDownloadListener = (download: NovelAiDownload) => void

const novelAiDownloadListeners = new Set<NovelAiDownloadListener>()

export function subscribeNovelAiDownload(listener: NovelAiDownloadListener): () => void {
  novelAiDownloadListeners.add(listener)
  return () => {
    novelAiDownloadListeners.delete(listener)
  }
}

export function emitNovelAiDownloadToHub(download: NovelAiDownload): void {
  for (const listener of Array.from(novelAiDownloadListeners)) listener(download)
}

/** And for NovelAI file choosers, which the NovelAI store also subscribes to at load. */
type NovelAiFileChooserListener = (chooser: NovelAiFileChooser) => void

const novelAiFileChooserListeners = new Set<NovelAiFileChooserListener>()

export function subscribeNovelAiFileChooser(listener: NovelAiFileChooserListener): () => void {
  novelAiFileChooserListeners.add(listener)
  return () => {
    novelAiFileChooserListeners.delete(listener)
  }
}

export function emitNovelAiFileChooserToHub(chooser: NovelAiFileChooser): void {
  for (const listener of Array.from(novelAiFileChooserListeners)) listener(chooser)
}

// A placeholder so module-level subscribers find a bridge before the first test installs a fake.
Object.defineProperty(window, 'naivault', {
  configurable: true,
  writable: true,
  value: {
    onVaultChanged: subscribeVaultChanged,
    onNovelAiDownload: subscribeNovelAiDownload,
    onNovelAiFileChooser: subscribeNovelAiFileChooser,
    listNovelAiDownloads: async (): Promise<NovelAiDownload[]> => []
  }
})
