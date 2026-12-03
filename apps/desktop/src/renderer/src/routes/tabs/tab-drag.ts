import { create } from 'zustand'
import type { SplitSide } from '../../stores/tabs'

interface TabDragState {
  /** A tab being dragged out of the strip toward the page. */
  tabId: string | null
  /** The half of the page it would snap to if dropped now. */
  zone: SplitSide | null
}

const useTabDragStore = create<TabDragState>(() => ({ tabId: null, zone: null }))

export function useTabDrag(): TabDragState {
  return useTabDragStore()
}

export function setTabDrag(next: TabDragState): void {
  const current = useTabDragStore.getState()
  if (current.tabId === next.tabId && current.zone === next.zone) return
  useTabDragStore.setState(next)
}

/** Marks the content area the snap zones divide. */
export const TAB_CONTENT_AREA_ATTRIBUTE = 'data-tab-content-area'
