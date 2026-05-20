import { ipcRenderer } from 'electron'
import { electronAPI } from '@electron-toolkit/preload'
import { NaiVaultApiError } from '../shared'
import { createNaiVaultPreloadApi } from './api'
import { exposePreloadBridge } from './bridge/expose'
import type { RendererBridgeApi } from './types'

// Custom APIs for renderer
const api: RendererBridgeApi = {}

const naivault = createNaiVaultPreloadApi(ipcRenderer.invoke.bind(ipcRenderer))

// Use `contextBridge` APIs to expose Electron APIs to
// renderer only if context isolation is enabled, otherwise
// just add to the DOM global.
try {
  exposePreloadBridge({ electron: electronAPI, api, naivault })
} catch (error) {
  console.error(error)
}

export { NaiVaultApiError, createNaiVaultPreloadApi }
