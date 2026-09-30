import type { ImportPreview } from './import'

export interface BulkIngestFolder {
  folderPath: string
  /** A user-chosen folder scanned in place (non-recursive), never deleted by NaiVault. */
  external?: boolean
  uploadPath: string
}

export interface BulkIngestPreviewFilesRequest {
  filePaths: string[]
}

/** Moves imported source files from a user-chosen import folder to the OS trash. */
export interface BulkIngestTrashSourcesRequest {
  folderPath: string
  filePaths: string[]
}

export interface BulkIngestTrashSourcesResponse {
  trashed: string[]
  failed: number
}

export interface BulkIngestFolderRequest {
  folderPath: string
}

export interface BulkIngestScanRequest {
  folderPath: string
}

export interface BulkIngestScanRow extends ImportPreview {
  relativePath: string
  supported: boolean
}

export interface BulkIngestScanResponse {
  folderPath: string
  rows: BulkIngestScanRow[]
}

export interface BulkIngestCleanupResponse {
  cleaned: boolean
}

export interface BulkIngestDropFilesRequest {
  folderPath: string
  filePaths: string[]
}

export interface BulkIngestDropFilesResponse {
  copied: number
  skipped: number
}
