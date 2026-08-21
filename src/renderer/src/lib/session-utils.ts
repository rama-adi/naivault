import {
  naivaultErrorMessages,
  type NaiVaultSerializedError,
  type VaultLockMode
} from '../../../shared'

export const defaultVaultPath = '~/Documents/naivault.naivl'

interface LockFormState {
  vaultPath: string
  lockMode: VaultLockMode
  password: string
}

export function canSubmitCreate(formState: LockFormState): boolean {
  return Boolean(
    formState.vaultPath.trim() &&
    (formState.lockMode === 'open' || formState.password.trim().length > 0)
  )
}

export function normalizeVaultPath(vaultPath: string): string {
  return vaultPath.trim() || defaultVaultPath
}

export function vaultName(vaultPath: string | undefined): string {
  if (!vaultPath) return 'No vault'
  return vaultPath.split(/[\\/]/).filter(Boolean).at(-1) ?? vaultPath
}

export function lockModeLabel(lockMode: VaultLockMode | undefined): string {
  if (lockMode === 'password') return 'Password protected'
  if (lockMode === 'open') return 'Open'
  return 'Unknown'
}

export function formatDate(date: string | undefined): string {
  if (!date) return 'Unknown'
  const parsed = new Date(date)
  if (Number.isNaN(parsed.getTime())) return date
  return parsed.toLocaleString()
}

/**
 * Everything a `catch` clause can hand us in this app: real `Error` instances,
 * structured-clone envelopes from the IPC bridge, ad-hoc thrown strings, or
 * rejections with no reason at all. Callers assert with a `SAFETY:` comment at
 * the boundary; these helpers remain the parsers.
 */
export type CaughtError = Error | NaiVaultSerializedError | string | undefined

export function errorMessage(error: CaughtError): string {
  if (error instanceof Error) return error.message
  return String(error)
}

// Electron's contextBridge clones errors via structured-clone, which only
// preserves `name`/`message`/`stack` and drops custom properties like `code`.
// Match on `code` when available, and fall back to the canonical message.
export function isMissingPasswordError(error: CaughtError): boolean {
  if (!(error instanceof Object)) return false
  if ('code' in error && error.code === 'missing_password') return true
  return 'message' in error && error.message === naivaultErrorMessages.missing_password
}
