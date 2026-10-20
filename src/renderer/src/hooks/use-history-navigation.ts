import { useState } from 'react'
import { useLocation, useNavigate, useNavigationType } from 'react-router-dom'

export interface HistoryNavigation {
  canGoBack: boolean
  canGoForward: boolean
  goBack(): void
  goForward(): void
}

interface TrackedEntry {
  key: string
  index: number
  /** The furthest entry still reachable with Forward. */
  last: number
}

/**
 * Back and forward through the app's own history. React Router numbers its entries in
 * `history.state.idx`; a push drops everything after it, so Forward is only possible after
 * going back.
 */
export function useHistoryNavigation(): HistoryNavigation {
  const location = useLocation()
  const navigationType = useNavigationType()
  const navigate = useNavigate()
  const [tracked, setTracked] = useState<TrackedEntry>(() => {
    const index = readHistoryIndex()
    return { key: location.key, index, last: index }
  })

  // Adjusted during render, so the buttons never show the previous entry's state.
  let current = tracked
  if (tracked.key !== location.key) {
    const index = readHistoryIndex()
    current = {
      key: location.key,
      index,
      last: navigationType === 'PUSH' ? index : Math.max(tracked.last, index)
    }
    setTracked(current)
  }

  return {
    canGoBack: current.index > 0,
    canGoForward: current.index < current.last,
    goBack: () => void navigate(-1),
    goForward: () => void navigate(1)
  }
}

function readHistoryIndex(): number {
  // SAFETY: React Router's browser and hash histories store `{ usr, key, idx }` here.
  const state = window.history.state as { idx?: unknown } | null
  return typeof state?.idx === 'number' ? state.idx : 0
}
