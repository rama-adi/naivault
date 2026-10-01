import type { VaultSession } from './vault'

export type RemoteAccess = 'none' | 'read' | 'write'

/**
 * How clients log in to a hosted vault (protocol v3): with the vault
 * password, with a pairing code (then a remembered device key), or openly.
 * Every mode encrypts the traffic; only `open` lets anyone on the network in.
 */
export type ServerAuthMode = 'password' | 'pairing' | 'open'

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
  authMode: ServerAuthMode
  /** The exact name other devices see when they scan the local network. */
  discoverableAs?: string
  defaultAccess: RemoteAccess
  itemRules: ItemAccessRule[]
  protocolVersion: 3
}

/** The host's "Require pairing code" switch and, while it is on, the current code. */
export interface PairingStatus {
  required: boolean
  /** Pairing applies only to open vaults; password vaults use the password. */
  available: boolean
  /** The 6-digit code new devices enter, while pairing is on and the server runs. */
  code?: string
  /** Milliseconds until the code is replaced. */
  expiresInMs?: number
}

/** A device that paired with a hosted vault. Stored inside the vault. */
export interface PairedDevice {
  id: string
  name: string
  /** ISO timestamp. */
  pairedAt: string
  /** ISO timestamp of the device's last login, if it logged in since pairing. */
  lastSeenAt?: string
}

export interface GetPairingStatusRequest {
  /** Defaults to the active vault. */
  sessionId?: string
}

export interface SetPairingRequiredRequest {
  sessionId?: string
  required: boolean
}

export interface ListPairedDevicesRequest {
  sessionId?: string
}

export interface RemovePairedDeviceRequest {
  sessionId?: string
  deviceId: string
}

export interface RemovePairedDeviceResponse {
  removed: boolean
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
  /** The 6-digit code the host shows, for a first connection to a pairing vault. */
  pairingCode?: string
  /** Make the connected vault the active one (default true). Connecting to an already-open endpoint returns that session. */
  activate?: boolean
  /** Labels from a LAN scan, used when the server's `/v1/info` does not report its own. */
  displayName?: string
  computerName?: string
}

/** Checks a remote vault's password without opening a session. */
export interface VerifyRemoteVaultRequest {
  host: string
  password?: string
  /** Pairs this device when given; the code is single use. */
  pairingCode?: string
}

/**
 * Rejects with `wrong_password`, `missing_password`, `pairing_required`,
 * `wrong_code`, `rate_limited`, `unreachable_host`, etc. when verification fails.
 */
export interface VerifyRemoteVaultResponse {
  endpoint: string
  authRequired: boolean
  authMode: ServerAuthMode
  mode: 'read' | 'write'
  fileName?: string
  computerName?: string
}

export interface GetVaultServerRequest {
  /** Defaults to the active vault. */
  sessionId?: string
}

export interface ConnectRemoteVaultResponse {
  session: VaultSession
}

export interface ScanRemoteVaultsRequest {
  /** How long to wait for replies; defaults to 2000ms inside the native module. */
  timeoutMs?: number
}

/**
 * One LAN vault found by scanning (mDNS `_naivault._tcp` announcements).
 * A server resolves once per network interface, so several addresses can
 * belong to the same vault; try them in order until one connects.
 */
export interface DiscoveredRemoteVault {
  addresses: string[]
  port: number
  /** Stable for one server run; use it to dedupe repeated scans. */
  instanceId: string
  authRequired: boolean
  /** Advertised computer name, e.g. `Ramas-MacBook`. */
  computerName: string
  /** Advertised vault file name, e.g. `archive.naivl`. */
  fileName?: string
  protocolVersion: number
}

export interface LockVaultServerRequest {
  sessionId: string
}

export interface UnlockVaultServerRequest {
  /** The locked hosted vault to unlock; defaults to the only locked one. */
  sessionId?: string
  password?: string
}
