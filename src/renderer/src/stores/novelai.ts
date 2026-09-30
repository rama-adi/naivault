import { create } from 'zustand'
import type { NovelAiDownload, NovelAiFileChooser, NovelAiPage } from '../../../shared'

/** Why the vault image picker is open over the NovelAI page. */
export type NovelAiPickerRequest =
  /** The top bar's insert button: send the pick to that page. */
  | { kind: 'insert'; page: NovelAiPage }
  /** The page opened a file chooser; the pick (or the system dialog) answers it. */
  | { kind: 'chooser'; chooser: NovelAiFileChooser }

interface NovelAiState {
  /** Tools opened this unlock; each keeps its webview mounted (warm) once opened. */
  visited: NovelAiPage[]
  page: NovelAiPage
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
  page: 'image',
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

export function useNovelAiVisited(): NovelAiPage[] {
  return useNovelAiStore((state) => state.visited)
}

export function useNovelAiPage(): NovelAiPage {
  return useNovelAiStore((state) => state.page)
}

/** Marks the showing tool opened, so its webview mounts and then stays warm. */
export function markNovelAiVisited(): void {
  const { visited, page } = useNovelAiStore.getState()
  if (!visited.includes(page)) useNovelAiStore.setState({ visited: [...visited, page] })
}

export function setNovelAiPage(page: NovelAiPage): void {
  const { visited } = useNovelAiStore.getState()
  useNovelAiStore.setState({
    page,
    visited: visited.includes(page) ? visited : [...visited, page]
  })
}

/** The shell unmounts on lock; the next unlock starts cold until the page is opened. */
export function resetNovelAiVisited(): void {
  useNovelAiStore.setState({ visited: [], page: 'image', picker: null })
}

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
