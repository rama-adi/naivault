import type { NovelAIMetadata } from './novelai'

export interface FullImageRequest {
  sessionId: string
  imageId: string
  includeMetadata?: boolean
}

export interface FullImage {
  imageId: string
  mimeType: string
  width?: number
  height?: number
  data: Uint8Array
  metadata?: NovelAIMetadata
}

export interface ThumbnailRequest {
  sessionId: string
  imageId: string
}

/** A stored thumbnail as raw image bytes, typed by its content. */
export interface ThumbnailImage {
  mimeType: string
  data: Uint8Array<ArrayBuffer>
}

export interface CopyFullImageRequest {
  sessionId: string
  imageId: string
}

export interface CopyFullImageResponse {
  copied: true
}

export interface ImageMetadataRequest {
  sessionId: string
  imageId: string
}

export interface InsertImageRequest {
  sessionId: string
  imageId?: string
  metadataCommentJson: string
  imageType: string
  image: Uint8Array
  thumbnail: Uint8Array
  createdAt?: number
}

export interface InsertImageResponse {
  imageId: string
}

export interface DeleteImageRequest {
  sessionId: string
  imageId: string
}

export interface DeleteImageResponse {
  deleted: boolean
}
