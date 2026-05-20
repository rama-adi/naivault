import { ElectronAPI } from '@electron-toolkit/preload'
import type { NaiVaultApi } from '../shared'
import type { RendererBridgeApi } from './types'

declare global {
  interface Window {
    electron: ElectronAPI
    api: RendererBridgeApi
    naivault: NaiVaultApi
  }
}
