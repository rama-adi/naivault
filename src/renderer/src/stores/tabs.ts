import { createPath, parsePath, type Navigator, type To } from 'react-router-dom'
import { create } from 'zustand'
import {
  isNovelAiLocation,
  locationForVaultSwitch,
  recallVaultTab,
  rememberVaultTab,
  sectionRoot,
  forgetTabViews,
  type TabHistory
} from '../lib/vault-view-memory'

/** One entry in a tab's own back/forward history; shaped like a router location. */
export interface TabEntry {
  pathname: string
  search: string
  hash: string
  state: unknown
  key: string
}

export type TabNavigationType = 'POP' | 'PUSH' | 'REPLACE'

/**
 * A shell tab: a page of the active vault with its own history, kept mounted while other
 * tabs show so it keeps its state (filters, selection, scroll, a NovelAI session).
 */
export interface ShellTab {
  id: string
  entries: TabEntry[]
  index: number
  /** How the current entry was reached, for the tab's router. */
  action: TabNavigationType
}

interface TabsState {
  tabs: ShellTab[]
  activeTabId: string | null
}

export const DEFAULT_TAB_LOCATION = '/items'
const CLOSED_TABS_LIMIT = 10

const useTabsStore = create<TabsState>(() => ({ tabs: [], activeTabId: null }))

/** Recently closed tabs, newest last, for Reopen Closed Tab. */
let closedTabs: Array<{ history: TabHistory; position: number }> = []
const closedListeners = new Set<(tabId: string) => void>()
let nextTabNumber = 0

export function useTabs(): ShellTab[] {
  return useTabsStore((state) => state.tabs)
}

export function useActiveTabId(): string | null {
  return useTabsStore((state) => state.activeTabId)
}

export function useActiveTab(): ShellTab | null {
  return useTabsStore((state) => state.tabs.find((tab) => tab.id === state.activeTabId) ?? null)
}

export function getTabsState(): TabsState {
  return useTabsStore.getState()
}

export function currentEntry(tab: ShellTab): TabEntry {
  return tab.entries[tab.index]
}

export function entryPath(entry: Pick<TabEntry, 'pathname' | 'search' | 'hash'>): string {
  return createPath(entry)
}

/** Lets stores that keep per-tab state (gallery views, webviews) drop it when a tab closes. */
export function onTabClosed(listener: (tabId: string) => void): () => void {
  closedListeners.add(listener)
  return () => closedListeners.delete(listener)
}

/** Opens the first tab at `location` if there is none yet. */
export function ensureInitialTab(location: string): void {
  if (useTabsStore.getState().tabs.length > 0) return
  const tab = createTab({ entries: [location], index: 0 })
  useTabsStore.setState({ tabs: [tab], activeTabId: tab.id })
}

/**
 * Opens a tab next to the active one (or at the end). A background tab leaves the current
 * one showing, like a modifier-click in a browser.
 */
export function openTab(
  location: string = DEFAULT_TAB_LOCATION,
  { activate = true }: { activate?: boolean } = {}
): string {
  const tab = createTab({ entries: [location], index: 0 })
  useTabsStore.setState((state) => {
    const tabs = [...state.tabs]
    const activeIndex = tabs.findIndex((candidate) => candidate.id === state.activeTabId)
    tabs.splice(activeIndex < 0 ? tabs.length : activeIndex + 1, 0, tab)
    return { tabs, activeTabId: activate || !state.activeTabId ? tab.id : state.activeTabId }
  })
  return tab.id
}

export function duplicateTab(tabId: string): void {
  const source = findTab(tabId)
  if (!source) return
  const tab = createTab(historyOf(source))
  useTabsStore.setState((state) => {
    const tabs = [...state.tabs]
    tabs.splice(tabs.findIndex((candidate) => candidate.id === tabId) + 1, 0, tab)
    return { tabs, activeTabId: tab.id }
  })
}

export function activateTab(tabId: string): void {
  if (!findTab(tabId)) return
  useTabsStore.setState({ activeTabId: tabId })
}

/** Moves to the next (`1`) or previous (`-1`) tab, wrapping around. */
export function activateAdjacentTab(delta: 1 | -1): void {
  const { tabs, activeTabId } = useTabsStore.getState()
  if (tabs.length < 2) return
  const index = tabs.findIndex((tab) => tab.id === activeTabId)
  const next = tabs[(index + delta + tabs.length) % tabs.length]
  useTabsStore.setState({ activeTabId: next.id })
}

/**
 * Closes a tab. The last tab never closes: the shell always shows a page. Closing the active
 * tab shows its right neighbour, else its left one.
 */
export function closeTab(tabId: string): void {
  closeTabs([tabId])
}

export function closeOtherTabs(tabId: string): void {
  closeTabs(
    useTabsStore
      .getState()
      .tabs.filter((tab) => tab.id !== tabId)
      .map((tab) => tab.id),
    tabId
  )
}

export function closeTabsToTheRight(tabId: string): void {
  const { tabs } = useTabsStore.getState()
  const index = tabs.findIndex((tab) => tab.id === tabId)
  if (index < 0) return
  closeTabs(
    tabs.slice(index + 1).map((tab) => tab.id),
    tabId
  )
}

function closeTabs(tabIds: string[], keepActive?: string): void {
  const state = useTabsStore.getState()
  const closing = new Set(tabIds.filter((tabId) => findTab(tabId)))
  if (closing.size === 0 || closing.size >= state.tabs.length) return

  const remaining = state.tabs.filter((tab) => !closing.has(tab.id))
  let activeTabId = keepActive ?? state.activeTabId
  if (!activeTabId || closing.has(activeTabId)) {
    const index = state.tabs.findIndex((tab) => tab.id === state.activeTabId)
    const right = state.tabs.slice(index + 1).find((tab) => !closing.has(tab.id))
    const left = state.tabs
      .slice(0, index)
      .reverse()
      .find((tab) => !closing.has(tab.id))
    activeTabId = (right ?? left ?? remaining[0]).id
  }

  state.tabs.forEach((tab, position) => {
    if (!closing.has(tab.id)) return
    closedTabs.push({ history: historyOf(tab), position })
  })
  closedTabs = closedTabs.slice(-CLOSED_TABS_LIMIT)

  useTabsStore.setState({ tabs: remaining, activeTabId })
  for (const tabId of closing) {
    forgetTabViews(tabId)
    for (const listener of closedListeners) listener(tabId)
  }
}

export function canReopenClosedTab(): boolean {
  return closedTabs.length > 0
}

export function reopenClosedTab(): void {
  const closed = closedTabs.pop()
  if (!closed) return
  const tab = createTab(closed.history)
  useTabsStore.setState((state) => {
    const tabs = [...state.tabs]
    tabs.splice(Math.min(closed.position, tabs.length), 0, tab)
    return { tabs, activeTabId: tab.id }
  })
}

/** Drag-reordering: puts `tabId` at `toIndex` among the tabs. */
export function moveTab(tabId: string, toIndex: number): void {
  useTabsStore.setState((state) => {
    const from = state.tabs.findIndex((tab) => tab.id === tabId)
    if (from < 0) return state
    const tabs = [...state.tabs]
    const [tab] = tabs.splice(from, 1)
    tabs.splice(Math.max(0, Math.min(toIndex, tabs.length)), 0, tab)
    return { tabs }
  })
}

/** Pushes (or replaces) an entry in one tab's history. */
export function navigateTab(
  tabId: string,
  to: To,
  { replace = false, state = null }: { replace?: boolean; state?: unknown } = {}
): void {
  updateTab(tabId, (tab) => {
    const entry = createEntry(to, state)
    if (replace) {
      const entries = [...tab.entries]
      entries[tab.index] = entry
      return { ...tab, entries, action: 'REPLACE' }
    }
    return {
      ...tab,
      entries: [...tab.entries.slice(0, tab.index + 1), entry],
      index: tab.index + 1,
      action: 'PUSH'
    }
  })
}

/** Back (`-1`) and forward (`1`) within one tab. */
export function goTab(tabId: string, delta: number): void {
  updateTab(tabId, (tab) => {
    const index = Math.max(0, Math.min(tab.index + delta, tab.entries.length - 1))
    return index === tab.index ? tab : { ...tab, index, action: 'POP' }
  })
}

/** A router navigator bound to one tab: links and `navigate()` inside it move that tab only. */
export function createTabNavigator(tabId: string): Navigator {
  return {
    createHref: (to) => `#${typeof to === 'string' ? to : createPath(to)}`,
    go: (delta) => goTab(tabId, delta),
    push: (to, state) => navigateTab(tabId, to, { state }),
    replace: (to, state) => navigateTab(tabId, to, { replace: true, state })
  }
}

/**
 * The active vault changed. Each tab keeps the history it had in the outgoing vault for when
 * that vault shows again, and takes the one it had in the incoming vault, or on a first visit
 * its section without vault-specific parts (ids, search). NovelAI tabs stay where they are:
 * every vault shares their webviews.
 */
export function retargetTabsForVault(previousVaultId: string | null, nextVaultId: string): void {
  useTabsStore.setState((state) => ({
    tabs: state.tabs.map((tab) => {
      const history = historyOf(tab)
      const current = history.entries[history.index]
      if (previousVaultId) rememberVaultTab(previousVaultId, tab.id, history)
      if (isNovelAiLocation(current)) {
        // Entries behind the webview may name the outgoing vault's categories.
        return {
          ...tab,
          entries: tab.entries.map((entry) =>
            isNovelAiLocation(entryPath(entry)) ? entry : createEntry(sectionRoot(entryPath(entry)))
          )
        }
      }
      const remembered = recallVaultTab(nextVaultId, tab.id)
      const next = remembered ?? {
        entries: [locationForVaultSwitch(current, undefined)],
        index: 0
      }
      return {
        ...tab,
        entries: next.entries.map((entry) => createEntry(entry)),
        index: next.index,
        action: 'REPLACE' as const
      }
    })
  }))
}

/** The last vault closed: the next unlock starts with one fresh tab. */
export function resetTabs(): void {
  closedTabs = []
  const { tabs } = useTabsStore.getState()
  useTabsStore.setState({ tabs: [], activeTabId: null })
  for (const tab of tabs) {
    for (const listener of closedListeners) listener(tab.id)
  }
}

function findTab(tabId: string): ShellTab | undefined {
  return useTabsStore.getState().tabs.find((tab) => tab.id === tabId)
}

function updateTab(tabId: string, update: (tab: ShellTab) => ShellTab): void {
  useTabsStore.setState((state) => {
    let changed = false
    const tabs = state.tabs.map((tab) => {
      if (tab.id !== tabId) return tab
      const next = update(tab)
      if (next !== tab) changed = true
      return next
    })
    return changed ? { tabs } : state
  })
}

function historyOf(tab: ShellTab): TabHistory {
  return { entries: tab.entries.map(entryPath), index: tab.index }
}

function createTab(history: TabHistory): ShellTab {
  nextTabNumber += 1
  return {
    id: `tab-${nextTabNumber}`,
    entries: history.entries.map((entry) => createEntry(entry)),
    index: history.index,
    action: 'POP'
  }
}

function createEntry(to: To, state: unknown = null): TabEntry {
  const path = typeof to === 'string' ? parsePath(to) : to
  return {
    pathname: path.pathname || '/',
    search: path.search ?? '',
    hash: path.hash ?? '',
    state,
    key: Math.random().toString(36).slice(2, 10)
  }
}
