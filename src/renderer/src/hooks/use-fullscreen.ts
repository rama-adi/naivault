import { useEffect, useState } from 'react'

interface IpcRendererLike {
  on(channel: string, listener: (event: unknown, ...args: unknown[]) => void): void
  removeListener(channel: string, listener: (event: unknown, ...args: unknown[]) => void): void
  invoke(channel: string, ...args: unknown[]): Promise<unknown>
}

interface ElectronApiLike {
  ipcRenderer?: IpcRendererLike
}

function getIpc(): IpcRendererLike | null {
  if (typeof window === 'undefined') return null
  const electron = (window as unknown as { electron?: ElectronApiLike }).electron
  return electron?.ipcRenderer ?? null
}

export function useIsFullscreen(): boolean {
  const [fullscreen, setFullscreen] = useState<boolean>(false)

  useEffect(() => {
    const ipc = getIpc()
    if (!ipc) return

    let active = true

    void ipc.invoke('window:is-fullscreen').then((value) => {
      if (active) setFullscreen(Boolean(value))
    })

    const listener = (_event: unknown, value: unknown): void => {
      setFullscreen(Boolean(value))
    }
    ipc.on('window:fullscreen-changed', listener)

    return () => {
      active = false
      ipc.removeListener('window:fullscreen-changed', listener)
    }
  }, [])

  return fullscreen
}
