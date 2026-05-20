import type { IpcRenderer, IpcRendererEvent } from 'electron'
import { ipcRenderer } from 'electron'
import { naivaultIpcChannels, type MigrationProgressEvent } from '../../shared'

export type MigrationProgressListener = (event: MigrationProgressEvent) => void

export type IpcEventSource = Pick<IpcRenderer, 'on' | 'removeListener'>

export function subscribeToMigrationProgress(
  listener: MigrationProgressListener,
  eventSource: IpcEventSource = ipcRenderer
): () => void {
  const handler = (_event: IpcRendererEvent, progress: MigrationProgressEvent): void => {
    listener(progress)
  }

  eventSource.on(naivaultIpcChannels.migrateVaultSchemaProgress, handler)
  return () => eventSource.removeListener(naivaultIpcChannels.migrateVaultSchemaProgress, handler)
}
