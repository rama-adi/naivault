export const naivaultErrorMessages = {
  not_implemented: 'This action is not available for remote or read-only vault sessions.',
  closed_session: 'This vault session has ended. Reopen the vault and try again.',
  missing_password: 'This vault is password protected. Enter its password first.',
  unexpected_password: 'This vault has no password, so leave the password field empty.',
  wrong_password: 'That password is incorrect. Check it and try again.',
  wrong_code:
    'That pairing code is wrong or has expired. Enter the 6-digit code the host shows now.',
  pairing_required:
    'This vault needs a pairing code. Enter the 6-digit code shown on the host under Server access.',
  rate_limited: 'Too many failed attempts. Wait a moment, then try again.',
  missing_file: 'The vault file no longer exists at that location.',
  legacy_vault:
    'This vault was made by an older NaiVault. Open it in NaiVault to upgrade it to the current format.',
  vault_in_use: 'This vault is already open in another NaiVault window or process.',
  invalid_vault: 'That is not a valid NaiVault vault. Check the file path or server address.',
  read_only_vault:
    'NaiVault cannot write to this vault. Make sure the file and its folder are not read-only, or copy the vault to a writable folder.',
  unreachable_host:
    'No vault server answered at that address. Check the IP and port, make sure the host vault is open to LAN, and confirm both devices are on the same network.',
  invalid_import: 'This image cannot be imported. Use a PNG file with NovelAI metadata.',
  missing_metadata: 'This PNG has no NovelAI metadata to import.',
  access_denied:
    'The host is blocking changes from other devices. On the host, set LAN default access to Read/write, then retry.',
  novelai_too_large: 'That is more than NovelAI can take at once. Choose fewer or smaller images.',
  invalid_request: 'NaiVault received a malformed request. Restart the app and try again.',
  native_failure:
    'The vault engine hit an unexpected error. Try again, and restart the app if it keeps happening.'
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
