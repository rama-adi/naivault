import { createHash } from 'node:crypto'
import { basename } from 'node:path'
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
import { readImportImageForInsert } from '../import-support'

/** The slice of the session service the importer needs; the real service satisfies it. */
export interface NovelAiVaultPort {
  /** The active vault: where new downloads are headed. */
  getSession(): VaultSession | null
  /** Any open, unlocked vault by id, or null once it has closed or locked. */
  getOpenSession(sessionId: string): VaultSession | null
  loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage>
  insertImage(request: InsertImageRequest): Promise<InsertImageResponse>
  assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse>
  loadFullImage(request: FullImageRequest): Promise<FullImage>
}

export interface ImportedImage {
  status: 'imported' | 'duplicate'
  imageId: string
}

/** The vault a download was headed for when it started. */
export interface ImportTarget {
  sessionId: string
  vaultName: string
}

export type NovelAiImporter = (filePath: string, target: ImportTarget) => Promise<ImportedImage>

/** The active vault as an import target, or null when none is open. */
export function activeImportTarget(vault: NovelAiVaultPort): ImportTarget | null {
  const session = vault.getSession()
  return session ? { sessionId: session.id, vaultName: vaultDisplayName(session) } : null
}

/**
 * The vault captures should land in: the chosen one while it is open and unlocked,
 * otherwise the active vault.
 */
export function captureImportTarget(
  vault: NovelAiVaultPort,
  chosenSessionId: string | null
): ImportTarget | null {
  const chosen = chosenSessionId ? vault.getOpenSession(chosenSessionId) : null
  return chosen
    ? { sessionId: chosen.id, vaultName: vaultDisplayName(chosen) }
    : activeImportTarget(vault)
}

export function vaultDisplayName(session: VaultSession): string {
  return session.displayName ?? basename(session.vaultPath)
}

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
  return async (filePath, target) => {
    // Never fall back to whichever vault is active now: the user may have
    // switched since the download started, and it belongs where it began.
    const session = vault.getOpenSession(target.sessionId)
    if (!session) {
      throw new Error(`${target.vaultName} was closed or locked before this image could be saved.`)
    }
    const insert = await readImportImageForInsert(filePath)
    const imageId = contentImageId(insert.image)

    const existing = await vault.loadThumbnailPage({
      sessionId: session.id,
      limit: 1,
      imageIds: [imageId]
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
