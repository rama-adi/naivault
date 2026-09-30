/** A previously connected server. Passwords are deliberately never persisted. */
export interface RecentRemoteClient {
  host: string
  connectedAt: string
  /** The server's vault name when it was last connected (entries from older builds lack it). */
  displayName?: string
  /** The server's computer name when it was last connected. */
  computerName?: string
}

/** Labels to keep with a recent server, from the session or the LAN scan that found it. */
export interface RecentRemoteClientLabels {
  displayName?: string
  computerName?: string
}

const RECENT_REMOTE_CLIENTS_KEY = 'naivault.recentRemoteClients'
const RECENT_REMOTE_CLIENTS_LIMIT = 5

export function loadRecentRemoteClients(): RecentRemoteClient[] {
  if (!('window' in globalThis)) return []
  try {
    const raw = window.localStorage.getItem(RECENT_REMOTE_CLIENTS_KEY)
    if (!raw) return []
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return parsed
      .filter((entry): entry is RecentRemoteClient => {
        if (!(entry instanceof Object)) return false
        if (!('host' in entry) || !('connectedAt' in entry)) return false
        // Identity under string coercion accepts exactly the primitive text values JSON.parse can
        // produce, so a corrupted entry with a non-string host or connectedAt is still dropped.
        return entry.host === String(entry.host) && entry.connectedAt === String(entry.connectedAt)
      })
      .map(withValidLabels)
      .slice(0, RECENT_REMOTE_CLIENTS_LIMIT)
  } catch {
    return []
  }
}

export function rememberRecentRemoteClient(
  host: string,
  labels: RecentRemoteClientLabels = {}
): RecentRemoteClient[] {
  const normalizedHost = host.trim()
  if (!normalizedHost || !('window' in globalThis)) return loadRecentRemoteClients()

  const existing = loadRecentRemoteClients()
  const previous = existing.find((entry) => entry.host === normalizedHost)
  const entry: RecentRemoteClient = { host: normalizedHost, connectedAt: new Date().toISOString() }
  // A reconnect that reports no label keeps the one remembered from last time.
  const displayName = labels.displayName?.trim() || previous?.displayName
  const computerName = labels.computerName?.trim() || previous?.computerName
  if (displayName) entry.displayName = displayName
  if (computerName) entry.computerName = computerName
  const next: RecentRemoteClient[] = [
    entry,
    ...existing.filter((candidate) => candidate.host !== normalizedHost)
  ].slice(0, RECENT_REMOTE_CLIENTS_LIMIT)

  try {
    window.localStorage.setItem(RECENT_REMOTE_CLIENTS_KEY, JSON.stringify(next))
  } catch {
    // Ignore storage errors; connecting should still work in private browsing contexts.
  }
  return next
}

export function clearRecentRemoteClients(): void {
  try {
    window.localStorage.removeItem(RECENT_REMOTE_CLIENTS_KEY)
  } catch {
    // Ignore storage errors.
  }
}

/** Keeps a stored label only when it is text; older or corrupted entries simply lack it. */
function withValidLabels(entry: RecentRemoteClient): RecentRemoteClient {
  const valid: RecentRemoteClient = { host: entry.host, connectedAt: entry.connectedAt }
  if (entry.displayName === String(entry.displayName)) valid.displayName = entry.displayName
  if (entry.computerName === String(entry.computerName)) valid.computerName = entry.computerName
  return valid
}
