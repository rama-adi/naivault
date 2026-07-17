export type CompressionAlgorithm = 'none' | 'zstd' | 'zstd-max'

export interface VaultCompressionStats {
  originalVaultSize: number
  currentVaultSize: number
  originalPayloadBytes: number
  storedPayloadBytes: number
}

export interface VaultCompressionConfig extends VaultCompressionStats {
  algorithm: CompressionAlgorithm
}

export interface GetVaultCompressionRequest {
  sessionId: string
}

export interface CompressVaultRequest {
  sessionId: string
  algorithm: CompressionAlgorithm
}

export interface CompressVaultResponse extends VaultCompressionConfig {
  processed: number
  remaining: number
  total: number
  finalized: boolean
  /** Number of images loaded into the most recently completed compression queue. */
  queuedItems?: number
  /** Encrypted image and thumbnail bytes held by the most recently completed queue. */
  queuedBytes?: number
  /** Queue input-byte ceiling derived from currently available system memory. */
  queueByteBudget?: number
  /** Free system memory observed when the current queue budget was calculated. */
  availableMemoryBytes?: number
}

export type CompressionProgressPhase =
  | 'preparing'
  | 'compressing'
  | 'finalizing'
  | 'reopening'
  | 'completed'
  | 'error'

export interface CompressionProgressEvent extends CompressVaultResponse {
  sessionId: string
  state: 'running' | 'completed' | 'error'
  phase?: CompressionProgressPhase
  progress: number
  detail?: string
}
