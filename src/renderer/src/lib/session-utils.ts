import {
  naivaultErrorMessages,
  type NaiVaultErrorCode,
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

/**
 * The vault error code behind a rejection, or null for anything else. Like
 * {@link isMissingPasswordError}, it falls back to the canonical message because the IPC bridge
 * can drop `code`.
 */
export function naivaultErrorCode(error: CaughtError): NaiVaultErrorCode | null {
  if (!(error instanceof Object)) return null
  if ('code' in error && error.code !== undefined && error.code in naivaultErrorMessages) {
    // SAFETY: the `in` check above proves the code is one of the known NaiVaultErrorCode keys.
    return error.code as NaiVaultErrorCode
  }
  if (!('message' in error)) return null
  const match = Object.entries(naivaultErrorMessages).find(
    ([, message]) => message === error.message
  )
  // SAFETY: the entries of `naivaultErrorMessages` are keyed by NaiVaultErrorCode.
  return match ? (match[0] as NaiVaultErrorCode) : null
}

/** "Your other open vault stays open." for however many other vaults are open. */
export function otherVaultsStayOpen(others: number): string {
  return others === 1
    ? 'Your other open vault stays open.'
    : `Your other ${others} open vaults stay open.`
}

/** What locking the active vault does, for the lock buttons' confirmations and cards. */
export function lockVaultDescription(otherVaultsOpen: number): string {
  return otherVaultsOpen > 0
    ? `Closes this vault and clears its loaded images and categories. ${otherVaultsStayOpen(otherVaultsOpen)}`
    : 'Locks the vault and returns to the splash screen. All loaded images and categories will be cleared.'
}
