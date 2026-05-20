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

export function createNaiVaultError(code: NaiVaultErrorCode, cause?: unknown): NaiVaultError {
  return {
    code,
    message: naivaultErrorMessages[code],
    cause: cause instanceof Error ? cause.message : typeof cause === 'string' ? cause : undefined
  }
}

export function isNaiVaultError(value: unknown): value is NaiVaultError {
  if (!value || typeof value !== 'object') return false

  const maybeError = value as Partial<NaiVaultError>
  return (
    typeof maybeError.code === 'string' &&
    maybeError.code in naivaultErrorMessages &&
    typeof maybeError.message === 'string'
  )
}

export function normalizeNaiVaultError(value: unknown): NaiVaultError {
  return isNaiVaultError(value) ? value : createNaiVaultError('native_failure', value)
}

export function unwrapNaiVaultResult<T>(result: NaiVaultResult<T>): T {
  if (result.ok) return result.value
  throw new NaiVaultApiError(result.error)
}
