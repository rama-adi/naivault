/* @vitest-environment jsdom */
import '@testing-library/jest-dom/vitest'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import * as React from 'react'
import { afterEach, describe, expect, it } from 'vitest'
import { UiSlot, UiSlotOutlet, UiSlotsProvider } from '../../src/renderer/src/components/ui-slots'

afterEach(() => {
  cleanup()
})

function SlotHarness({
  showFirst = true,
  showSecond = true,
  firstLabel = 'First',
  firstOrder = 10
}: {
  showFirst?: boolean
  showSecond?: boolean
  firstLabel?: string
  firstOrder?: number
}): React.JSX.Element {
  return (
    <UiSlotsProvider>
      <UiSlotOutlet name="navigationToolbar" data-testid="toolbar" />
      <UiSlotOutlet name="inspector" data-testid="inspector" />
      {showFirst && (
        <UiSlot name="navigationToolbar" id="first" order={firstOrder}>
          <button>{firstLabel}</button>
        </UiSlot>
      )}
      {showSecond && (
        <UiSlot name="navigationToolbar" id="second" order={0}>
          <button>Second</button>
        </UiSlot>
      )}
      <UiSlot name="inspector" id="inspector-panel">
        <aside>Inspector details</aside>
      </UiSlot>
    </UiSlotsProvider>
  )
}

describe('UiSlots', () => {
  it('renders contributed items into their named outlet in order', async () => {
    render(<SlotHarness />)

    await screen.findByRole('button', { name: 'First' })
    const buttons = screen.getAllByRole('button').map((button) => button.textContent)

    expect(buttons).toEqual(['Second', 'First'])
    expect(screen.getByText('Inspector details')).toBeInTheDocument()
  })

  it('updates and removes slot contributions with the contributing component lifecycle', async () => {
    const { rerender } = render(<SlotHarness />)

    await screen.findByRole('button', { name: 'First' })

    rerender(<SlotHarness firstLabel="Updated" showSecond={false} />)

    await screen.findByRole('button', { name: 'Updated' })
    expect(screen.queryByRole('button', { name: 'First' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Second' })).not.toBeInTheDocument()

    rerender(<SlotHarness showFirst={false} showSecond={false} />)

    await waitFor(() => {
      expect(screen.queryByRole('button', { name: 'Updated' })).not.toBeInTheDocument()
    })
    expect(screen.getByText('Inspector details')).toBeInTheDocument()
  })

  it('supports hook-style contributions from interactive children', async () => {
    function InteractiveContribution(): React.JSX.Element {
      const [count, setCount] = React.useState(0)
      return (
        <UiSlot name="navigationToolbar" id="counter">
          <button onClick={() => setCount((current) => current + 1)}>Count {count}</button>
        </UiSlot>
      )
    }

    render(
      <UiSlotsProvider>
        <UiSlotOutlet name="navigationToolbar" />
        <InteractiveContribution />
      </UiSlotsProvider>
    )

    await userEvent.click(await screen.findByRole('button', { name: 'Count 0' }))

    expect(screen.getByRole('button', { name: 'Count 1' })).toBeInTheDocument()
  })
})
