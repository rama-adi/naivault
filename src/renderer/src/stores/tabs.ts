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
import {
  forgetTabState,
  restoreTabState,
  snapshotTabState,
  type TabStateSnapshot
} from './tab-state'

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

/**
 * Two tabs snapped side by side. The pair shows whenever either of its tabs is active and
 * sits next to each other in the strip, left then right.
 */
export interface SplitPair {
  left: string
  right: string
  /** The left pane's share of the width. */
  ratio: number
}

export type SplitSide = 'left' | 'right'

interface TabsState {
  tabs: ShellTab[]
  activeTabId: string | null
  splits: SplitPair[]
  /** Most recently active first, for picking a partner when a tab snaps beside itself. */
  recent: string[]
}

export const DEFAULT_TAB_LOCATION = '/items'
const CLOSED_TABS_LIMIT = 10
export const SPLIT_RATIO_MIN = 0.2
export const SPLIT_RATIO_MAX = 0.8

const emptyTabsState = (): TabsState => ({ tabs: [], activeTabId: null, splits: [], recent: [] })

const useTabsStore = create<TabsState>(() => emptyTabsState())

/** Recently closed tabs, newest last, for Reopen Closed Tab. */
let closedTabs: Array<{ history: TabHistory; position: number; state: TabStateSnapshot }> = []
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

/** The split pair showing, if the active tab is snapped beside another. */
export function useActiveSplit(): SplitPair | null {
  return useTabsStore((state) => splitOf(state.splits, state.activeTabId) ?? null)
}

export function useSplits(): SplitPair[] {
  return useTabsStore((state) => state.splits)
}

export function splitOf(splits: SplitPair[], tabId: string | null): SplitPair | undefined {
  if (!tabId) return undefined
  return splits.find((pair) => pair.left === tabId || pair.right === tabId)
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
  useTabsStore.setState({ tabs: [tab], activeTabId: tab.id, recent: [tab.id] })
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
    const next = { tabs: keepPairsTogether(tabs, state.splits) }
    return activate || !state.activeTabId ? { ...next, ...activation(state, tab.id) } : next
  })
  return tab.id
}

export function duplicateTab(tabId: string): string | null {
  const source = findTab(tabId)
  if (!source) return null
  const tab = createTab(historyOf(source))
  // The copy starts where the original is: same sidebar, gallery mode, selection, scroll.
  restoreTabState(tab.id, snapshotTabState(tabId))
  useTabsStore.setState((state) => {
    const tabs = [...state.tabs]
    tabs.splice(tabs.findIndex((candidate) => candidate.id === tabId) + 1, 0, tab)
    return { tabs: keepPairsTogether(tabs, state.splits), ...activation(state, tab.id) }
  })
  return tab.id
}

export function activateTab(tabId: string): void {
  if (!findTab(tabId)) return
  useTabsStore.setState((state) => (state.activeTabId === tabId ? state : activation(state, tabId)))
}

/** Moves to the next (`1`) or previous (`-1`) tab, wrapping around. */
export function activateAdjacentTab(delta: 1 | -1): void {
  const { tabs, activeTabId } = useTabsStore.getState()
  if (tabs.length < 2) return
  const index = tabs.findIndex((tab) => tab.id === activeTabId)
  const next = tabs[(index + delta + tabs.length) % tabs.length]
  activateTab(next.id)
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
    closedTabs.push({ history: historyOf(tab), position, state: snapshotTabState(tab.id) })
  })
  closedTabs = closedTabs.slice(-CLOSED_TABS_LIMIT)

  // A pair that loses a tab comes apart; the other tab stays open on its own.
  useTabsStore.setState({
    tabs: remaining,
    splits: state.splits.filter((pair) => !closing.has(pair.left) && !closing.has(pair.right)),
    ...activation({ ...state, recent: state.recent.filter((id) => !closing.has(id)) }, activeTabId)
  })
  for (const tabId of closing) {
    forgetTabViews(tabId)
    forgetTabState(tabId)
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
  restoreTabState(tab.id, closed.state)
  useTabsStore.setState((state) => {
    const tabs = [...state.tabs]
    tabs.splice(Math.min(closed.position, tabs.length), 0, tab)
    return { tabs: keepPairsTogether(tabs, state.splits), ...activation(state, tab.id) }
  })
}

/**
 * Drag-reordering: puts `tabId` at `toIndex` among the tabs. A snapped pair moves as one, and
 * nothing lands between its two tabs.
 */
export function moveTab(tabId: string, toIndex: number): void {
  useTabsStore.setState((state) => {
    const from = state.tabs.findIndex((tab) => tab.id === tabId)
    if (from < 0) return state
    // Place the dragged tab as asked, then put its whole pair before the same neighbour.
    const simulated = state.tabs.filter((tab) => tab.id !== tabId)
    simulated.splice(Math.max(0, Math.min(toIndex, simulated.length)), 0, state.tabs[from])
    const pair = splitOf(state.splits, tabId)
    const moving = new Set(pair ? [pair.left, pair.right] : [tabId])
    const after = simulated.slice(simulated.indexOf(state.tabs[from]) + 1)
    const anchor = after.find((tab) => !moving.has(tab.id))
    const unit = state.tabs.filter((tab) => moving.has(tab.id))
    const rest = state.tabs.filter((tab) => !moving.has(tab.id))
    rest.splice(anchor ? rest.indexOf(anchor) : rest.length, 0, ...unit)
    return { tabs: keepPairsTogether(rest, state.splits) }
  })
}

/**
 * Snaps `tabId` to one side of the page. Beside a single tab, that tab takes the other side;
 * in a split, `tabId` replaces that side's tab. A tab snapped beside itself pairs with the
 * tab used before it, or a copy of itself when it is the only one.
 */
export function snapTab(tabId: string, side: SplitSide): void {
  const state = useTabsStore.getState()
  if (!findTab(tabId)) return
  const showing = splitOf(state.splits, state.activeTabId)
  if (showing) {
    const current = side === 'left' ? showing.left : showing.right
    const other = side === 'left' ? showing.right : showing.left
    if (current === tabId) return activateTab(tabId)
    if (other === tabId) return swapSplit(tabId)
    setPair({ ...showing, [side]: tabId }, tabId)
    return
  }

  let partner = state.activeTabId !== tabId ? state.activeTabId : null
  partner ??= state.recent.find((id) => id !== tabId && findTab(id)) ?? null
  partner ??= duplicateTab(tabId)
  if (!partner) return
  const pair =
    side === 'left'
      ? { left: tabId, right: partner, ratio: 0.5 }
      : { left: partner, right: tabId, ratio: 0.5 }
  setPair(pair, tabId)
}

/** Shows two tabs as `pair`, dropping any pair either one belonged to. */
function setPair(pair: SplitPair, activeTabId: string): void {
  useTabsStore.setState((state) => {
    const members = new Set([pair.left, pair.right])
    const splits = [
      ...state.splits.filter((other) => !members.has(other.left) && !members.has(other.right)),
      pair
    ]
    return {
      splits,
      tabs: keepPairsTogether(state.tabs, splits),
      ...activation(state, activeTabId)
    }
  })
}

/** Separates a snapped pair; both tabs stay open. */
export function unsplitTab(tabId: string): void {
  useTabsStore.setState((state) => {
    const pair = splitOf(state.splits, tabId)
    return pair ? { splits: state.splits.filter((other) => other !== pair) } : state
  })
}

export function swapSplit(tabId: string): void {
  updateSplit(tabId, (pair) => ({ left: pair.right, right: pair.left, ratio: 1 - pair.ratio }))
  useTabsStore.setState((state) => ({ tabs: keepPairsTogether(state.tabs, state.splits) }))
  activateTab(tabId)
}

export function setSplitRatio(tabId: string, ratio: number): void {
  const clamped = Math.min(SPLIT_RATIO_MAX, Math.max(SPLIT_RATIO_MIN, ratio))
  updateSplit(tabId, (pair) => (pair.ratio === clamped ? pair : { ...pair, ratio: clamped }))
}

/**
 * Splits the page with the active tab staying put: the tab used before it (or a copy of it)
 * opens on `side`, as VSCode's Split Editor does.
 */
export function splitActiveTab(side: SplitSide): void {
  const state = useTabsStore.getState()
  const active = state.activeTabId
  if (!active || splitOf(state.splits, active)) return
  const partner =
    state.recent.find((id) => id !== active && findTab(id) && !splitOf(state.splits, id)) ??
    duplicateTab(active)
  if (!partner) return
  setPair(
    side === 'right'
      ? { left: active, right: partner, ratio: 0.5 }
      : { left: partner, right: active, ratio: 0.5 },
    active
  )
}

/** ⌘\: separates the showing pair, or splits the active tab to the right. */
export function toggleSplit(): void {
  const { activeTabId, splits } = useTabsStore.getState()
  if (!activeTabId) return
  if (splitOf(splits, activeTabId)) unsplitTab(activeTabId)
  else splitActiveTab('right')
}

function updateSplit(tabId: string, update: (pair: SplitPair) => SplitPair): void {
  useTabsStore.setState((state) => {
    const pair = splitOf(state.splits, tabId)
    if (!pair) return state
    const next = update(pair)
    return next === pair
      ? state
      : { splits: state.splits.map((other) => (other === pair ? next : other)) }
  })
}

function activation(state: TabsState, tabId: string): Pick<TabsState, 'activeTabId' | 'recent'> {
  return { activeTabId: tabId, recent: [tabId, ...state.recent.filter((id) => id !== tabId)] }
}

/** Puts each pair's right tab straight after its left one, where the left one is. */
function keepPairsTogether(tabs: ShellTab[], splits: SplitPair[]): ShellTab[] {
  if (splits.length === 0) return tabs
  const byId = new Map(tabs.map((tab) => [tab.id, tab]))
  const placed = new Set<string>()
  const ordered: ShellTab[] = []
  for (const tab of tabs) {
    if (placed.has(tab.id)) continue
    const pair = splitOf(splits, tab.id)
    const members = pair ? [pair.left, pair.right] : [tab.id]
    for (const id of members) {
      const member = byId.get(id)
      if (!member || placed.has(id)) continue
      placed.add(id)
      ordered.push(member)
    }
  }
  return ordered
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
  useTabsStore.setState(emptyTabsState())
  for (const tab of tabs) {
    forgetTabState(tab.id)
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
