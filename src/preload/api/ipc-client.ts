import type { IpcRenderer } from 'electron'
import { unwrapNaiVaultResult, type NaiVaultResult } from '../../shared'

export type Invoke = IpcRenderer['invoke']

export function createIpcCaller(invoke: Invoke) {
  return async <T>(channel: string, ...args: unknown[]): Promise<T> => {
    const result = (await invoke(channel, ...args)) as NaiVaultResult<T>
    return unwrapNaiVaultResult(result)
  }
}
