import type { IpcRenderer, IpcRendererEvent } from 'electron'
import { ipcRenderer } from 'electron'
import { naivaultIpcChannels, type CompressionProgressEvent } from '../../shared'

export type CompressionProgressListener = (event: CompressionProgressEvent) => void

export type CompressionIpcEventSource = Pick<IpcRenderer, 'on' | 'removeListener'>

export function subscribeToCompressionProgress(
  listener: CompressionProgressListener,
  eventSource: CompressionIpcEventSource = ipcRenderer
): () => void {
  const handler = (_event: IpcRendererEvent, progress: CompressionProgressEvent): void => {
    listener(progress)
  }

  eventSource.on(naivaultIpcChannels.compressVaultProgress, handler)
  return () => eventSource.removeListener(naivaultIpcChannels.compressVaultProgress, handler)
}
