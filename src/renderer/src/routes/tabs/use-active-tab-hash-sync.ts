import { useLayoutEffect, useRef } from 'react'
import { createPath, useLocation, useNavigate } from 'react-router-dom'
import {
  currentEntry,
  ensureInitialTab,
  entryPath,
  navigateTab,
  useActiveTab
} from '../../stores/tabs'

/**
 * Keeps the window's hash route equal to the active tab's location: in-tab navigation and tab
 * switches replace the hash, and a hash change from outside (the splash entering the shell,
 * migration returning, a typed URL) navigates the active tab. On mount the hash wins.
 */
export function useActiveTabHashSync(): void {
  const location = useLocation()
  const navigate = useNavigate()
  const activeTab = useActiveTab()
  const hashPath = createPath(location)
  const syncedRef = useRef<string | null>(null)

  useLayoutEffect(() => {
    ensureInitialTab(hashPath)
    // Only the first location seeds the first tab.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  useLayoutEffect(() => {
    if (!activeTab) return
    const tabPath = entryPath(currentEntry(activeTab))
    if (syncedRef.current === null) syncedRef.current = tabPath
    if (hashPath === tabPath) {
      syncedRef.current = tabPath
      return
    }
    if (tabPath !== syncedRef.current) {
      syncedRef.current = tabPath
      void navigate(tabPath, { replace: true })
    } else {
      syncedRef.current = hashPath
      navigateTab(activeTab.id, hashPath)
    }
  }, [activeTab, hashPath, navigate])
}
