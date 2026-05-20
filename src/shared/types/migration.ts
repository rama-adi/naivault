export interface MigrateVaultSchemaRequest {
  sessionId: string
  backcompatTarget: number | null
}

export interface MigrateVaultSchemaResponse {
  schemaVersion: number
  backcompatTarget: number | null
  migrated: true
}

export type MigrationProgressState = 'running' | 'completed' | 'error'

export type MigrationWorkId =
  | 'prepare'
  | 'open_worker'
  | 'backfill_metadata'
  | 'compatibility'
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
