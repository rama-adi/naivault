/**
 * Where the user was in each open vault, so switching back lands on the same page and scroll
 * position. Everything here is renderer-memory only and dropped when the vault closes.
 */

/** Routes that live in the shell; `/` (splash) and anything unknown are never remembered. */
const SECTION_ROOTS = new Set([
  '/items',
  '/uncategorized',
  '/tags',
  '/categories',
  '/bulk-ingest',
  '/settings',
  '/novelai',
  '/inspect'
])

/** The embedded NovelAI pages, one route per tool. */
const NOVELAI_ROUTES = new Set(['/novelai', '/inspect'])

const locations = new Map<string, string>()
const scrollOffsets = new Map<string, number>()
const SCROLL_MEMORY_LIMIT = 64

/** Records the current route (pathname + search) as the vault's last location. */
export function rememberVaultLocation(sessionId: string, location: string): void {
  const remembered = rememberableLocation(location)
  if (remembered) locations.set(sessionId, remembered)
}

export function recallVaultLocation(sessionId: string): string | undefined {
  return locations.get(sessionId)
}

/**
 * Where to go when the active vault changes while the user is at `current`: the incoming
 * vault's remembered page, or on a first visit the same section with vault-specific parts
 * (ids, search params) dropped. NovelAI's pages stay put: their webviews are shared by every
 * vault.
 */
export function locationForVaultSwitch(current: string, remembered: string | undefined): string {
  const pathname = pathnameOf(current)
  if (NOVELAI_ROUTES.has(pathname)) return current
  return remembered ?? sectionRoot(current)
}

/** The section a route belongs to, without anything that only makes sense in one vault. */
export function sectionRoot(location: string): string {
  const pathname = pathnameOf(location)
  // A category gallery is part of the Library section.
  if (pathname.startsWith('/categories/')) return '/items'
  return SECTION_ROOTS.has(pathname) ? pathname : '/items'
}

export function rememberGalleryScroll(sessionId: string, viewKey: string, offset: number): void {
  const key = scrollKey(sessionId, viewKey)
  scrollOffsets.delete(key)
  scrollOffsets.set(key, offset)
  if (scrollOffsets.size > SCROLL_MEMORY_LIMIT) {
    const oldest = scrollOffsets.keys().next().value
    if (oldest !== undefined) scrollOffsets.delete(oldest)
  }
}

export function recallGalleryScroll(sessionId: string, viewKey: string): number {
  return scrollOffsets.get(scrollKey(sessionId, viewKey)) ?? 0
}

/** Drops everything remembered for a vault that closed. */
export function forgetVaultViews(sessionId: string): void {
  locations.delete(sessionId)
  const prefix = scrollKey(sessionId, '')
  for (const key of Array.from(scrollOffsets.keys())) {
    if (key.startsWith(prefix)) scrollOffsets.delete(key)
  }
}

export function clearVaultViews(): void {
  locations.clear()
  scrollOffsets.clear()
}

function rememberableLocation(location: string): string | null {
  const pathname = pathnameOf(location)
  if (SECTION_ROOTS.has(pathname) || pathname.startsWith('/categories/')) return location
  return null
}

function pathnameOf(location: string): string {
  const index = location.indexOf('?')
  return (index < 0 ? location : location.slice(0, index)) || '/'
}

function scrollKey(sessionId: string, viewKey: string): string {
  return `${sessionId}\x01${viewKey}`
}
