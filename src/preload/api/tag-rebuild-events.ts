import type { IpcRenderer, IpcRendererEvent } from 'electron'
import { ipcRenderer } from 'electron'
import { naivaultIpcChannels, type TagRebuildProgressEvent } from '../../shared'

export type TagRebuildProgressListener = (event: TagRebuildProgressEvent) => void

export function subscribeToTagRebuildProgress(
  listener: TagRebuildProgressListener,
  eventSource: Pick<IpcRenderer, 'on' | 'removeListener'> = ipcRenderer
): () => void {
  const handler = (_event: IpcRendererEvent, progress: TagRebuildProgressEvent): void => {
    listener(progress)
  }

  eventSource.on(naivaultIpcChannels.rebuildTagsProgress, handler)
  return () => eventSource.removeListener(naivaultIpcChannels.rebuildTagsProgress, handler)
}
