import { useSyncExternalStore } from 'react'

const PRIVACY_MODE_KEY = 'naivault.privacyMode'

let privacyModeEnabled = readInitialPrivacyMode()
const listeners = new Set<() => void>()

export function usePrivacyMode(): [boolean, (enabled: boolean) => void] {
  return [
    useSyncExternalStore(subscribePrivacyMode, getPrivacyModeSnapshot, getPrivacyModeSnapshot),
    setPrivacyMode
  ]
}

export function getPrivacyModeSnapshot(): boolean {
  return privacyModeEnabled
}

export function setPrivacyMode(enabled: boolean): void {
  if (privacyModeEnabled === enabled) return
  privacyModeEnabled = enabled
  if (typeof window !== 'undefined') {
    window.localStorage.setItem(PRIVACY_MODE_KEY, enabled ? '1' : '0')
  }
  for (const listener of listeners) listener()
}

function subscribePrivacyMode(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

function readInitialPrivacyMode(): boolean {
  if (typeof window === 'undefined') return false
  return window.localStorage.getItem(PRIVACY_MODE_KEY) === '1'
}
