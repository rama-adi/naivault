import { createHash } from 'node:crypto'
import type {
  AssignCategoryRequest,
  AssignCategoryResponse,
  FullImage,
  FullImageRequest,
  InsertImageRequest,
  InsertImageResponse,
  NovelAiConfig,
  ThumbnailPage,
  ThumbnailPageRequest,
  VaultSession
} from '../../../shared/types'
import { createNaiVaultError } from '../../../shared/errors'
import { readImportImageForInsert } from '../import-support'

/** The slice of the session service the importer needs; the real service satisfies it. */
export interface NovelAiVaultPort {
  getSession(): VaultSession | null
  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage>
  insertImage(request: InsertImageRequest): Promise<InsertImageResponse>
  assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse>
  loadFullImage(request: FullImageRequest): Promise<FullImage>
}

export interface ImportedImage {
  status: 'imported' | 'duplicate'
  imageId: string
}

export type NovelAiImporter = (filePath: string) => Promise<ImportedImage>

/**
 * Captured images get an id derived from their bytes, so the same PNG arriving twice
 * (single download, then again inside a bulk ZIP) lands in the vault once.
 */
export function contentImageId(image: Uint8Array): string {
  return `nai_${createHash('sha256').update(image).digest('hex')}`
}

export function createVaultImporter(
  vault: NovelAiVaultPort,
  configFor: (session: VaultSession) => NovelAiConfig
): NovelAiImporter {
  return async (filePath) => {
    const session = vault.getSession()
    if (!session) throw createNaiVaultError('closed_session', 'No vault is open to receive it.')
    const insert = await readImportImageForInsert(filePath)
    const imageId = contentImageId(insert.image)

    const existing = await vault.loadThumbnailPage({
      sessionId: session.id,
      limit: 1,
      imageIds: [imageId],
      includeThumbnailBytes: false
    })
    if (existing.items.length > 0) return { status: 'duplicate', imageId }

    await vault.insertImage({
      sessionId: session.id,
      imageId,
      metadataCommentJson: insert.metadataCommentJson,
      imageType: insert.imageType,
      image: insert.image,
      thumbnail: insert.thumbnail,
      createdAt: insert.createdAt
    })
    // A deleted category must not undo an import that already succeeded.
    await Promise.allSettled(
      configFor(session).autoCategoryIds.map((categoryId) =>
        vault.assignCategory({ sessionId: session.id, imageId, categoryId })
      )
    )
    return { status: 'imported', imageId }
  }
}
