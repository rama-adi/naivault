import {
  createContext,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  type HTMLAttributes,
  type ReactNode
} from 'react'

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

interface UiSlotsRegistry {
  registerItem: (slot: UiSlotName, item: UiSlotItemRegistration) => () => void
  itemsForSlot: (slot: UiSlotName) => UiSlotItemRegistration[]
}

const UiSlotsRegistryContext = createContext<UiSlotsRegistry | null>(null)
const UiSlotsVersionContext = createContext(0)

let nextSlotItemId = 0
let nextSlotItemSequence = 0

export function UiSlotsProvider({ children }: { children: ReactNode }): React.JSX.Element {
  const slotsRef = useRef(new Map<UiSlotName, Map<string, UiSlotItemRegistration>>())
  const [version, rerender] = useReducer((count: number) => count + 1, 0)

  const registry = useMemo<UiSlotsRegistry>(
    () => ({
      registerItem(slot, item) {
        const slotItems = slotsRef.current.get(slot) ?? new Map<string, UiSlotItemRegistration>()
        slotItems.set(item.id, item)
        slotsRef.current.set(slot, slotItems)
        rerender()

        return () => {
          const currentSlotItems = slotsRef.current.get(slot)
          if (!currentSlotItems) return
          const current = currentSlotItems.get(item.id)
          if (current?.sequence !== item.sequence) return
          currentSlotItems.delete(item.id)
          if (currentSlotItems.size === 0) {
            slotsRef.current.delete(slot)
          }
          rerender()
        }
      },
      itemsForSlot(slot) {
        return [...(slotsRef.current.get(slot)?.values() ?? [])].sort(
          (a, b) => a.order - b.order || a.sequence - b.sequence
        )
      }
    }),
    []
  )

  return (
    <UiSlotsRegistryContext.Provider value={registry}>
      <UiSlotsVersionContext.Provider value={version}>{children}</UiSlotsVersionContext.Provider>
    </UiSlotsRegistryContext.Provider>
  )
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
  const registry = useUiSlotsRegistry()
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

    return registry.registerItem(name, {
      id: item.id,
      sequence: item.sequence,
      order,
      node
    })
  }, [registry, name, node, order])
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
  const registry = useUiSlotsRegistry()
  useContext(UiSlotsVersionContext)
  const items = registry.itemsForSlot(name)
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

function useUiSlotsRegistry(): UiSlotsRegistry {
  const registry = useContext(UiSlotsRegistryContext)
  if (!registry) throw new Error('UI slots must be used inside UiSlotsProvider')
  return registry
}
