import { useEffect, useRef, type HTMLAttributes, type ReactNode } from 'react'
import { create } from 'zustand'

import { cn } from '../lib/utils'

export type UiSlotName = 'navigationToolbar' | 'inspector'

export interface UiSlotItemOptions {
  id?: string
  order?: number
}

interface UiSlotItemRegistration {
  id: string
  node: ReactNode
  order: number
  sequence: number
}

/** The outlets exposed for every UI slot name, keyed by that name. */
interface UiSlotOutlets {
  navigationToolbar: UiSlotItemRegistration[]
  inspector: UiSlotItemRegistration[]
}

interface UiSlotsStore {
  slots: Map<UiSlotName, Map<string, UiSlotItemRegistration>>
  outlets: UiSlotOutlets
  registerItem: (slot: UiSlotName, item: UiSlotItemRegistration) => () => void
  updateItem: (slot: UiSlotName, item: UiSlotItemRegistration) => void
  resetSlots: () => void
}

const emptyOutlets = (): UiSlotOutlets => ({
  navigationToolbar: [],
  inspector: []
})

const useUiSlotsStore = create<UiSlotsStore>((set, get) => ({
  slots: new Map(),
  outlets: emptyOutlets(),
  registerItem(slot, item): () => void {
    set((state) => {
      const slots = new Map(state.slots)
      const slotItems = new Map(slots.get(slot))
      slotItems.set(item.id, item)
      slots.set(slot, slotItems)
      return { slots, outlets: buildOutlets(slots) }
    })

    return () => {
      set((state) => {
        const currentSlotItems = state.slots.get(slot)
        if (!currentSlotItems) return state
        const current = currentSlotItems.get(item.id)
        if (current?.sequence !== item.sequence) return state

        const slots = new Map(state.slots)
        const slotItems = new Map(currentSlotItems)
        slotItems.delete(item.id)
        if (slotItems.size === 0) {
          slots.delete(slot)
        } else {
          slots.set(slot, slotItems)
        }
        return { slots, outlets: buildOutlets(slots) }
      })
    }
  },
  updateItem(slot, item): void {
    set((state) => {
      const currentSlotItems = state.slots.get(slot)
      const current = currentSlotItems?.get(item.id)
      if (!current || current.sequence !== item.sequence || current.node === item.node) return state

      const slots = new Map(state.slots)
      const slotItems = new Map(currentSlotItems)
      slotItems.set(item.id, item)
      slots.set(slot, slotItems)
      return { slots, outlets: buildOutlets(slots) }
    })
  },
  resetSlots(): void {
    const hasRegisteredItems = [...get().slots.values()].some((slotItems) => slotItems.size > 0)
    if (hasRegisteredItems) set({ slots: new Map(), outlets: emptyOutlets() })
  }
}))

let nextSlotItemId = 0
let nextSlotItemSequence = 0

export function UiSlotsProvider({ children }: { children: ReactNode }): React.JSX.Element {
  useUiSlotsStore((state) => state.slots)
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
  const itemRef = useRef<{ id: string; sequence: number } | null>(null)
  if (itemRef.current == null) {
    itemRef.current = {
      id: id ?? `ui-slot-item-${nextSlotItemId++}`,
      sequence: nextSlotItemSequence++
    }
  }

  useEffect(() => {
    const item = itemRef.current
    if (!item) return undefined

    return registerItem(name, {
      id: item.id,
      sequence: item.sequence,
      order,
      node
    })
    // Registration owns the slot lifetime. Node updates below only replace its content, avoiding
    // the remove-and-add store churn caused by a new JSX identity on every parent render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [registerItem, name, order])

  useEffect(() => {
    const item = itemRef.current
    if (!item) return
    useUiSlotsStore.getState().updateItem(name, {
      id: item.id,
      sequence: item.sequence,
      order,
      node
    })
  }, [name, node, order])
}

export function UiSlotOutlet({
  name,
  className,
  empty = null,
  ...props
}: {
  name: UiSlotName
  className?: string
  empty?: ReactNode
} & Omit<HTMLAttributes<HTMLDivElement>, 'children'>): React.JSX.Element {
  const items = useUiSlotsStore((state) => state.outlets[name])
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

function buildOutlets(slots: Map<UiSlotName, Map<string, UiSlotItemRegistration>>): UiSlotOutlets {
  return {
    navigationToolbar: sortedItemsForSlot(slots, 'navigationToolbar'),
    inspector: sortedItemsForSlot(slots, 'inspector')
  }
}

function sortedItemsForSlot(
  slots: Map<UiSlotName, Map<string, UiSlotItemRegistration>>,
  name: UiSlotName
): UiSlotItemRegistration[] {
  return [...(slots.get(name)?.values() ?? [])].sort(
    (a, b) => a.order - b.order || a.sequence - b.sequence
  )
}
