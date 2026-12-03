import type { VaultSession } from './vault'

export type RemoteAccess = 'none' | 'read' | 'write'

/**
 * How clients log in to a hosted vault (protocol v4): with the vault
 * password, with a pairing code (then a remembered device key), or openly.
 * Every mode encrypts the traffic; only `open` lets anyone on the network in.
 * Each vault of a host has its own.
 */
export type ServerAuthMode = 'password' | 'pairing' | 'open'

export interface ItemAccessRule {
  imageId: string
  access: RemoteAccess
}

/**
 * One hosted vault. Every vault the app hosts is served on the same port; clients
 * pick one by its mount id.
 */
export interface VaultServerInfo {
  state: 'stopped' | 'running'
  /** What clients address this vault by on the shared port; new each time it is served. */
  mountId?: string
  /** The app's server port, shared by every vault it hosts. */
  port?: number
  localAddress?: string
  networkAddresses: string[]
  /** Whether this vault is reachable from other devices on the LAN. */
  lanEnabled: boolean
  requiresPassword: boolean
  authMode: ServerAuthMode
  /** The exact name other devices see when they scan the local network (this computer). */
  discoverableAs?: string
  defaultAccess: RemoteAccess
  itemRules: ItemAccessRule[]
  protocolVersion: 4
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

/** Shares a hosted vault on the LAN, on the app's one server port. */
export interface StartVaultServerRequest {
  sessionId: string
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
  /** Which of the host's vaults (see {@link RemoteHostVault}). */
  vaultId: string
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
  vaultId: string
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
  vaultId: string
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

/** Lists the vaults a host shares, by its address. */
export interface ListRemoteVaultsRequest {
  host: string
}

/** One vault a host shares, as its server describes it before anyone logs in. */
export interface RemoteHostVault {
  /** Stable for the vault; connects and device keys are keyed by it. */
  vaultId: string
  fileName?: string
  authMode: ServerAuthMode
  /** Logs in with the vault password. */
  authRequired: boolean
  /** What a connected device may do. */
  mode: 'read' | 'write'
}

/**
 * A NaiVault host on the LAN and the vaults it shares. Found by scanning
 * (mDNS `_naivault._tcp` announcements, one per host) or by address. A host
 * answers on every network interface, so several addresses can belong to it;
 * try them in order until one connects.
 */
export interface RemoteHost {
  addresses: string[]
  /** Stable for one run of the host's server; use it to dedupe repeated scans. */
  instanceId: string
  /** The host's computer name, e.g. `Ramas-MacBook`. */
  computerName: string
  vaults: RemoteHostVault[]
}

export interface LockVaultServerRequest {
  sessionId: string
}

export interface UnlockVaultServerRequest {
  /** The locked hosted vault to unlock; defaults to the only locked one. */
  sessionId?: string
  password?: string
}
