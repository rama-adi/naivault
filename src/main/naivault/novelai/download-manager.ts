import { randomUUID } from 'node:crypto'
import { createWriteStream } from 'node:fs'
import { mkdir, rm } from 'node:fs/promises'
import { basename, extname, join } from 'node:path'
import { pipeline } from 'node:stream/promises'
import yauzl from 'yauzl'
import {
  createNaiVaultError,
  normalizeNaiVaultError,
  type NaiVaultSerializedError
} from '../../../shared/errors'
import type { NovelAiDownload, NovelAiDownloadKind } from '../../../shared/types'
import { isNovelAiDownloadUrl } from './navigation-policy'
import type { ImportTarget, NovelAiImporter } from './vault-importer'

/** Guards against hostile or corrupt archives. NovelAI bulk exports are PNGs only. */
export const ARCHIVE_LIMITS = {
  maxEntries: 5000,
  maxEntryBytes: 64 * 1024 * 1024,
  maxTotalBytes: 4 * 1024 * 1024 * 1024
}

/** The part of Electron's DownloadItem the manager drives; tests pass a fake. */
export interface DownloadItemPort {
  getFilename(): string
  getURL(): string
  getTotalBytes(): number
  getReceivedBytes(): number
  setSavePath(path: string): void
  on(event: 'updated', listener: () => void): this
  once(event: 'done', listener: (event: DownloadDoneEvent, state: DownloadDoneState) => void): this
}

/** Electron passes its Event here; the manager never reads it. */
export interface DownloadDoneEvent {
  preventDefault(): void
}

export type DownloadDoneState = 'completed' | 'cancelled' | 'interrupted'

export interface NovelAiDownloadManagerOptions {
  tempRoot: string
  importer: NovelAiImporter
  /** Called with a fresh snapshot whenever a download changes. */
  emit: (download: NovelAiDownload) => void
  /**
   * The vault a download should land in, read when the download starts (the
   * active vault). Switching vaults mid-download does not redirect it.
   */
  resolveTarget: () => ImportTarget | null
}

/**
 * Captures what the embedded NovelAI page downloads: saves it to a private temp folder
 * (no Save dialog), imports PNGs into the vault that was active when the download
 * started, expands bulk ZIP exports, and always removes the temp files. Imports run
 * one at a time so a large ZIP cannot starve the vault worker. Downloads it does not
 * recognise are left to Chromium.
 */
export class NovelAiDownloadManager {
  private readonly downloads = new Map<string, NovelAiDownload>()
  private importQueue: Promise<void> = Promise.resolve()

  constructor(private readonly options: NovelAiDownloadManagerOptions) {}

  list(): NovelAiDownload[] {
    return [...this.downloads.values()].map((download) => ({ ...download }))
  }

  /** Drops finished entries from the tray; in-flight ones stay. */
  clearFinished(): NovelAiDownload[] {
    for (const [id, download] of this.downloads) {
      if (download.state !== 'downloading' && download.state !== 'importing') {
        this.downloads.delete(id)
      }
    }
    return this.list()
  }

  /** Returns whether the download was taken over (and must not show a Save dialog). */
  handle(item: DownloadItemPort): boolean {
    const fileName = safeFileName(item.getFilename())
    const kind = downloadKind(fileName)
    if (!kind || !isNovelAiDownloadUrl(item.getURL())) return false

    const id = randomUUID()
    const target = this.options.resolveTarget()
    const folder = join(this.options.tempRoot, id)
    const savePath = join(folder, fileName)
    // setSavePath must run synchronously inside will-download to suppress the dialog;
    // Chromium creates missing parent directories for the target path.
    item.setSavePath(savePath)

    const download: NovelAiDownload = {
      id,
      fileName,
      kind,
      state: 'downloading',
      receivedBytes: 0,
      totalBytes: item.getTotalBytes(),
      startedAt: new Date().toISOString(),
      found: 0,
      imported: 0,
      duplicates: 0,
      failed: 0,
      imageIds: [],
      sessionId: target?.sessionId,
      vaultName: target?.vaultName
    }
    this.downloads.set(id, download)
    this.publish(download)

    item.on('updated', () => {
      download.receivedBytes = item.getReceivedBytes()
      download.totalBytes = item.getTotalBytes()
      this.publish(download)
    })
    item.once('done', (_event, state) => {
      download.receivedBytes = item.getReceivedBytes()
      if (state !== 'completed') {
        download.state = state === 'cancelled' ? 'cancelled' : 'failed'
        if (state === 'interrupted') download.error = 'The download was interrupted.'
        this.publish(download)
        void rm(folder, { recursive: true, force: true })
        return
      }
      download.state = 'importing'
      this.publish(download)
      this.enqueue(() => this.ingest(download, target, savePath, folder))
    })
    return true
  }

  private enqueue(task: () => Promise<void>): void {
    this.importQueue = this.importQueue.then(task, task)
  }

  private async ingest(
    download: NovelAiDownload,
    startTarget: ImportTarget | null,
    savePath: string,
    folder: string
  ): Promise<void> {
    try {
      // With no vault open at the start, the one open once the file has
      // arrived receives it.
      const target = startTarget ?? this.options.resolveTarget()
      if (!target) throw createNaiVaultError('closed_session', 'No vault is open to receive it.')
      download.sessionId = target.sessionId
      download.vaultName = target.vaultName
      if (download.kind === 'image') {
        download.found = 1
        await this.importOne(download, target, savePath)
      } else {
        await this.ingestArchive(download, target, savePath, join(folder, 'extracted'))
      }
      download.state = settledState(download)
    } catch (error) {
      download.state = 'failed'
      // SAFETY: importer, fs and zip rejections are Error instances or NaiVault envelopes.
      download.error ??= errorText(error as Error | NaiVaultSerializedError)
    } finally {
      this.publish(download)
      await rm(folder, { recursive: true, force: true }).catch(() => undefined)
    }
  }

  private async importOne(
    download: NovelAiDownload,
    target: ImportTarget,
    filePath: string
  ): Promise<void> {
    try {
      const result = await this.options.importer(filePath, target)
      if (result.status === 'duplicate') download.duplicates += 1
      else {
        download.imported += 1
        download.imageIds.push(result.imageId)
      }
    } catch (error) {
      download.failed += 1
      // SAFETY: importer rejections are Error instances or NaiVault envelopes.
      download.error ??= errorText(error as Error | NaiVaultSerializedError)
    }
  }

  private async ingestArchive(
    download: NovelAiDownload,
    importTarget: ImportTarget,
    archivePath: string,
    extractTo: string
  ): Promise<void> {
    await mkdir(extractTo, { recursive: true })
    const zip = await openZip(archivePath)
    let totalBytes = 0
    let index = 0
    try {
      for await (const entry of zipEntries(zip)) {
        if (entry.fileName.endsWith('/') || extname(entry.fileName).toLowerCase() !== '.png') {
          continue
        }
        index += 1
        if (index > ARCHIVE_LIMITS.maxEntries) {
          throw new Error(`The archive has more than ${ARCHIVE_LIMITS.maxEntries} images.`)
        }
        totalBytes += entry.uncompressedSize
        if (
          entry.uncompressedSize > ARCHIVE_LIMITS.maxEntryBytes ||
          totalBytes > ARCHIVE_LIMITS.maxTotalBytes
        ) {
          throw new Error('The archive is larger than NaiVault imports at once.')
        }
        download.found += 1
        // Entry names are never used as paths (no zip-slip); only the index is.
        const entryPath = join(extractTo, `${index}.png`)
        await pipeline(await openEntryStream(zip, entry), createWriteStream(entryPath))
        await this.importOne(download, importTarget, entryPath)
        await rm(entryPath, { force: true })
        this.publish(download)
      }
    } finally {
      zip.close()
    }
    if (download.found === 0) throw new Error('The archive contains no PNG images.')
  }

  private publish(download: NovelAiDownload): void {
    this.options.emit({ ...download, imageIds: [...download.imageIds] })
  }
}

function settledState(download: NovelAiDownload): NovelAiDownload['state'] {
  if (download.imported > 0) return 'imported'
  if (download.duplicates > 0 && download.failed === 0) return 'duplicate'
  return 'failed'
}

function downloadKind(fileName: string): NovelAiDownloadKind | null {
  const extension = extname(fileName).toLowerCase()
  if (extension === '.png') return 'image'
  if (extension === '.zip') return 'archive'
  return null
}

const UNSAFE_FILE_NAME_CHARACTERS = new Set(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])

function safeFileName(name: string): string {
  const base = Array.from(basename(name), (character) =>
    character.charCodeAt(0) < 0x20 || UNSAFE_FILE_NAME_CHARACTERS.has(character) ? '_' : character
  )
    .join('')
    .trim()
  return base.length > 0 ? base.slice(-180) : 'download'
}

/** Vault errors carry user-facing copy; plain errors (fs, zip) carry their own message. */
function errorText(error: Error | NaiVaultSerializedError): string {
  const normalized = normalizeNaiVaultError(error)
  if (normalized.code !== 'native_failure') return normalized.message
  return error instanceof Error && error.message ? error.message : normalized.message
}

function openZip(path: string): Promise<yauzl.ZipFile> {
  return new Promise((resolve, reject) => {
    yauzl.open(path, { lazyEntries: true, autoClose: false }, (error, zip) => {
      if (error || !zip) reject(error ?? new Error('Could not open the archive.'))
      else resolve(zip)
    })
  })
}

async function* zipEntries(zip: yauzl.ZipFile): AsyncGenerator<yauzl.Entry> {
  while (true) {
    const entry = await new Promise<yauzl.Entry | null>((resolve, reject) => {
      const onEntry = (next: yauzl.Entry): void => {
        cleanup()
        resolve(next)
      }
      const onEnd = (): void => {
        cleanup()
        resolve(null)
      }
      const onError = (error: Error): void => {
        cleanup()
        reject(error)
      }
      const cleanup = (): void => {
        zip.off('entry', onEntry)
        zip.off('end', onEnd)
        zip.off('error', onError)
      }
      zip.on('entry', onEntry)
      zip.on('end', onEnd)
      zip.on('error', onError)
      zip.readEntry()
    })
    if (!entry) return
    yield entry
  }
}

function openEntryStream(zip: yauzl.ZipFile, entry: yauzl.Entry): Promise<NodeJS.ReadableStream> {
  return new Promise((resolve, reject) => {
    zip.openReadStream(entry, (error, stream) => {
      if (error || !stream) reject(error ?? new Error('Could not read an archive entry.'))
      else resolve(stream)
    })
  })
}
