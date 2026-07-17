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
