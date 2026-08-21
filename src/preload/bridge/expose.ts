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

  // Without context isolation the preload script shares the page's main world,
  // so the bridge is attached directly onto the window global. The probe goes
  // through `globalThis` so non-browser runtimes fail the check instead of
  // raising a ReferenceError.
  if (!globalThis.window) return

  // Same member set and order as the contextBridge.exposeInMainWorld calls.
  Object.assign(window, bridge)
}
