import { create } from 'zustand'
import type { NovelAiDownload, NovelAiFileChooser, NovelAiPage } from '../../../shared'
import { onTabClosed } from './tabs'

/** The page opened a file chooser; the vault pick (or the system dialog) answers it. */
export interface NovelAiPickerRequest {
  kind: 'chooser'
  chooser: NovelAiFileChooser
}

/** A NovelAI tool opened in a shell tab. Each one has its own webview. */
export interface NovelAiGuest {
  tabId: string
  page: NovelAiPage
}

interface NovelAiState {
  /**
   * Tools opened this unlock, in opening order; each keeps its webview mounted (warm) until
   * its tab closes. The order never changes, so no webview is ever moved in the DOM.
   */
  visited: NovelAiGuest[]
  picker: NovelAiPickerRequest | null
  /** Bumped to ask the showing webview to take keyboard focus. */
  focusRequest: number
  downloads: NovelAiDownload[]
  /** Downloads that finished while the tray was closed. */
  unseen: number
  trayOpen: boolean
}

const useNovelAiStore = create<NovelAiState>(() => ({
  visited: [],
  picker: null,
  focusRequest: 0,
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

export function useNovelAiVisited(): NovelAiGuest[] {
  return useNovelAiStore((state) => state.visited)
}

export function novelAiGuestKey(guest: NovelAiGuest): string {
  return `${guest.tabId}:${guest.page}`
}

/** Marks a tool opened in a tab, so its webview mounts and then stays warm. */
export function markNovelAiVisited(tabId: string, page: NovelAiPage): void {
  const { visited } = useNovelAiStore.getState()
  if (visited.some((guest) => guest.tabId === tabId && guest.page === page)) return
  useNovelAiStore.setState({ visited: [...visited, { tabId, page }] })
}

/** The shell unmounts on lock; the next unlock starts cold until the page is opened. */
export function resetNovelAiVisited(): void {
  useNovelAiStore.setState({ visited: [], picker: null })
}

onTabClosed((tabId) => {
  const { visited } = useNovelAiStore.getState()
  if (!visited.some((guest) => guest.tabId === tabId)) return
  useNovelAiStore.setState({ visited: visited.filter((guest) => guest.tabId !== tabId) })
})

export function useNovelAiPicker(): NovelAiPickerRequest | null {
  return useNovelAiStore((state) => state.picker)
}

export function openNovelAiPicker(request: NovelAiPickerRequest): void {
  useNovelAiStore.setState({ picker: request })
}

export function closeNovelAiPicker(): void {
  useNovelAiStore.setState({ picker: null })
}

export function useNovelAiFocusRequest(): number {
  return useNovelAiStore((state) => state.focusRequest)
}

export function requestNovelAiFocus(): void {
  useNovelAiStore.setState((state) => ({ focusRequest: state.focusRequest + 1 }))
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

/**
 * File choosers only open from the webview the user is looking at. A newer one replaces
 * an unanswered older one (main ignores answers to superseded choosers).
 */
function installNovelAiFileChooserListener(): void {
  const api = globalThis.window?.naivault
  if (!api?.onNovelAiFileChooser) return
  api.onNovelAiFileChooser((chooser) => openNovelAiPicker({ kind: 'chooser', chooser }))
}

installNovelAiFileChooserListener()
