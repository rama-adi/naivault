/** The Chromium partition that holds the embedded NovelAI login; `persist:` keeps it on disk. */
export const NOVELAI_PARTITION = 'persist:novelai'
export const NOVELAI_ORIGIN = 'https://novelai.net'
export const NOVELAI_START_URL = `${NOVELAI_ORIGIN}/image`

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
}

/** Per-vault settings for images captured from NovelAI. */
export interface NovelAiConfig {
  /** Categories every captured image is assigned to; empty keeps them uncategorized. */
  autoCategoryIds: string[]
}

export interface SetNovelAiConfigRequest {
  sessionId: string
  config: NovelAiConfig
}
