/** How images reach the ingest list. */
export type BulkMode = 'files' | 'temp' | 'folder'

export type BulkPhase = 'idle' | 'preparing' | 'scanning' | 'ready' | 'ingesting' | 'error'

export interface ProgressState {
  current: number
  total: number
  fileName: string | null
}

export interface IngestOutcome {
  imported: number
  failed: number
  cancelled: boolean
  /** Imported images whose category assignment failed; they stay imported. */
  assignFailed?: number
  /** Scan-folder mode: imported sources moved to the trash. */
  trashed?: number
  /** Scan-folder mode: imported sources that could not be moved to the trash. */
  trashFailed?: number
  /** Temp mode: the staging folder was removed after a complete ingest. */
  folderRemoved?: boolean
}
