import { goTab, useActiveTab } from '../stores/tabs'

export interface HistoryNavigation {
  canGoBack: boolean
  canGoForward: boolean
  goBack(): void
  goForward(): void
}

/** Back and forward through the active tab's own history, like a browser tab. */
export function useHistoryNavigation(): HistoryNavigation {
  const tab = useActiveTab()
  return {
    canGoBack: Boolean(tab && tab.index > 0),
    canGoForward: Boolean(tab && tab.index < tab.entries.length - 1),
    goBack: () => {
      if (tab) goTab(tab.id, -1)
    },
    goForward: () => {
      if (tab) goTab(tab.id, 1)
    }
  }
}
