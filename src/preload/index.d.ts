import { ElectronAPI } from '@electron-toolkit/preload'
import type { NaiVaultApi } from '../shared'

declare global {
  interface Window {
    electron: ElectronAPI
    api: unknown
    naivault: NaiVaultApi
  }
}
