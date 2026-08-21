/** A previously connected server. Passwords are deliberately never persisted. */
export interface RecentRemoteClient {
  host: string
  connectedAt: string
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
      .slice(0, RECENT_REMOTE_CLIENTS_LIMIT)
  } catch {
    return []
  }
}

export function rememberRecentRemoteClient(host: string): RecentRemoteClient[] {
  const normalizedHost = host.trim()
  if (!normalizedHost || !('window' in globalThis)) return loadRecentRemoteClients()

  const next: RecentRemoteClient[] = [
    { host: normalizedHost, connectedAt: new Date().toISOString() },
    ...loadRecentRemoteClients().filter((entry) => entry.host !== normalizedHost)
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
