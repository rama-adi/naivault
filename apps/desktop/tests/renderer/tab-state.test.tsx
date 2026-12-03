/* @vitest-environment jsdom */
import '@testing-library/jest-dom/vitest'
import { act, cleanup, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { TabScopeContext } from '../../src/renderer/src/components/tab-scope'
import { forgetVaultViews } from '../../src/renderer/src/lib/vault-view-memory'
import {
  clearTabState,
  readTabMemory,
  useTabState,
  vaultStateKey,
  writeTabMemory
} from '../../src/renderer/src/stores/tab-state'
import {
  closeTab,
  duplicateTab,
  ensureInitialTab,
  getTabsState,
  openTab,
  reopenClosedTab,
  resetTabs
} from '../../src/renderer/src/stores/tabs'

function Counter({
  stateKey,
  initial = 0
}: {
  stateKey: string
  initial?: number
}): React.JSX.Element {
  const [count, setCount] = useTabState(stateKey, initial)
  return <button onClick={() => setCount((value) => value + 1)}>count {count}</button>
}

function InTab({
  tabId,
  children
}: {
  tabId: string
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <TabScopeContext.Provider value={{ tabId, active: true, focused: true, split: false }}>
      {children}
    </TabScopeContext.Provider>
  )
}

function tabIds(): string[] {
  return getTabsState().tabs.map((tab) => tab.id)
}

describe('tab state', () => {
  beforeEach(() => {
    act(() => resetTabs())
    clearTabState()
  })
  afterEach(() => cleanup())

  it('keeps each tab its own value under the same key, across remounts', async () => {
    const user = userEvent.setup()
    ensureInitialTab('/items')
    const second = openTab('/items')
    const [first] = tabIds()
    const view = render(
      <>
        <InTab tabId={first}>
          <Counter stateKey="counter" />
        </InTab>
        <InTab tabId={second}>
          <Counter stateKey="counter" />
        </InTab>
      </>
    )
    const [a, b] = screen.getAllByRole('button')
    await user.click(a)
    await user.click(a)
    await user.click(b)
    expect(a).toHaveTextContent('count 2')
    expect(b).toHaveTextContent('count 1')

    view.unmount()
    render(
      <InTab tabId={first}>
        <Counter stateKey="counter" />
      </InTab>
    )
    expect(screen.getByRole('button')).toHaveTextContent('count 2')
  })

  it('pins the first initial value for the tab, as useState does for a component', () => {
    ensureInitialTab('/items')
    const [tabId] = tabIds()
    const first = render(
      <InTab tabId={tabId}>
        <Counter stateKey="pinned" initial={5} />
      </InTab>
    )
    first.unmount()
    render(
      <InTab tabId={tabId}>
        <Counter stateKey="pinned" initial={9} />
      </InTab>
    )
    expect(screen.getByRole('button')).toHaveTextContent('count 5')
  })

  it('is plain component state outside a tab', async () => {
    const user = userEvent.setup()
    render(
      <>
        <Counter stateKey="loose" />
        <Counter stateKey="loose" />
      </>
    )
    const [a, b] = screen.getAllByRole('button')
    await user.click(a)
    expect(a).toHaveTextContent('count 1')
    expect(b).toHaveTextContent('count 0')
  })

  it('copies into a duplicate, comes back with a reopened tab and goes with a closed one', async () => {
    const user = userEvent.setup()
    ensureInitialTab('/items')
    const [source] = tabIds()
    const view = render(
      <InTab tabId={source}>
        <Counter stateKey="counter" />
      </InTab>
    )
    await user.click(screen.getByRole('button'))
    writeTabMemory(source, 'scroll', 320)
    view.unmount()

    const copy = duplicateTab(source)!
    expect(readTabMemory(copy, 'scroll')).toBe(320)
    const copied = render(
      <InTab tabId={copy}>
        <Counter stateKey="counter" />
      </InTab>
    )
    expect(screen.getByRole('button')).toHaveTextContent('count 1')
    copied.unmount()

    act(() => closeTab(copy))
    expect(readTabMemory(copy, 'scroll')).toBeUndefined()
    // A closed tab's id is never written again, even by a late unmount.
    writeTabMemory(copy, 'scroll', 1)
    expect(readTabMemory(copy, 'scroll')).toBeUndefined()

    act(() => reopenClosedTab())
    const reopened = getTabsState().activeTabId!
    expect(reopened).not.toBe(copy)
    expect(readTabMemory(reopened, 'scroll')).toBe(320)
    render(
      <InTab tabId={reopened}>
        <Counter stateKey="counter" />
      </InTab>
    )
    expect(screen.getByRole('button')).toHaveTextContent('count 1')
  })

  it('drops what a tab kept for a vault when that vault closes', () => {
    ensureInitialTab('/items')
    const [tabId] = tabIds()
    writeTabMemory(tabId, vaultStateKey('a', 'gallery', 'scroll'), 100)
    writeTabMemory(tabId, vaultStateKey('b', 'gallery', 'scroll'), 200)
    forgetVaultViews('a')
    expect(readTabMemory(tabId, vaultStateKey('a', 'gallery', 'scroll'))).toBeUndefined()
    expect(readTabMemory(tabId, vaultStateKey('b', 'gallery', 'scroll'))).toBe(200)
  })
})
