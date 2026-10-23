import { useLayoutEffect } from 'react'
import { create } from 'zustand'
import { useTabScope } from './tab-scope'

interface ShellLayoutState {
  /** Mounted pages that asked for the full panel width, counted per tab ('' outside tabs). */
  detailSidebarHiders: Record<string, number>
}

const useShellLayoutStore = create<ShellLayoutState>(() => ({ detailSidebarHiders: {} }))

/**
 * Pages that are laid out as a single full-width surface call this; the shell collapses
 * its detail sidebar while one is showing in the active tab. It never changes the user's own
 * sidebar preference. A layout effect keeps the first paint consistent with the page.
 */
export function useHideDetailSidebar(): void {
  const scope = useTabScope()?.tabId ?? ''
  useLayoutEffect(() => {
    adjustHiders(scope, 1)
    return () => adjustHiders(scope, -1)
  }, [scope])
}

/** Whether a page in `tabId` (or, without one, any page) hides the detail sidebar. */
export function useDetailSidebarHiddenByPage(tabId?: string | null): boolean {
  return useShellLayoutStore((state) =>
    tabId == null
      ? Object.values(state.detailSidebarHiders).some((count) => count > 0)
      : (state.detailSidebarHiders[tabId] ?? 0) > 0
  )
}

function adjustHiders(scope: string, delta: number): void {
  useShellLayoutStore.setState((state) => {
    const next = Math.max(0, (state.detailSidebarHiders[scope] ?? 0) + delta)
    const detailSidebarHiders = { ...state.detailSidebarHiders }
    if (next === 0) delete detailSidebarHiders[scope]
    else detailSidebarHiders[scope] = next
    return { detailSidebarHiders }
  })
}
