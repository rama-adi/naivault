import { clearTabState, forgetVaultTabState } from '../stores/tab-state'

/**
 * Where the user was in each open vault, so switching back lands every tab on the same page
 * with its back and forward history. What each page showed there (scroll, selection) is tab
 * state, keyed by vault (see stores/tab-state). Everything here is renderer-memory only and
 * dropped when the vault closes.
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

/** A tab's history as locations (pathname + search), and which one it shows. */
export interface TabHistory {
  entries: string[]
  index: number
}

/** Per vault, per tab. */
const tabHistories = new Map<string, Map<string, TabHistory>>()

/**
 * Records a tab's history as the vault's, for when the vault is shown again. Entries outside
 * the shell (the splash, migration) are kept as their section instead.
 */
export function rememberVaultTab(sessionId: string, tabId: string, history: TabHistory): void {
  const entries = history.entries.map((entry) => rememberableLocation(entry) ?? sectionRoot(entry))
  if (entries.length === 0) return
  let tabs = tabHistories.get(sessionId)
  if (!tabs) {
    tabs = new Map()
    tabHistories.set(sessionId, tabs)
  }
  tabs.set(tabId, { entries, index: Math.min(Math.max(history.index, 0), entries.length - 1) })
}

export function recallVaultTab(sessionId: string, tabId: string): TabHistory | undefined {
  return tabHistories.get(sessionId)?.get(tabId)
}

/** Drops a closed tab from every vault's memory. */
export function forgetTabViews(tabId: string): void {
  for (const tabs of tabHistories.values()) tabs.delete(tabId)
}

/** The embedded NovelAI pages, which every vault shares. */
export function isNovelAiLocation(location: string): boolean {
  return NOVELAI_ROUTES.has(pathnameOf(location))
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

/** Drops everything remembered for a vault that closed. */
export function forgetVaultViews(sessionId: string): void {
  tabHistories.delete(sessionId)
  forgetVaultTabState(sessionId)
}

export function clearVaultViews(): void {
  tabHistories.clear()
  clearTabState()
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
