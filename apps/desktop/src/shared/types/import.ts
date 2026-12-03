import type { Caption } from './gallery'
import type { NovelAIMetadata } from './novelai'

export interface ImportPreviewRequest {
  sessionId?: string
  filePath: string
}

export interface ImportPreview {
  filePath: string
  fileName: string
  mimeType?: string
  width?: number
  height?: number
  createdAt?: string
  metadataCommentJson?: string
  metadata: NovelAIMetadata | null
  captions: Caption[]
  thumbnail?: Uint8Array
  canImport: boolean
  error?: string
}

export interface SelectImportFileResponse {
  filePath: string | null
}

export interface SelectImportFilesResponse {
  filePaths: string[]
}

export interface ImportImageFileRequest {
  sessionId: string
  filePath: string
}

export interface ImportImageFileResponse {
  imageId: string
  preview: ImportPreview
}
