import type { VaultSession } from '../../../shared'

/** Identity fields of an open vault; pure helpers here never read anything else. */
type VaultIdentity = Pick<
  VaultSession,
  | 'vaultPath'
  | 'source'
  | 'remoteHost'
  | 'remoteVaultId'
  | 'remoteAccess'
  | 'displayName'
  | 'remoteComputerName'
>

/** How many `--vault-accent-N` tokens `assets/main.css` defines. */
export const VAULT_ACCENT_COUNT = 8

/** The name a switcher shows: the vault's display name, its file name, or its server. */
export function vaultLabel(session: VaultIdentity): string {
  const displayName = session.displayName?.trim()
  if (displayName) return displayName
  if (isRemote(session)) return remoteHostLabel(session)
  return pathBasename(session.vaultPath) || session.vaultPath
}

/**
 * The line under a vault's label: the folder a local vault sits in, or `computer · host`
 * for a remote one, marked read-only when the server only grants read access.
 */
export function vaultSubtitle(session: VaultIdentity): string {
  if (!isRemote(session)) return pathBasename(parentPath(session.vaultPath)) || '/'
  const computerName = session.remoteComputerName?.trim()
  const parts = computerName ? [computerName, remoteHostLabel(session)] : [remoteHostLabel(session)]
  if (session.remoteAccess === 'read') parts.push('Read-only')
  return parts.join(' · ')
}

/**
 * Stable identity across reopen (session ids change every open): the normalized vault path
 * for a local vault; for a remote one its host's normalized endpoint and which of the host's
 * vaults it is.
 */
export function vaultKey(session: VaultIdentity): string {
  if (isRemote(session)) {
    return remoteVaultKey(session.remoteHost ?? session.vaultPath, session.remoteVaultId ?? '')
  }
  return `local:${normalizePath(session.vaultPath)}`
}

/** The {@link vaultKey} of vault `vaultId` on the host at `address`. */
export function remoteVaultKey(address: string, vaultId: string): string {
  return `remote:${normalizeEndpoint(address)}#${vaultId}`
}

/** 1-based index of the vault's accent token; the same vault always gets the same one. */
export function vaultAccentIndex(session: VaultIdentity): number {
  return (hashString(vaultKey(session)) % VAULT_ACCENT_COUNT) + 1
}

/** The vault's accent as a CSS color value, e.g. `var(--vault-accent-3)`. */
export function vaultAccent(session: VaultIdentity): string {
  return `var(--vault-accent-${vaultAccentIndex(session)})`
}

function isRemote(session: VaultIdentity): boolean {
  return session.source === 'remote'
}

/** `192.168.1.10:45823` for `http://192.168.1.10:45823`; https keeps its scheme visible. */
function remoteHostLabel(session: VaultIdentity): string {
  const endpoint = normalizeEndpoint(session.remoteHost ?? session.vaultPath)
  return endpoint.startsWith('http://') ? endpoint.slice('http://'.length) : endpoint
}

/** Mirrors main's `normalizeRemoteEndpoint`, without throwing on junk input. */
export function normalizeEndpoint(host: string): string {
  const trimmed = host.trim()
  if (!trimmed) return ''
  const withScheme = /^[a-z][a-z\d+.-]*:\/\//i.test(trimmed) ? trimmed : `http://${trimmed}`
  try {
    const url = new URL(withScheme)
    return `${url.protocol}//${url.host}`
  } catch {
    return trimmed.toLowerCase().replace(/\/+$/, '')
  }
}

function normalizePath(vaultPath: string): string {
  const unified = vaultPath
    .trim()
    .replaceAll('\\', '/')
    .replace(/\/{2,}/g, '/')
  return unified.length > 1 ? unified.replace(/\/+$/, '') : unified
}

function pathSegments(vaultPath: string): string[] {
  return normalizePath(vaultPath).split('/').filter(Boolean)
}

function pathBasename(vaultPath: string): string {
  return pathSegments(vaultPath).at(-1) ?? ''
}

function parentPath(vaultPath: string): string {
  return pathSegments(vaultPath).slice(0, -1).join('/')
}

/** FNV-1a: small, fast and well spread for short keys. */
function hashString(value: string): number {
  let hash = 0x811c9dc5
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index)
    hash = Math.imul(hash, 0x01000193)
  }
  return hash >>> 0
}
