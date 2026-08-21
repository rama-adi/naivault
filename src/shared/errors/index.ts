export const naivaultErrorMessages = {
  not_implemented: 'NaiVault backend operation is not implemented yet.',
  closed_session: 'The vault session is closed.',
  missing_password: 'A password is required for this vault.',
  unexpected_password: 'This vault does not accept a password.',
  wrong_password: 'The password is incorrect.',
  missing_file: 'The vault file does not exist.',
  invalid_vault: 'The selected file is not a valid NaiVault vault.',
  invalid_import: 'The selected image cannot be imported.',
  missing_metadata: 'The selected image does not contain NovelAI metadata.',
  native_failure: 'The native vault backend failed.'
} as const

export type NaiVaultErrorCode = keyof typeof naivaultErrorMessages

export interface NaiVaultError {
  code: NaiVaultErrorCode
  message: string
  cause?: string
}

export type NaiVaultResult<T> = { ok: true; value: T } | { ok: false; error: NaiVaultError }

export class NaiVaultApiError extends Error implements NaiVaultError {
  readonly code: NaiVaultErrorCode
  readonly cause?: string

  constructor(error: NaiVaultError) {
    super(error.message)
    this.name = 'NaiVaultApiError'
    this.code = error.code
    this.cause = error.cause
  }
}

/** Values that may be attached as diagnostic context to a {@link NaiVaultError}. */
export type NaiVaultErrorCause = Error | string

export function createNaiVaultError(
  code: NaiVaultErrorCode,
  cause?: NaiVaultErrorCause
): NaiVaultError {
  return {
    code,
    message: naivaultErrorMessages[code],
    cause: cause instanceof Error ? cause.message : cause
  }
}

/**
 * Shape of an error envelope as it crosses the IPC boundary, before validation.
 * Every field is optional because untrusted payloads may omit or mistype them.
 */
export interface NaiVaultSerializedError {
  code?: string
  message?: string
  cause?: string
}

export function isNaiVaultError(
  value: NaiVaultSerializedError | Error | string | null | undefined
): value is NaiVaultError {
  if (!value || !(value instanceof Object)) return false
  if (!('code' in value) || !('message' in value)) return false

  return (
    value.code !== undefined && value.code in naivaultErrorMessages && value.message !== undefined
  )
}

export function normalizeNaiVaultError(
  value: NaiVaultSerializedError | Error | string | null | undefined
): NaiVaultError {
  if (isNaiVaultError(value)) return value
  if (value instanceof Error) return createNaiVaultError('native_failure', value)
  if (value instanceof Object) return createNaiVaultError('native_failure')
  return createNaiVaultError('native_failure', value ?? undefined)
}

export function unwrapNaiVaultResult<T>(result: NaiVaultResult<T>): T {
  if (result.ok) return result.value
  throw new NaiVaultApiError(result.error)
}
