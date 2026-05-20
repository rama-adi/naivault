import { normalizeNaiVaultError } from '../../../shared/errors'
import type { NaiVaultResult } from '../../../shared'

export type Handler<TArgs extends unknown[], TValue> = (
  ...args: TArgs
) => Promise<TValue> | TValue

export async function asResult<TArgs extends unknown[], TValue>(
  handler: Handler<TArgs, TValue>,
  args: TArgs
): Promise<NaiVaultResult<TValue>> {
  try {
    return { ok: true, value: await handler(...args) }
  } catch (error) {
    return { ok: false, error: normalizeNaiVaultError(error) }
  }
}
