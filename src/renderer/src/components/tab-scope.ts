import { createContext, useContext } from 'react'

/** The shell tab a subtree renders in. Every tab stays mounted; only the active one shows. */
export interface TabScope {
  tabId: string
  active: boolean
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
