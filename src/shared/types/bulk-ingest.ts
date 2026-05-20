import type { ImportPreview } from './import'

export interface BulkIngestFolder {
  folderPath: string
  uploadPath: string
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
