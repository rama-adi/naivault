import type { NovelAiConfig, NovelAiDownload, VaultSession } from '../../../shared/types'
import { createNaiVaultError } from '../../../shared/errors'
import type { NovelAiConfigStore } from './config-store'
import { NovelAiDownloadManager } from './download-manager'
import { createVaultImporter, type NovelAiVaultPort } from './vault-importer'

/** What the IPC layer needs from the NovelAI integration. */
export interface NovelAiHost {
  listDownloads(): NovelAiDownload[]
  clearDownloads(): NovelAiDownload[]
  getConfig(session: VaultSession): NovelAiConfig
  setConfig(session: VaultSession, config: NovelAiConfig): Promise<NovelAiConfig>
}

/** Used when the app runs without the embed wired up (unit tests, headless callers). */
export const inertNovelAiHost: NovelAiHost = {
  listDownloads: () => [],
  clearDownloads: () => [],
  getConfig: () => ({ autoCategoryIds: [] }),
  setConfig: async (_session, config) => config
}

export interface NovelAiControllerOptions {
  config: NovelAiConfigStore
  tempRoot: string
  emit: (download: NovelAiDownload) => void
}

/**
 * Owns the capture pipeline. The vault is bound after the session service exists, since
 * the service is created by IPC registration while downloads need it to import.
 */
export class NovelAiController implements NovelAiHost {
  readonly downloads: NovelAiDownloadManager
  private vault: NovelAiVaultPort | null = null

  constructor(private readonly options: NovelAiControllerOptions) {
    const importer = (filePath: string): ReturnType<ReturnType<typeof createVaultImporter>> => {
      if (!this.vault) throw createNaiVaultError('closed_session', 'No vault is open.')
      return createVaultImporter(this.vault, (session) => this.getConfig(session))(filePath)
    }
    this.downloads = new NovelAiDownloadManager({
      tempRoot: options.tempRoot,
      emit: options.emit,
      importer
    })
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
}

/** Category ids are vault-local, so settings are keyed by where the vault lives. */
function vaultKey(session: VaultSession): string {
  return `${session.source ?? 'local'}:${session.vaultPath}`
}
