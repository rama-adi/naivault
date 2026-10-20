import type {
  NovelAiCaptureVault,
  NovelAiConfig,
  NovelAiDownload,
  NovelAiFileChooser,
  NovelAiFileChooserChoice,
  NovelAiPage,
  InsertNovelAiImagesResponse,
  VaultSession
} from '../../../shared/types'
import { createNaiVaultError } from '../../../shared/errors'
import type { NovelAiConfigStore } from './config-store'
import { NovelAiDownloadManager } from './download-manager'
import { NovelAiGuestBridge, type GuestFile, type NovelAiGuestPort } from './guest-bridge'
import {
  captureImportTarget,
  createVaultImporter,
  type NovelAiImporter,
  type NovelAiVaultPort
} from './vault-importer'

/** What the IPC layer needs from the NovelAI integration. */
export interface NovelAiHost {
  listDownloads(): NovelAiDownload[]
  clearDownloads(): NovelAiDownload[]
  getConfig(session: VaultSession): NovelAiConfig
  setConfig(session: VaultSession, config: NovelAiConfig): Promise<NovelAiConfig>
  getCaptureVault(): NovelAiCaptureVault
  /** `session` null follows the active vault. */
  setCaptureVault(session: VaultSession | null): NovelAiCaptureVault
  insertImages(
    session: VaultSession,
    page: NovelAiPage,
    imageIds: string[]
  ): Promise<InsertNovelAiImagesResponse>
  resolveFileChooser(
    session: VaultSession,
    chooserId: string,
    choice: NovelAiFileChooserChoice
  ): Promise<void>
}

/** At most this much image data goes to the page per paste or pick. */
export const GUEST_FILE_LIMITS = { maxFiles: 16, maxTotalBytes: 128 * 1024 * 1024 }

/** Used when the app runs without the embed wired up (unit tests, headless callers). */
export const inertNovelAiHost: NovelAiHost = {
  listDownloads: () => [],
  clearDownloads: () => [],
  getConfig: () => ({ autoCategoryIds: [] }),
  setConfig: async (_session, config) => config,
  getCaptureVault: () => ({ sessionId: null }),
  setCaptureVault: () => ({ sessionId: null }),
  insertImages: async () => {
    throw createNaiVaultError('novelai_unavailable')
  },
  resolveFileChooser: async () => undefined
}

export interface NovelAiControllerOptions {
  config: NovelAiConfigStore
  tempRoot: string
  emit: (download: NovelAiDownload) => void
  emitFileChooser: (chooser: NovelAiFileChooser) => void
  chooseSystemFiles: (multiple: boolean) => Promise<string[]>
}

/**
 * Owns the capture pipeline. The vault is bound after the session service exists, since
 * the service is created by IPC registration while downloads need it to import. The
 * pipeline and its guests live for the whole app run; switching or closing vaults only
 * changes where the next download lands.
 */
export class NovelAiController implements NovelAiHost {
  readonly downloads: NovelAiDownloadManager
  private readonly guests: NovelAiGuestBridge
  private vault: NovelAiVaultPort | null = null
  /** Kept for this app run only: session ids do not outlive the vault being open. */
  private captureSessionId: string | null = null

  constructor(private readonly options: NovelAiControllerOptions) {
    const importer: NovelAiImporter = (filePath, target) => {
      if (!this.vault) throw createNaiVaultError('closed_session', 'No vault is open.')
      return createVaultImporter(this.vault, (session) => this.getConfig(session))(filePath, target)
    }
    this.downloads = new NovelAiDownloadManager({
      tempRoot: options.tempRoot,
      emit: options.emit,
      importer,
      resolveTarget: () =>
        this.vault ? captureImportTarget(this.vault, this.getCaptureVault().sessionId) : null
    })
    this.guests = new NovelAiGuestBridge({
      emitFileChooser: options.emitFileChooser,
      chooseSystemFiles: options.chooseSystemFiles
    })
  }

  attachGuest(guest: NovelAiGuestPort): void {
    this.guests.attach(guest)
  }

  bindVault(vault: NovelAiVaultPort): void {
    this.vault = vault
  }

  listDownloads(): NovelAiDownload[] {
    return this.downloads.list()
  }

  clearDownloads(): NovelAiDownload[] {
    return this.downloads.clearFinished()
  }

  getConfig(session: VaultSession): NovelAiConfig {
    return this.options.config.get(vaultKey(session))
  }

  setConfig(session: VaultSession, config: NovelAiConfig): Promise<NovelAiConfig> {
    return this.options.config.set(vaultKey(session), config)
  }

  getCaptureVault(): NovelAiCaptureVault {
    // A chosen vault that closed or locked reverts to following the active one.
    if (this.captureSessionId && !this.vault?.getOpenSession(this.captureSessionId)) {
      this.captureSessionId = null
    }
    return { sessionId: this.captureSessionId }
  }

  setCaptureVault(session: VaultSession | null): NovelAiCaptureVault {
    this.captureSessionId = session?.id ?? null
    return this.getCaptureVault()
  }

  async insertImages(
    session: VaultSession,
    page: NovelAiPage,
    imageIds: string[]
  ): Promise<InsertNovelAiImagesResponse> {
    // Inspect reads one image; generation takes several in one paste.
    const files = await this.loadGuestFiles(
      session,
      page === 'image' ? imageIds : imageIds.slice(0, 1)
    )
    await this.guests.insert(page, files)
    return { inserted: files.length }
  }

  resolveFileChooser(
    session: VaultSession,
    chooserId: string,
    choice: NovelAiFileChooserChoice
  ): Promise<void> {
    return this.guests.resolveFileChooser(chooserId, choice, (imageIds) =>
      this.loadGuestFiles(session, imageIds)
    )
  }

  /** Full images with their NovelAI metadata re-attached, so the page can read prompts. */
  private async loadGuestFiles(session: VaultSession, imageIds: string[]): Promise<GuestFile[]> {
    if (!this.vault) throw createNaiVaultError('closed_session')
    const ids = [...new Set(imageIds)]
    if (ids.length === 0) return []
    if (ids.length > GUEST_FILE_LIMITS.maxFiles) throw createNaiVaultError('novelai_too_large')
    const files: GuestFile[] = []
    let totalBytes = 0
    for (const imageId of ids) {
      const image = await this.vault.loadFullImage({
        sessionId: session.id,
        imageId,
        includeMetadata: true
      })
      totalBytes += image.data.byteLength
      if (totalBytes > GUEST_FILE_LIMITS.maxTotalBytes) {
        throw createNaiVaultError('novelai_too_large')
      }
      files.push({
        name: `${imageId}.${extensionFor(image.mimeType)}`,
        type: image.mimeType,
        data: image.data
      })
    }
    return files
  }
}

function extensionFor(mimeType: string): string {
  if (mimeType === 'image/jpeg') return 'jpg'
  if (mimeType === 'image/webp') return 'webp'
  return 'png'
}

/** Category ids are vault-local, so settings are keyed by where the vault lives. */
function vaultKey(session: VaultSession): string {
  return `${session.source ?? 'local'}:${session.vaultPath}`
}
