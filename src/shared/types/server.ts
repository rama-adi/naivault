import type { VaultSession } from './vault'

export type RemoteAccess = 'none' | 'read' | 'write'

export interface ItemAccessRule {
  imageId: string
  access: RemoteAccess
}

export interface VaultServerInfo {
  state: 'stopped' | 'running'
  port?: number
  localAddress?: string
  networkAddresses: string[]
  /** Whether the embedded server is reachable from other devices on the LAN. */
  lanEnabled: boolean
  requiresPassword: boolean
  defaultAccess: RemoteAccess
  itemRules: ItemAccessRule[]
  protocolVersion: 1
}

export interface StartVaultServerRequest {
  sessionId: string
  preferredPort?: number
  defaultAccess?: RemoteAccess
  itemRules?: ItemAccessRule[]
}

export interface StopVaultServerRequest {
  sessionId: string
}

export interface UpdateVaultServerAccessRequest {
  sessionId: string
  defaultAccess: RemoteAccess
  itemRules: ItemAccessRule[]
}

export interface ConnectRemoteVaultRequest {
  host: string
  password?: string
}

export interface ConnectRemoteVaultResponse {
  session: VaultSession
}

export interface ScanRemoteVaultsRequest {
  /** How long to wait for replies; defaults to 2000ms inside the native module. */
  timeoutMs?: number
}

/**
 * One LAN vault found by scanning. A server answers once per network
 * interface, so several addresses can belong to the same vault; try them in
 * order until one connects.
 */
export interface DiscoveredRemoteVault {
  addresses: string[]
  port: number
  /** Stable for one server run; use it to dedupe repeated scans. */
  instanceId: string
  authRequired: boolean
  protocolVersion: number
}

export interface LockVaultServerRequest {
  sessionId: string
}

export interface UnlockVaultServerRequest {
  password?: string
}
