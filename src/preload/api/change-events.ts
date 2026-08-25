import type { IpcRenderer, IpcRendererEvent } from 'electron'
import { ipcRenderer } from 'electron'
import { naivaultIpcChannels, type VaultChangedEvent } from '../../shared'

export type VaultChangedListener = (event: VaultChangedEvent) => void

export type IpcEventSource = Pick<IpcRenderer, 'on' | 'removeListener'>

/**
 * Subscribes to vault mutation pushes and registers this renderer with the
 * main-process long-poll pump. The unsubscribe also unregisters the renderer,
 * so every listener should share one subscription (the gallery cache owns it).
 */
export function subscribeToVaultChanges(
  listener: VaultChangedListener,
  eventSource: IpcEventSource = ipcRenderer
): () => void {
  void ipcRenderer.invoke(naivaultIpcChannels.watchVaultChanges)
  const handler = (_event: IpcRendererEvent, changed: VaultChangedEvent): void => {
    listener(changed)
  }

  eventSource.on(naivaultIpcChannels.vaultChanged, handler)
  return () => {
    eventSource.removeListener(naivaultIpcChannels.vaultChanged, handler)
    void ipcRenderer.invoke(naivaultIpcChannels.unwatchVaultChanges)
  }
}
