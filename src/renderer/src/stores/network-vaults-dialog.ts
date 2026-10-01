import { create } from 'zustand'

interface NetworkVaultsDialogState {
  open: boolean
  /** Prefills the manual address section (a recent server clicked on the splash). */
  manualHost: string
  /** Bumped per opening so the dialog starts fresh each time. */
  openCount: number
}

/**
 * The network vaults dialog lives once at the app root, outside the routes: connecting the
 * first vault from the splash enters the shell, and the dialog has to survive that to show
 * the rest of the vaults' progress.
 */
const useNetworkVaultsDialogStore = create<NetworkVaultsDialogState>(() => ({
  open: false,
  manualHost: '',
  openCount: 0
}))

export function useNetworkVaultsDialog(): NetworkVaultsDialogState {
  return {
    open: useNetworkVaultsDialogStore((state) => state.open),
    manualHost: useNetworkVaultsDialogStore((state) => state.manualHost),
    openCount: useNetworkVaultsDialogStore((state) => state.openCount)
  }
}

export function openNetworkVaultsDialog(manualHost = ''): void {
  useNetworkVaultsDialogStore.setState((state) => ({
    open: true,
    manualHost,
    openCount: state.openCount + 1
  }))
}

export function closeNetworkVaultsDialog(): void {
  useNetworkVaultsDialogStore.setState({ open: false })
}

export function resetNetworkVaultsDialog(): void {
  useNetworkVaultsDialogStore.setState({ open: false, manualHost: '', openCount: 0 })
}
