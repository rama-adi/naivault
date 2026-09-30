import { useLayoutEffect } from 'react'
import { create } from 'zustand'

interface ShellLayoutState {
  /** Mounted pages that asked for the full panel width. */
  detailSidebarHiders: number
}

const useShellLayoutStore = create<ShellLayoutState>(() => ({ detailSidebarHiders: 0 }))

/**
 * Pages that are laid out as a single full-width surface call this; the shell collapses
 * its detail sidebar while they are mounted. It never changes the user's own sidebar
 * preference. A layout effect keeps the first paint consistent with the page.
 */
export function useHideDetailSidebar(): void {
  useLayoutEffect(() => {
    useShellLayoutStore.setState((state) => ({
      detailSidebarHiders: state.detailSidebarHiders + 1
    }))
    return () =>
      useShellLayoutStore.setState((state) => ({
        detailSidebarHiders: Math.max(0, state.detailSidebarHiders - 1)
      }))
  }, [])
}

export function useDetailSidebarHiddenByPage(): boolean {
  return useShellLayoutStore((state) => state.detailSidebarHiders > 0)
}
