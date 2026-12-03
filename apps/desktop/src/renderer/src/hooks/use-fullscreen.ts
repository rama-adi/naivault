import { useEffect, useState } from 'react'
import type { IpcRendererEvent } from 'electron'

/** The two fullscreen channels served by the main process over IPC. */
interface FullscreenIpcRenderer {
  on(
    channel: 'window:fullscreen-changed',
    listener: (event: IpcRendererEvent, fullscreen: boolean) => void
  ): void
  removeListener(
    channel: 'window:fullscreen-changed',
    listener: (event: IpcRendererEvent, fullscreen: boolean) => void
  ): void
  invoke(channel: 'window:is-fullscreen'): Promise<boolean>
}

interface ElectronFullscreenApi {
  ipcRenderer?: FullscreenIpcRenderer
}

function getIpc(): FullscreenIpcRenderer | null {
  if (!('window' in globalThis)) return null
  // SAFETY: contextBridge exposes @electron-toolkit/preload's electronAPI on window.electron,
  // and its IpcRenderer structurally satisfies FullscreenIpcRenderer; the main process sends
  // plain booleans on both fullscreen channels.
  const electron = (window as { electron?: ElectronFullscreenApi }).electron
  return electron?.ipcRenderer ?? null
}

export function useIsFullscreen(): boolean {
  const [fullscreen, setFullscreen] = useState<boolean>(false)

  useEffect(() => {
    const ipc = getIpc()
    if (!ipc) return

    let active = true

    void ipc.invoke('window:is-fullscreen').then((value) => {
      if (active) setFullscreen(value)
    })

    const listener = (_event: IpcRendererEvent, value: boolean): void => {
      setFullscreen(value)
    }
    ipc.on('window:fullscreen-changed', listener)

    return () => {
      active = false
      ipc.removeListener('window:fullscreen-changed', listener)
    }
  }, [])

  return fullscreen
}
