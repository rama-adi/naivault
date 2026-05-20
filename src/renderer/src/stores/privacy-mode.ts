import { create } from 'zustand'

const PRIVACY_MODE_KEY = 'naivault.privacyMode'

interface PrivacyModeStore {
  enabled: boolean
  setEnabled: (enabled: boolean) => void
}

const usePrivacyModeStore = create<PrivacyModeStore>((set, get) => ({
  enabled: readInitialPrivacyMode(),
  setEnabled(enabled): void {
    if (get().enabled === enabled) return
    if (typeof window !== 'undefined') {
      window.localStorage.setItem(PRIVACY_MODE_KEY, enabled ? '1' : '0')
    }
    set({ enabled })
  }
}))

export function usePrivacyMode(): [boolean, (enabled: boolean) => void] {
  return [usePrivacyModeStore((state) => state.enabled), setPrivacyMode]
}

export function getPrivacyModeSnapshot(): boolean {
  return usePrivacyModeStore.getState().enabled
}

export function setPrivacyMode(enabled: boolean): void {
  usePrivacyModeStore.getState().setEnabled(enabled)
}

function readInitialPrivacyMode(): boolean {
  if (typeof window === 'undefined') return false
  return window.localStorage.getItem(PRIVACY_MODE_KEY) === '1'
}
