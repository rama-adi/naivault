import { createContext, useContext } from 'react'

/** The shell tab a subtree renders in. Every tab stays mounted; only the showing ones paint. */
export interface TabScope {
  tabId: string
  /** Showing, alone or as one side of a split. Hidden tabs keep state but do no work. */
  active: boolean
  /** The tab the sidebar, the tab bar's actions and the window's address follow. */
  focused: boolean
  /** Snapped beside another tab, which may show a different gallery of the same vault. */
  split: boolean
}

export const TabScopeContext = createContext<TabScope | null>(null)

/** The enclosing tab, or null outside the tabbed shell (tests, the splash, migration). */
export function useTabScope(): TabScope | null {
  return useContext(TabScopeContext)
}

/** Whether this subtree is showing. Outside the tabbed shell it always is. */
export function useIsActiveTab(): boolean {
  return useContext(TabScopeContext)?.active ?? true
}
