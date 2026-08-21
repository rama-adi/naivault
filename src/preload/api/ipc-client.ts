import type { IpcRenderer } from 'electron'
import { unwrapNaiVaultResult, type NaiVaultResult } from '../../shared'

export type Invoke = IpcRenderer['invoke']

export function createIpcCaller(invoke: Invoke) {
  return async <T>(channel: string, ...args: unknown[]): Promise<T> => {
    // SAFETY: every main-process handler wraps its reply in NaiVaultResult<T>
    // (see asResult in src/main/naivault/ipc/result.ts); the IPC transport
    // erases that generic, so the wire contract is restated here for unwrapping.
    const result = (await invoke(channel, ...args)) as NaiVaultResult<T>
    return unwrapNaiVaultResult(result)
  }
}
