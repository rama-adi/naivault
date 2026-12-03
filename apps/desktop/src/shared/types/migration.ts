export interface MigrateVaultSchemaRequest {
  sessionId: string
  backcompatTarget: number | null
}

export interface MigrateVaultSchemaResponse {
  schemaVersion: number
  backcompatTarget: number | null
  migrated: true
  /** Set when a legacy `.naivl` was upgraded: the `.nvlhd` the session now uses. */
  vaultPath?: string
}

export type MigrationProgressState = 'running' | 'completed' | 'error'

export type MigrationWorkId =
  | 'prepare'
  | 'open_worker'
  | 'backfill_metadata'
  | 'compatibility'
  | 'convert_vault'
  | 'verify_vault'
  | 'reopen_vault'

export interface MigrationProgressEvent {
  sessionId: string
  state: MigrationProgressState
  workId: MigrationWorkId
  label: string
  detail?: string
  progress: number
  completedWorkIds: MigrationWorkId[]
}
