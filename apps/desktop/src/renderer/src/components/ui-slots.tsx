import { useEffect, useMemo, useState, type HTMLAttributes, type ReactNode } from 'react'
import { create } from 'zustand'

import { cn } from '../lib/utils'
import { useTabScope } from './tab-scope'

export type UiSlotName =
  /** Page actions at the right end of the tab bar, for the active tab. */
  'tabActions' | 'inspector' | 'detailSidebar'

export interface UiSlotItemOptions {
  id?: string
  order?: number
}

interface UiSlotItemRegistration {
  id: string
  /** The tab that contributed it; null outside the tabbed shell. */
  scope: string | null
  node: ReactNode
  order: number
  sequence: number
}

/** The outlets exposed for every UI slot name, keyed by that name. */
interface UiSlotOutlets {
  tabActions: UiSlotItemRegistration[]
  inspector: UiSlotItemRegistration[]
  detailSidebar: UiSlotItemRegistration[]
}

interface UiSlotsStore {
  slots: Map<UiSlotName, Map<string, UiSlotItemRegistration>>
  outlets: UiSlotOutlets
  registerItem: (slot: UiSlotName, item: UiSlotItemRegistration) => () => void
  updateItem: (slot: UiSlotName, item: UiSlotItemRegistration) => void
  resetSlots: () => void
}

const emptyOutlets = (): UiSlotOutlets => ({
  tabActions: [],
  inspector: [],
  detailSidebar: []
})

const useUiSlotsStore = create<UiSlotsStore>((set, get) => ({
  slots: new Map(),
  outlets: emptyOutlets(),
  registerItem(slot, item): () => void {
    set((state) => {
      const slots = new Map(state.slots)
      const slotItems = new Map(slots.get(slot))
      slotItems.set(itemKey(item), item)
      slots.set(slot, slotItems)
      return { slots, outlets: rebuildOutlet(state.outlets, slots, slot) }
    })

    return () => {
      set((state) => {
        const currentSlotItems = state.slots.get(slot)
        if (!currentSlotItems) return state
        const current = currentSlotItems.get(itemKey(item))
        if (current?.sequence !== item.sequence) return state

        const slots = new Map(state.slots)
        const slotItems = new Map(currentSlotItems)
        slotItems.delete(itemKey(item))
        if (slotItems.size === 0) {
          slots.delete(slot)
        } else {
          slots.set(slot, slotItems)
        }
        return { slots, outlets: rebuildOutlet(state.outlets, slots, slot) }
      })
    }
  },
  updateItem(slot, item): void {
    set((state) => {
      const currentSlotItems = state.slots.get(slot)
      const current = currentSlotItems?.get(itemKey(item))
      if (!current || current.sequence !== item.sequence || current.node === item.node) return state

      const slots = new Map(state.slots)
      const slotItems = new Map(currentSlotItems)
      slotItems.set(itemKey(item), item)
      slots.set(slot, slotItems)
      return { slots, outlets: rebuildOutlet(state.outlets, slots, slot) }
    })
  },
  resetSlots(): void {
    const hasRegisteredItems = [...get().slots.values()].some((slotItems) => slotItems.size > 0)
    if (hasRegisteredItems) set({ slots: new Map(), outlets: emptyOutlets() })
  }
}))

let nextSlotItemId = 0
let nextSlotItemSequence = 0

/** Tabs can mount the same page twice, so an id is only unique within its tab. */
function itemKey(item: UiSlotItemRegistration): string {
  return `${item.scope ?? ''}\x01${item.id}`
}

export function UiSlotsProvider({ children }: { children: ReactNode }): React.JSX.Element {
  useEffect(() => useUiSlotsStore.getState().resetSlots, [])
  return <>{children}</>
}

export function UiSlot({
  name,
  children,
  id,
  order = 0
}: {
  name: UiSlotName
  children: ReactNode
} & UiSlotItemOptions): null {
  useUiSlotItem(name, children, { id, order })
  return null
}

// eslint-disable-next-line react-refresh/only-export-components
export function useUiSlotItem(
  name: UiSlotName,
  node: ReactNode,
  { id, order = 0 }: UiSlotItemOptions = {}
): void {
  const registerItem = useUiSlotsStore((state) => state.registerItem)
  const scope = useTabScope()?.tabId ?? null
  // One-time identity per mounted item. useState's lazy initializer replaces the old
  // null-guarded ref write during render so render stays pure under Strict Mode replays.
  const [item] = useState(() => ({
    id: id ?? `ui-slot-item-${nextSlotItemId++}`,
    sequence: nextSlotItemSequence++
  }))

  useEffect(() => {
    return registerItem(name, {
      id: item.id,
      scope,
      sequence: item.sequence,
      order,
      node
    })
    // Registration owns the slot lifetime. Node updates below only replace its content, avoiding
    // the remove-and-add store churn caused by a new JSX identity on every parent render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [registerItem, name, order, scope])

  useEffect(() => {
    useUiSlotsStore.getState().updateItem(name, {
      id: item.id,
      scope,
      sequence: item.sequence,
      order,
      node
    })
  }, [name, node, order, item, scope])
}

/**
 * Renders a slot's contributions. With `scope`, only those from that tab (a shell outlet passes
 * the active tab, a tab's own outlet passes itself); without it, every contribution.
 */
export function UiSlotOutlet({
  name,
  scope,
  className,
  empty = null,
  ...props
}: {
  name: UiSlotName
  scope?: string | null
  className?: string
  empty?: ReactNode
} & Omit<HTMLAttributes<HTMLDivElement>, 'children'>): React.JSX.Element {
  const allItems = useUiSlotsStore((state) => state.outlets[name])
  const items = useMemo(
    () => (scope === undefined ? allItems : allItems.filter((item) => item.scope === scope)),
    [allItems, scope]
  )
  return (
    <div className={cn('contents', className)} {...props}>
      {items.length > 0
        ? items.map((item) => <SlotItem key={item.id}>{item.node}</SlotItem>)
        : empty}
    </div>
  )
}

function SlotItem({ children }: { children: ReactNode }): React.JSX.Element {
  return <>{children}</>
}

/** Only the changed slot gets a new array, so outlets for other slots do not re-render. */
function rebuildOutlet(
  outlets: UiSlotOutlets,
  slots: Map<UiSlotName, Map<string, UiSlotItemRegistration>>,
  name: UiSlotName
): UiSlotOutlets {
  return { ...outlets, [name]: sortedItemsForSlot(slots, name) }
}

function sortedItemsForSlot(
  slots: Map<UiSlotName, Map<string, UiSlotItemRegistration>>,
  name: UiSlotName
): UiSlotItemRegistration[] {
  return Array.from(slots.get(name)?.values() ?? []).toSorted(
    (a, b) => a.order - b.order || a.sequence - b.sequence
  )
}
