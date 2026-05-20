export type BulkPhase = 'intro' | 'preparing' | 'ready' | 'scanning' | 'ingesting' | 'folder_error'

export interface ProgressState {
  current: number
  total: number
  fileName: string | null
}
