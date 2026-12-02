export type VaultLockMode = 'open' | 'password'

export interface VaultSession {
  id: string
  vaultPath: string
  lockMode: VaultLockMode
  openedAt: string
  source?: 'local' | 'remote'
  remoteHost?: string
  /** Which of the remote host's vaults this is; together with `remoteHost` it names the vault. */
  remoteVaultId?: string
  remoteAccess?: 'read' | 'write'
  schemaVersion?: number
  backcompatTarget?: number | null
  needsMigration?: boolean
  /**
   * Set for a legacy `.naivl` vault, which must be upgraded before it opens: the `.nvlhd`
   * file the upgrade writes next to it. The session shows only the upgrade page until then.
   */
  upgradeTargetPath?: string
  /** Human name for switchers: the vault file name, or the advertised file name of a remote vault. */
  displayName?: string
  /** Advertised computer name of a remote vault's host, e.g. `Ramas-MacBook`. */
  remoteComputerName?: string
  /**
   * The vault is still open (its LAN server keeps serving) but the app UI was locked with
   * "Lock this app". Only appears in `listOpenVaults`; data calls reject until it is unlocked.
   */
  locked?: boolean
}

export interface CreateVaultRequest {
  vaultPath: string
  lockMode: VaultLockMode
  password?: string
  /** Make the created vault the active one (default true). */
  activate?: boolean
}

export interface OpenVaultRequest {
  vaultPath: string
  password?: string
  /** Make the opened vault the active one (default true). Opening an already-open path returns that session. */
  activate?: boolean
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
  /** The vault to close; omitted means the active vault. Other open vaults stay open. */
  sessionId?: string
}

export interface CloseVaultResponse {
  closed: true
}

/**
 * Every vault open in this app process. Several can be open at once; exactly one (or none)
 * is active, which is the one the UI shows and NovelAI captures import into.
 */
export interface OpenVaultsState {
  /** In the order they were opened. Includes `locked` hosted vaults. */
  sessions: VaultSession[]
  /** Always an unlocked session from `sessions`, or null when none is unlocked. */
  activeSessionId: string | null
}

export interface SetActiveVaultRequest {
  sessionId: string
}

/** Broadcast to every window whenever a vault opens, closes, locks, unlocks or becomes active. */
export type OpenVaultsChangedEvent = OpenVaultsState
