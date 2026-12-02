export const naivaultErrorMessages = {
  not_implemented: 'Not available for remote or read-only vaults.',
  closed_session: 'Vault session ended. Reopen the vault.',
  missing_password: 'Password required.',
  unexpected_password: 'This vault has no password. Leave the password field blank.',
  wrong_password: 'Wrong password.',
  wrong_code: 'Invalid or expired pairing code.',
  pairing_required: 'Pairing code required. Enter the 6-digit code shown on the host.',
  rate_limited: 'Too many failed attempts. Wait a moment.',
  missing_file: 'Vault file not found.',
  legacy_vault: 'Older vault format. Open it in NaiVault to upgrade.',
  vault_in_use: 'Vault is already open in another window or process.',
  invalid_vault: 'Not a valid NaiVault vault.',
  read_only_vault: 'Vault is read-only. Make the file and folder writable, or move the vault.',
  unreachable_host: 'Cannot reach host. Check the address, port, and network.',
  invalid_import: 'Unsupported image. Use a PNG with NovelAI metadata.',
  missing_metadata: 'PNG has no NovelAI metadata.',
  access_denied: 'Host is read-only. Set LAN default access to Read/write on the host.',
  novelai_too_large: 'Selection is too large for NovelAI. Choose fewer or smaller images.',
  invalid_request: 'Malformed request.',
  native_failure: 'Unexpected vault error.'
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
