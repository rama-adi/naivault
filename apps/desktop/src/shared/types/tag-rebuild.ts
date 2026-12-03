export interface RebuildTagsRequest {
  sessionId: string
}

export interface RebuildTagsResponse {
  rebuiltCount: number
}

export type TagRebuildPhase = 'scanning' | 'rebuilding' | 'finalizing'

export interface TagRebuildProgressEvent {
  sessionId: string
  phase: TagRebuildPhase
  current: number
  total: number
  message?: string
}
