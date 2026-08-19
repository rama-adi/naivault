export type VaultLockMode = 'open' | 'password'

export interface VaultSession {
  id: string
  vaultPath: string
  lockMode: VaultLockMode
  openedAt: string
  source?: 'local' | 'remote'
  remoteHost?: string
  remoteAccess?: 'read' | 'write'
  schemaVersion?: number
  backcompatTarget?: number | null
  needsMigration?: boolean
}

export interface CreateVaultRequest {
  vaultPath: string
  lockMode: VaultLockMode
  password?: string
}

export interface OpenVaultRequest {
  vaultPath: string
  password?: string
}

export interface SelectVaultPathResponse {
  vaultPath: string | null
}

export interface CheckVaultPathsExistRequest {
  vaultPaths: string[]
}

export interface CheckVaultPathsExistResponse {
  existing: string[]
}

export interface CloseVaultRequest {
  sessionId?: string
}

export interface CloseVaultResponse {
  closed: true
}
