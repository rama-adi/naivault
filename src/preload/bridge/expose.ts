import { contextBridge } from 'electron'
import { electronAPI } from '@electron-toolkit/preload'
import type { NaiVaultApi } from '../../shared'
import type { RendererBridgeApi } from '../types'

export interface PreloadBridge {
  electron: typeof electronAPI
  api: RendererBridgeApi
  naivault: NaiVaultApi
}

export function exposePreloadBridge(bridge: PreloadBridge): void {
  if (process.contextIsolated) {
    contextBridge.exposeInMainWorld('electron', bridge.electron)
    contextBridge.exposeInMainWorld('api', bridge.api)
    contextBridge.exposeInMainWorld('naivault', bridge.naivault)
    return
  }

  if (typeof window === 'undefined') return

  const target = window as unknown as PreloadBridge
  target.electron = bridge.electron
  target.api = bridge.api
  target.naivault = bridge.naivault
}
