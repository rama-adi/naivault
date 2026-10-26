import {
  useCallback,
  useLayoutEffect,
  useMemo,
  useState,
  type Dispatch,
  type SetStateAction
} from 'react'
import { create } from 'zustand'
import { useTabScope } from '../components/tab-scope'

/**
 * What each shell tab remembers about its pages: the sidebar, a gallery's mode, selection and
 * inspector, a scroll offset. A page keeps this state here rather than in React state, so it
 * outlives the page: it is there again after the tab was hidden, its vault switched away and
 * back, or its history went back to the page. Duplicating a tab copies it, Reopen Closed Tab
 * restores it, closing the tab drops it.
 *
 * Values are reactive (`useTabState`); memory (scroll offsets, written every scroll frame) is
 * not, and is read back when a page shows.
 */
export interface TabStateSnapshot {
  values: Readonly<Record<string, unknown>>
  memory: ReadonlyMap<string, unknown>
}

const useTabStateStore = create<{ byTab: Readonly<Record<string, Record<string, unknown>>> }>(
  () => ({ byTab: {} })
)
const memoryByTab = new Map<string, Map<string, unknown>>()
/** Tab ids are never reused; a page unmounting after its tab closed must not bring it back. */
const closedTabIds = new Set<string>()
const MISSING = Symbol('missing')

/** A key for state that belongs to one vault, dropped when that vault closes. */
export function vaultStateKey(sessionId: string, ...parts: string[]): string {
  return [sessionId, ...parts].join('\x00')
}

/**
 * Like `useState`, but kept by the enclosing tab under `key`: the first mount's initial value
 * holds for the tab's life, and remounting the page (switching vaults and back, history back to
 * it) picks up where it was. Two components in one tab using the same key share it. Outside
 * the tabbed shell (tests, a page rendered on its own) it is plain component state.
 */
export function useTabState<T>(
  key: string,
  initial: T | (() => T)
): [T, Dispatch<SetStateAction<T>>] {
  const tabId = useTabScope()?.tabId ?? null
  const [fallback] = useState(initial)
  const [local, setLocal] = useState(fallback)
  const stored = useTabStateStore((state) => {
    const values = tabId === null ? undefined : state.byTab[tabId]
    return values && Object.hasOwn(values, key) ? values[key] : MISSING
  })
  const setStored = useCallback(
    (next: SetStateAction<T>) => {
      if (tabId === null) return
      writeTabState(tabId, key, (previous: T | typeof MISSING) => {
        const current = previous === MISSING ? fallback : previous
        // SAFETY: a SetStateAction that is a function is the updater form; T itself is never a function here.
        return next instanceof Function ? (next as (value: T) => T)(current) : next
      })
    },
    [fallback, key, tabId]
  )
  // Pin the initial value, so a later mount does not compute a different one.
  useLayoutEffect(() => {
    if (tabId !== null)
      writeTabState(tabId, key, (previous) => (previous === MISSING ? fallback : previous))
  }, [fallback, key, tabId])
  if (tabId === null) return [local, setLocal]
  // SAFETY: only this hook writes `key` for this tab, always with a T.
  return [stored === MISSING ? fallback : (stored as T), setStored]
}

/** The tab's non-reactive memory under `key`, e.g. a scroll offset. */
export function readTabMemory<T>(tabId: string, key: string): T | undefined {
  // SAFETY: each key is written by one caller with one type.
  return memoryByTab.get(tabId)?.get(key) as T | undefined
}

/**
 * Reads and writes the enclosing tab's memory under `key`; both do nothing outside the tabbed
 * shell or without a key.
 */
export function useTabMemory<T>(key: string | undefined): {
  recall: () => T | undefined
  remember: (value: T) => void
} {
  const tabId = useTabScope()?.tabId
  return useMemo(
    () => ({
      recall: () => (tabId && key ? readTabMemory<T>(tabId, key) : undefined),
      remember: (value: T) => {
        if (tabId && key) writeTabMemory(tabId, key, value)
      }
    }),
    [key, tabId]
  )
}

export function writeTabMemory(tabId: string, key: string, value: unknown): void {
  if (closedTabIds.has(tabId)) return
  let memory = memoryByTab.get(tabId)
  if (!memory) {
    memory = new Map()
    memoryByTab.set(tabId, memory)
  }
  memory.set(key, value)
}

export function snapshotTabState(tabId: string): TabStateSnapshot {
  return {
    values: { ...useTabStateStore.getState().byTab[tabId] },
    memory: new Map(memoryByTab.get(tabId))
  }
}

/** Gives a new tab (a duplicate, a reopened tab) the state in `snapshot`. */
export function restoreTabState(tabId: string, snapshot: TabStateSnapshot): void {
  if (Object.keys(snapshot.values).length > 0) {
    useTabStateStore.setState((state) => ({
      byTab: { ...state.byTab, [tabId]: { ...snapshot.values } }
    }))
  }
  if (snapshot.memory.size > 0) memoryByTab.set(tabId, new Map(snapshot.memory))
}

export function forgetTabState(tabId: string): void {
  closedTabIds.add(tabId)
  memoryByTab.delete(tabId)
  useTabStateStore.setState((state) => {
    if (!(tabId in state.byTab)) return state
    const byTab = { ...state.byTab }
    delete byTab[tabId]
    return { byTab }
  })
}

/** Drops every tab's state for a vault that closed. */
export function forgetVaultTabState(sessionId: string): void {
  const prefix = vaultStateKey(sessionId, '')
  for (const memory of memoryByTab.values()) {
    for (const key of Array.from(memory.keys())) if (key.startsWith(prefix)) memory.delete(key)
  }
  useTabStateStore.setState((state) => {
    let changed = false
    const byTab: Record<string, Record<string, unknown>> = {}
    for (const [tabId, values] of Object.entries(state.byTab)) {
      const kept = Object.fromEntries(
        Object.entries(values).filter(([key]) => !key.startsWith(prefix))
      )
      if (Object.keys(kept).length !== Object.keys(values).length) changed = true
      byTab[tabId] = kept
    }
    return changed ? { byTab } : state
  })
}

export function clearTabState(): void {
  memoryByTab.clear()
  useTabStateStore.setState({ byTab: {} })
}

function writeTabState<T>(
  tabId: string,
  key: string,
  update: (previous: T | typeof MISSING) => T
): void {
  if (closedTabIds.has(tabId)) return
  useTabStateStore.setState((state) => {
    const values = state.byTab[tabId] ?? {}
    // SAFETY: see useTabState; `key` holds a T for this tab.
    const previous = Object.hasOwn(values, key) ? (values[key] as T) : MISSING
    const next = update(previous)
    if (previous !== MISSING && Object.is(previous, next)) return state
    return { byTab: { ...state.byTab, [tabId]: { ...values, [key]: next } } }
  })
}
