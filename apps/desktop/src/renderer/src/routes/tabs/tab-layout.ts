import type { CSSProperties } from 'react'
import type { SplitPair } from '../../stores/tabs'

/** Where a tab's page sits in the content area. */
export type PanePlacement = 'single' | 'left' | 'right' | 'hidden'

/** The gap between two snapped panes, which holds the resize handle. */
export const SPLIT_GUTTER_PX = 6

export function placementOf(
  tabId: string,
  activeTabId: string | null,
  split: SplitPair | null
): PanePlacement {
  if (split?.left === tabId) return 'left'
  if (split?.right === tabId) return 'right'
  return tabId === activeTabId ? 'single' : 'hidden'
}

/**
 * Pages and webviews are positioned, never moved in the DOM, so entering or leaving a split
 * keeps their state (a <webview> would reload if reparented).
 */
export function paneStyle(placement: PanePlacement, ratio: number): CSSProperties {
  const half = SPLIT_GUTTER_PX / 2
  if (placement === 'left') {
    return { top: 0, bottom: 0, left: 0, width: `calc(${ratio * 100}% - ${half}px)` }
  }
  if (placement === 'right') {
    return { top: 0, bottom: 0, right: 0, left: `calc(${ratio * 100}% + ${half}px)` }
  }
  return { inset: 0 }
}
