import type { VaultLockMode } from '../../../shared'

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

export function canSubmitOpen(formState: LockFormState): boolean {
  return Boolean(formState.lockMode === 'open' || formState.password.trim().length > 0)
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

export function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message
  return String(error)
}
