import { normalizeNaiVaultError } from '../../../shared/errors'
import type { NaiVaultResult, NaiVaultSerializedError } from '../../../shared'

export type Handler<TArgs extends unknown[], TValue> = (...args: TArgs) => Promise<TValue> | TValue

export async function asResult<TArgs extends unknown[], TValue>(
  handler: Handler<TArgs, TValue>,
  args: TArgs
): Promise<NaiVaultResult<TValue>> {
  try {
    return { ok: true, value: await handler(...args) }
  } catch (error) {
    // SAFETY: IPC handlers reject with Errors or already-shaped NaiVault
    // envelopes; NaiVaultSerializedError is the documented pre-validation
    // shape (every field optional), and normalizeNaiVaultError re-validates
    // it, so nothing unchecked escapes this boundary.
    return { ok: false, error: normalizeNaiVaultError(error as NaiVaultSerializedError) }
  }
}
