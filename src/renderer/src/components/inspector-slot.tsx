import { createContext, useCallback, useContext, useState, type ReactNode } from 'react'
import { cn } from '../lib/utils'

type InspectorSlotContextValue = {
  target: HTMLElement | null
  setTarget: (element: HTMLElement | null) => void
}

const InspectorSlotContext = createContext<InspectorSlotContextValue | null>(null)

export function InspectorSlotProvider({ children }: { children: ReactNode }): React.JSX.Element {
  const [target, setTarget] = useState<HTMLElement | null>(null)
  return (
    <InspectorSlotContext.Provider value={{ target, setTarget }}>
      {children}
    </InspectorSlotContext.Provider>
  )
}

export function InspectorSlot({ className }: { className?: string }): React.JSX.Element {
  const ctx = useContext(InspectorSlotContext)
  if (!ctx) throw new Error('InspectorSlot must be inside InspectorSlotProvider')
  const { setTarget } = ctx
  const setRef = useCallback(
    (node: HTMLDivElement | null) => {
      setTarget(node)
    },
    [setTarget]
  )
  return <div ref={setRef} className={cn('flex shrink-0', className)} />
}

// eslint-disable-next-line react-refresh/only-export-components
export function useInspectorSlot(): InspectorSlotContextValue {
  const ctx = useContext(InspectorSlotContext)
  if (!ctx) throw new Error('useInspectorSlot must be inside InspectorSlotProvider')
  return ctx
}
