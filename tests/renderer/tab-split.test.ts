import { beforeEach, describe, expect, it } from 'vitest'
import { reorderIndex, reorderShift } from '../../src/renderer/src/routes/tabs/tab-reorder'
import {
  activateTab,
  closeTab,
  ensureInitialTab,
  getTabsState,
  moveTab,
  openTab,
  resetTabs,
  setSplitRatio,
  snapTab,
  swapSplit,
  toggleSplit,
  unsplitTab
} from '../../src/renderer/src/stores/tabs'

const slots = [0, 100, 200, 300].map((left) => ({ left, width: 100 }))

function order(): string[] {
  return getTabsState().tabs.map((tab) => tab.id)
}

/** Opens `count` tabs after a first one and returns their ids in strip order. */
function openTabs(count: number): string[] {
  ensureInitialTab('/items')
  for (let index = 1; index < count; index += 1) openTab('/tags')
  return order()
}

beforeEach(() => resetTabs())

describe('tab reordering', () => {
  it('passes a neighbour once the dragged centre crosses its middle', () => {
    expect(reorderIndex(slots, 0, 40)).toBe(0)
    expect(reorderIndex(slots, 0, 60)).toBe(1)
    expect(reorderIndex(slots, 0, 260)).toBe(3)
    expect(reorderIndex(slots, 3, -160)).toBe(1)
  })

  it('slides the tabs in between aside by the dragged width', () => {
    expect([0, 1, 2, 3].map((index) => reorderShift(index, 0, 2, 100))).toEqual([0, -100, -100, 0])
    expect([0, 1, 2, 3].map((index) => reorderShift(index, 3, 1, 100))).toEqual([0, 100, 100, 0])
  })
})

describe('split view', () => {
  it('snaps a tab beside the active one and shows the pair whenever either is active', () => {
    const [a, b, c] = openTabs(3)
    activateTab(a)
    snapTab(c, 'right')
    expect(getTabsState().splits).toEqual([{ left: a, right: c, ratio: 0.5 }])
    // The pair sits together in the strip.
    expect(order()).toEqual([a, c, b])
    expect(getTabsState().activeTabId).toBe(c)

    snapTab(b, 'left')
    expect(getTabsState().splits).toEqual([{ left: b, right: c, ratio: 0.5 }])
    expect(order()).toEqual([a, b, c])
  })

  it('pairs a tab snapped beside itself with the one used before it, or a copy', () => {
    const [a, b] = openTabs(2)
    activateTab(a)
    activateTab(b)
    snapTab(b, 'left')
    expect(getTabsState().splits).toEqual([{ left: b, right: a, ratio: 0.5 }])

    // ⌘\ keeps the active tab on the left and opens a copy beside a lone tab.
    resetTabs()
    const [only] = openTabs(1)
    toggleSplit()
    const [pair] = getTabsState().splits
    expect(pair.left).toBe(only)
    expect(order()).toHaveLength(2)
    expect(getTabsState().activeTabId).toBe(only)
    toggleSplit()
    expect(getTabsState().splits).toEqual([])
  })

  it('swaps, resizes within bounds, separates, and comes apart when a tab closes', () => {
    const [a, b] = openTabs(2)
    snapTab(a, 'left')
    setSplitRatio(a, 0.95)
    expect(getTabsState().splits[0].ratio).toBe(0.8)
    swapSplit(a)
    expect(getTabsState().splits[0]).toMatchObject({ left: b, right: a })
    expect(order()).toEqual([b, a])

    unsplitTab(a)
    expect(getTabsState().splits).toEqual([])
    snapTab(a, 'left')
    closeTab(b)
    expect(getTabsState().splits).toEqual([])
    expect(order()).toEqual([a])
  })

  it('moves a pair as one and never drops a tab between its halves', () => {
    const [a, b, c, d] = openTabs(4)
    activateTab(b)
    snapTab(c, 'right')
    expect(order()).toEqual([a, b, c, d])

    moveTab(b, 3)
    expect(order()).toEqual([a, d, b, c])
    moveTab(a, 2)
    expect(order()).toEqual([d, b, c, a])
  })
})
