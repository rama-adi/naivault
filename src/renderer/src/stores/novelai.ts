import { create } from 'zustand'
import type { NovelAiDownload } from '../../../shared'

interface NovelAiState {
  /** The NovelAI page was opened this unlock; its webview then stays mounted (warm). */
  visited: boolean
  downloads: NovelAiDownload[]
  /** Downloads that finished while the tray was closed. */
  unseen: number
  trayOpen: boolean
}

const useNovelAiStore = create<NovelAiState>(() => ({
  visited: false,
  downloads: [],
  unseen: 0,
  trayOpen: false
}))

const FINISHED_STATES = new Set<NovelAiDownload['state']>([
  'imported',
  'duplicate',
  'failed',
  'cancelled'
])

export function useNovelAiVisited(): boolean {
  return useNovelAiStore((state) => state.visited)
}

export function markNovelAiVisited(): void {
  if (!useNovelAiStore.getState().visited) useNovelAiStore.setState({ visited: true })
}

/** The shell unmounts on lock; the next unlock starts cold until the page is opened. */
export function resetNovelAiVisited(): void {
  useNovelAiStore.setState({ visited: false })
}

export function useNovelAiDownloads(): NovelAiDownload[] {
  return useNovelAiStore((state) => state.downloads)
}

export function useNovelAiUnseenCount(): number {
  return useNovelAiStore((state) => state.unseen)
}

export function setNovelAiTrayOpen(open: boolean): void {
  useNovelAiStore.setState(open ? { trayOpen: true, unseen: 0 } : { trayOpen: false })
}

export function replaceNovelAiDownloads(downloads: NovelAiDownload[]): void {
  useNovelAiStore.setState({ downloads: sortNewestFirst(downloads) })
}

function upsertDownload(download: NovelAiDownload): void {
  useNovelAiStore.setState((state) => {
    const previous = state.downloads.find((entry) => entry.id === download.id)
    const justFinished =
      FINISHED_STATES.has(download.state) && (!previous || !FINISHED_STATES.has(previous.state))
    const downloads = previous
      ? state.downloads.map((entry) => (entry.id === download.id ? download : entry))
      : [download, ...state.downloads]
    return {
      downloads: sortNewestFirst(downloads),
      unseen: justFinished && !state.trayOpen ? state.unseen + 1 : state.unseen
    }
  })
}

function sortNewestFirst(downloads: NovelAiDownload[]): NovelAiDownload[] {
  return downloads.toSorted((first, second) => second.startedAt.localeCompare(first.startedAt))
}

/**
 * Downloads are tracked by main for the whole app session; subscribe for pushes and
 * hydrate once, so the tray is right even if the page was opened late.
 */
function installNovelAiDownloadListener(): void {
  const api = globalThis.window?.naivault
  if (!api?.onNovelAiDownload || !api.listNovelAiDownloads) return
  api.onNovelAiDownload(upsertDownload)
  void api
    .listNovelAiDownloads()
    .then(replaceNovelAiDownloads)
    .catch(() => undefined)
}

installNovelAiDownloadListener()
