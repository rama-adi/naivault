/** The Chromium partition that holds the embedded NovelAI login; `persist:` keeps it on disk. */
export const NOVELAI_PARTITION = 'persist:novelai'
export const NOVELAI_ORIGIN = 'https://novelai.net'
export const NOVELAI_START_URL = `${NOVELAI_ORIGIN}/image`

/** The NovelAI tools the app embeds, each in its own warm webview. */
export type NovelAiPage = 'image' | 'inspect'
export const NOVELAI_PAGES: readonly NovelAiPage[] = ['image', 'inspect']
export const NOVELAI_PAGE_URLS = {
  image: NOVELAI_START_URL,
  inspect: `${NOVELAI_ORIGIN}/inspect`
} satisfies Record<NovelAiPage, string>

export type NovelAiDownloadKind = 'image' | 'archive'

export type NovelAiDownloadState =
  | 'downloading'
  | 'importing'
  | 'imported'
  | 'duplicate'
  | 'failed'
  | 'cancelled'

/** One file NovelAI handed to the browser this app session, and what became of it. */
export interface NovelAiDownload {
  id: string
  fileName: string
  kind: NovelAiDownloadKind
  state: NovelAiDownloadState
  receivedBytes: number
  totalBytes: number
  startedAt: string
  /** Images found in an archive (1 for a single image once it finishes). */
  found: number
  imported: number
  duplicates: number
  failed: number
  /** First failure, for display. */
  error?: string
  imageIds: string[]
  /** The vault that was active when the download started; its images land there even after a switch. */
  sessionId?: string
  /** Display name of that vault, kept for the downloads list after it closes. */
  vaultName?: string
}

/** Per-vault settings for images captured from NovelAI. */
export interface NovelAiConfig {
  /** Categories every captured image is assigned to; empty keeps them uncategorized. */
  autoCategoryIds: string[]
}

/**
 * Where images captured from NovelAI are saved. `sessionId` is an open vault, or null to
 * follow the active vault. A chosen vault that closes or locks reverts to null.
 */
export interface NovelAiCaptureVault {
  sessionId: string | null
}

export interface SetNovelAiConfigRequest {
  sessionId: string
  config: NovelAiConfig
}

/**
 * Vault images to hand to a NovelAI page: pasted into image generation (which then asks
 * how to use them), or put into the inspect page's image input.
 */
export interface InsertNovelAiImagesRequest {
  sessionId: string
  page: NovelAiPage
  imageIds: string[]
}

export interface InsertNovelAiImagesResponse {
  inserted: number
}

/** A file chooser the NovelAI page opened; the vault app offers its image picker first. */
export interface NovelAiFileChooser {
  id: string
  multiple: boolean
}

export type NovelAiFileChooserChoice =
  | { kind: 'vault'; imageIds: string[] }
  /** Fall back to the operating system's file dialog. */
  | { kind: 'system' }
  | { kind: 'cancel' }

export interface ResolveNovelAiFileChooserRequest {
  sessionId: string
  chooserId: string
  choice: NovelAiFileChooserChoice
}
