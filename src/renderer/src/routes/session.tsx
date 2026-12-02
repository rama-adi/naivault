/* eslint-disable react-refresh/only-export-components */
import { Fragment, ReactNode, useEffect } from 'react'
import { flushSync } from 'react-dom'
import { Outlet } from 'react-router-dom'
import { toast } from 'sonner'
import { create } from 'zustand'
import type {
  Category,
  ConnectRemoteVaultRequest,
  CreateVaultRequest,
  OpenVaultRequest,
  OpenVaultsState,
  UnlockVaultServerRequest,
  VaultLockMode,
  VaultSession
} from '../../../shared'
import {
  errorMessage,
  naivaultErrorCode,
  normalizeVaultPath,
  vaultName,
  type CaughtError
} from '../lib/session-utils'
import { vaultLabel } from '../lib/vault-identity'
import { clearVaultViews, forgetVaultViews } from '../lib/vault-view-memory'
import { activateGallerySession, clearGalleryCache } from '../stores/gallery-cache'
import { getTabsState, resetTabs, retargetTabsForVault } from '../stores/tabs'
import { clearTagsCache } from '../stores/tags-cache'
import { rememberRecentRemoteClient } from '../stores/remote-clients'

export type SessionStatus = 'checking' | 'locked' | 'unlocked'

export interface CreateVaultFormState {
  vaultPath: string
  lockMode: VaultLockMode
  password: string
}

export interface OpenVaultFormState {
  vaultPath: string
  lockMode: VaultLockMode
  password: string
}

type CategoriesStatus = 'idle' | 'loading' | 'ready' | 'error'

interface CategoriesState {
  categories: Category[]
  categoriesStatus: CategoriesStatus
  categoriesError: string | null
}

interface SessionState extends CategoriesState {
  /** `checking` until the first open-vaults list arrives; `unlocked` iff a vault is active. */
  status: SessionStatus
  /** Every open vault, in the order they were opened, including locked hosted ones. */
  sessions: VaultSession[]
  activeSessionId: string | null
  /** The active vault. Everything vault-scoped in the UI reads this one. */
  session: VaultSession | null
}

interface SessionActions {
  createVault: (request: CreateVaultFormState) => Promise<VaultSession>
  openVault: (request: OpenVaultFormState) => Promise<VaultSession>
  connectRemote: (request: ConnectRemoteVaultRequest) => Promise<VaultSession>
  /** Unlocks this app's hosted vault (the only locked one, when there is exactly one). */
  unlockHosted: (password?: string) => Promise<VaultSession>
  migrateVaultSchema: (backcompatTarget: number | null) => Promise<void>
  /** Closes the active vault only; another open vault becomes active if there is one. */
  lockVault: () => Promise<void>
  /** "Lock this app" for the active hosted vault: its LAN server keeps serving. */
  lockServer: () => Promise<void>
  reloadCategories: () => Promise<void>
  restoreSession: (shouldApply?: () => boolean) => Promise<void>
}

export interface SessionContextValue extends SessionState, SessionActions {}

/** What the vault switcher and the open/connect dialogs drive. */
export interface OpenVaultsHandle {
  /** All open vaults, including locked hosted ones. */
  sessions: VaultSession[]
  activeSessionId: string | null
  activeSession: VaultSession | null
  /** Makes an open vault active and returns to where the user last was in it. */
  switchVault(sessionId: string): Promise<void>
  /** Closes ("locks") one vault; the others stay open. */
  closeVault(sessionId: string): Promise<void>
  closeAllVaults(): Promise<void>
  openVault(request: OpenVaultRequest): Promise<VaultSession>
  createVault(request: CreateVaultRequest): Promise<VaultSession>
  connectRemote(request: ConnectRemoteVaultRequest): Promise<VaultSession>
  unlockHosted(sessionId: string, password?: string): Promise<VaultSession>
}

const noCategories = (): CategoriesState => ({
  categories: [],
  categoriesStatus: 'idle',
  categoriesError: null
})

const initialSessionState = (): SessionState => ({
  status: 'checking',
  sessions: [],
  activeSessionId: null,
  session: null,
  ...noCategories()
})

const useSessionStore = create<SessionState>(() => initialSessionState())

/*
 * Main owns the open-vault list; the renderer mirrors it. `mainState` is the latest list main
 * reported (a broadcast, or a call's own answer when no broadcast came after the call was
 * made). The only local override is a switch still in flight, so rapid switching never
 * bounces back to an older vault while main catches up.
 */
let mainState: OpenVaultsState | null = null
/** Bumped by every broadcast; a call's answer only applies if none arrived since it started. */
let broadcastEpoch = 0
let pendingSwitch: { sessionId: string; token: number } | null = null
let switchToken = 0
/** Categories of open vaults that are not showing, restored instantly on switch-back. */
const parkedCategories = new Map<string, CategoriesState>()
let categoriesReloadTimer: ReturnType<typeof setTimeout> | undefined

function receiveBroadcast(state: OpenVaultsState): void {
  broadcastEpoch += 1
  mainState = state
  renderOpenVaults()
}

/** Applies a call's answer unless a newer broadcast already superseded it. */
function receiveAnswer(state: OpenVaultsState, epochAtCall: number): void {
  if (broadcastEpoch !== epochAtCall) return
  mainState = state
  renderOpenVaults()
}

async function resyncOpenVaults(
  epochAtCall: number,
  fallback: () => OpenVaultsState
): Promise<void> {
  if (broadcastEpoch !== epochAtCall) return
  try {
    receiveAnswer(await window.naivault.listOpenVaults(), epochAtCall)
  } catch {
    receiveAnswer(fallback(), epochAtCall)
  }
}

function knownState(): OpenVaultsState {
  return mainState ?? { sessions: [], activeSessionId: null }
}

function upsertSession(sessions: VaultSession[], session: VaultSession): VaultSession[] {
  return sessions.some((candidate) => candidate.id === session.id)
    ? sessions.map((candidate) => (candidate.id === session.id ? session : candidate))
    : [...sessions, session]
}

/** `state` without `sessionId`, with the most recent other unlocked vault active if it was. */
function withoutSession(state: OpenVaultsState, sessionId: string): OpenVaultsState {
  const sessions = state.sessions.filter((session) => session.id !== sessionId)
  if (state.activeSessionId !== sessionId)
    return { sessions, activeSessionId: state.activeSessionId }
  const next = sessions.findLast((session) => !session.locked)
  return { sessions, activeSessionId: next?.id ?? null }
}

function renderOpenVaults(): void {
  const state = knownState()
  let activeId = state.activeSessionId
  if (pendingSwitch) {
    const target = state.sessions.find((session) => session.id === pendingSwitch?.sessionId)
    if (target && !target.locked) activeId = target.id
    else pendingSwitch = null
  }
  applyOpenVaults(state.sessions, activeId)
}

/**
 * Diffs the open-vault list against what is showing: forgets closed (and app-locked) vaults,
 * parks the outgoing vault's gallery and categories and restores the incoming one's, and
 * moves every tab to where the user last was in the incoming vault, all in one render.
 */
function applyOpenVaults(incoming: VaultSession[], requestedActiveId: string | null): void {
  const current = useSessionStore.getState()
  const sessions = incoming.map((session) => reuseSession(current.sessions, session))
  const usableIds = new Set(sessions.filter((session) => !session.locked).map(({ id }) => id))
  const active = sessions.find((session) => session.id === requestedActiveId && !session.locked)
  const activeId = active?.id ?? null
  const previousActiveId = current.activeSessionId
  const switching = previousActiveId !== activeId

  for (const previous of current.sessions) {
    if (!usableIds.has(previous.id)) forgetVault(previous.id)
  }

  let categories: CategoriesState = pickCategories(current)
  if (!active) {
    // The last usable vault closed: nothing vault-scoped survives, as before multi-vault.
    clearGalleryCache()
    clearTagsCache()
    parkedCategories.clear()
    clearVaultViews()
    resetTabs()
    categories = noCategories()
  } else if (switching) {
    if (previousActiveId && usableIds.has(previousActiveId)) {
      parkedCategories.set(previousActiveId, pickCategories(current))
    }
    activateGallerySession(activeId)
    categories = parkedCategories.get(active.id) ?? noCategories()
    parkedCategories.delete(active.id)
  }

  const commit = (): void => {
    useSessionStore.setState({
      status: active ? 'unlocked' : 'locked',
      sessions,
      activeSessionId: activeId,
      session: active ?? null,
      ...categories
    })
  }

  if (switching && previousActiveId && activeId && getTabsState().tabs.length > 0) {
    // One synchronous render for both, so the incoming vault never paints on the outgoing
    // vault's routes (a category id from the other vault, say).
    flushSync(() => {
      // A vault that closed is already forgotten; only a parked one keeps its tabs' pages.
      retargetTabsForVault(usableIds.has(previousActiveId) ? previousActiveId : null, activeId)
      commit()
    })
  } else {
    commit()
  }

  if (active && switching) {
    if (active.source !== 'remote') rememberRecentVault(active.vaultPath, active.lockMode)
    scheduleCategoriesReload()
  }
}

function reuseSession(previous: VaultSession[], next: VaultSession): VaultSession {
  const existing = previous.find((session) => session.id === next.id)
  if (!existing) return next
  const keys = new Set([...Object.keys(existing), ...Object.keys(next)])
  for (const key of keys) {
    // SAFETY: both objects are VaultSessions and `key` came from one of them.
    const field = key as keyof VaultSession
    if (existing[field] !== next[field]) return next
  }
  return existing
}

function pickCategories(state: CategoriesState): CategoriesState {
  return {
    categories: state.categories,
    categoriesStatus: state.categoriesStatus,
    categoriesError: state.categoriesError
  }
}

function forgetVault(sessionId: string): void {
  clearGalleryCache(sessionId)
  clearTagsCache(sessionId)
  parkedCategories.delete(sessionId)
  forgetVaultViews(sessionId)
}

/** Revalidates the active vault's categories after a switch; the restored list stays up. */
function scheduleCategoriesReload(): void {
  clearTimeout(categoriesReloadTimer)
  categoriesReloadTimer = setTimeout(() => {
    categoriesReloadTimer = undefined
    void reloadCategories()
  }, 0)
}

function activeId(): string | null {
  return useSessionStore.getState().activeSessionId
}

async function openVaultRequest(request: OpenVaultRequest): Promise<VaultSession> {
  const epoch = broadcastEpoch
  const opened = await window.naivault.openVault(request)
  applyOpened(opened, request.activate, epoch)
  if (opened.source !== 'remote') rememberRecentVault(opened.vaultPath, opened.lockMode)
  return opened
}

async function createVaultRequest(request: CreateVaultRequest): Promise<VaultSession> {
  const epoch = broadcastEpoch
  const created = await window.naivault.createVault(request)
  applyOpened(created, request.activate, epoch)
  rememberRecentVault(created.vaultPath, created.lockMode)
  return created
}

async function connectRemoteRequest(request: ConnectRemoteVaultRequest): Promise<VaultSession> {
  const epoch = broadcastEpoch
  const payload: ConnectRemoteVaultRequest = {
    host: request.host.trim(),
    vaultId: request.vaultId,
    password: request.password || undefined
  }
  if (request.pairingCode) payload.pairingCode = request.pairingCode
  if (request.activate !== undefined) payload.activate = request.activate
  if (request.displayName) payload.displayName = request.displayName
  if (request.computerName) payload.computerName = request.computerName
  const connected = await window.naivault.connectRemoteVault(payload)
  applyOpened(connected, request.activate, epoch)
  // Recents are hosts; reopening one lists every vault it shares.
  rememberRecentRemoteClient(connected.remoteHost ?? request.host, {
    computerName: connected.remoteComputerName ?? request.computerName
  })
  return connected
}

async function unlockHostedRequest(sessionId?: string, password?: string): Promise<VaultSession> {
  const epoch = broadcastEpoch
  const request: UnlockVaultServerRequest = { password: password || undefined }
  if (sessionId) request.sessionId = sessionId
  const unlocked = await window.naivault.unlockVaultServer(request)
  applyOpened(unlocked, true, epoch)
  return unlocked
}

/** Mirrors an open/create/connect/unlock answer: main adds the vault and, by default, activates it. */
function applyOpened(session: VaultSession, activate: boolean | undefined, epoch: number): void {
  const state = knownState()
  const unlocked = session.locked ? { ...session, locked: false } : session
  receiveAnswer(
    {
      sessions: upsertSession(state.sessions, unlocked),
      activeSessionId: activate === false ? state.activeSessionId : session.id
    },
    epoch
  )
}

async function switchVault(sessionId: string): Promise<void> {
  if (activeId() === sessionId && !pendingSwitch) return
  const token = ++switchToken
  pendingSwitch = { sessionId, token }
  // Show the vault now (from its parked snapshot); main confirms in the background.
  renderOpenVaults()
  const epoch = broadcastEpoch
  try {
    const answer = await window.naivault.setActiveVault({ sessionId })
    if (pendingSwitch?.token === token) pendingSwitch = null
    if (broadcastEpoch === epoch) mainState = answer
    renderOpenVaults()
  } catch (error) {
    if (pendingSwitch?.token === token) pendingSwitch = null
    renderOpenVaults()
    void resyncOpenVaults(broadcastEpoch, knownState)
    throw error
  }
}

async function closeVaultById(sessionId: string): Promise<void> {
  const epoch = broadcastEpoch
  try {
    // Main resolves once the vault is removed. `closed_session` means it was not open any more
    // (another window closed it), which is the outcome the caller asked for.
    await window.naivault.closeVault({ sessionId })
  } catch (error) {
    // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
    if (naivaultErrorCode(error as CaughtError) !== 'closed_session') {
      // The call itself failed (the bridge, not main's close): leave the UI on the vault and
      // let the caller show the error; main's next broadcast corrects anything stale.
      throw error
    }
  }
  await resyncOpenVaults(epoch, () => withoutSession(knownState(), sessionId))
}

async function closeAllVaultsRequest(): Promise<void> {
  const epoch = broadcastEpoch
  await window.naivault.closeAllVaults()
  await resyncOpenVaults(epoch, () => ({ sessions: [], activeSessionId: null }))
}

async function lockVault(): Promise<void> {
  const sessionId = activeId()
  if (!sessionId) {
    await window.naivault.closeVault()
    receiveAnswer({ sessions: [], activeSessionId: null }, broadcastEpoch)
    return
  }
  await closeVaultById(sessionId)
}

async function lockServer(): Promise<void> {
  const sessionId = activeId()
  if (!sessionId) return
  const epoch = broadcastEpoch
  await window.naivault.lockVaultServer({ sessionId })
  await resyncOpenVaults(epoch, () => {
    const state = knownState()
    const rest = withoutSession(state, sessionId)
    const locked = state.sessions.find((session) => session.id === sessionId)
    return {
      sessions: locked ? [...rest.sessions, { ...locked, locked: true }] : rest.sessions,
      activeSessionId: rest.activeSessionId
    }
  })
}

async function migrateVaultSchema(backcompatTarget: number | null): Promise<void> {
  const { session } = useSessionStore.getState()
  if (!session) return
  const response = await window.naivault.migrateVaultSchema({
    sessionId: session.id,
    backcompatTarget
  })
  const state = knownState()
  const migrated = state.sessions.find((candidate) => candidate.id === session.id)
  if (!migrated) return
  const upgradedPath = response.vaultPath
  mainState = {
    ...state,
    sessions: upsertSession(state.sessions, {
      ...migrated,
      schemaVersion: response.schemaVersion,
      backcompatTarget: response.backcompatTarget,
      needsMigration: false,
      upgradeTargetPath: undefined,
      ...(upgradedPath ? { vaultPath: upgradedPath, displayName: vaultName(upgradedPath) } : {})
    })
  }
  renderOpenVaults()
  if (upgradedPath) replaceRecentVault(migrated.vaultPath, upgradedPath, migrated.lockMode)
}

async function reloadCategories(): Promise<void> {
  const { session } = useSessionStore.getState()
  if (!session) {
    useSessionStore.setState({ categories: [], categoriesStatus: 'idle' })
    return
  }

  useSessionStore.setState({ categoriesStatus: 'loading', categoriesError: null })
  try {
    const nextCategories = await window.naivault.loadCategories(session.id)
    if (activeId() !== session.id) {
      // The user switched away meanwhile; keep the answer for when they come back.
      if (parkedCategories.has(session.id)) {
        parkedCategories.set(session.id, {
          categories: nextCategories,
          categoriesStatus: 'ready',
          categoriesError: null
        })
      }
      return
    }
    useSessionStore.setState({ categories: nextCategories, categoriesStatus: 'ready' })
  } catch (error) {
    if (activeId() !== session.id) return
    // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
    const message = errorMessage(error as CaughtError)
    // A failed background reload keeps the last good list instead of blanking the sidebar.
    if (useSessionStore.getState().categories.length > 0) {
      useSessionStore.setState({ categoriesStatus: 'ready', categoriesError: message })
      return
    }
    useSessionStore.setState({
      categories: [],
      categoriesStatus: 'error',
      categoriesError: message
    })
  }
}

async function restoreSession(shouldApply?: () => boolean): Promise<void> {
  useSessionStore.setState({ status: 'checking' })
  const epoch = broadcastEpoch
  try {
    const state = await window.naivault.listOpenVaults()
    if (shouldApply && !shouldApply()) return
    receiveAnswer(state, epoch)
  } catch {
    if (shouldApply && !shouldApply()) return
    receiveAnswer({ sessions: [], activeSessionId: null }, epoch)
  }
  // A broadcast during the call already rendered; make sure boot never stays on `checking`.
  if (useSessionStore.getState().status === 'checking') renderOpenVaults()
}

/** A vault's engine died without the user closing it. Other vaults stay open. */
function handleSessionLost(sessionId: string): void {
  const { sessions, activeSessionId } = useSessionStore.getState()
  const lost = sessions.find((session) => session.id === sessionId)
  if (!lost) return
  const othersOpen = sessions.some((session) => session.id !== sessionId && !session.locked)
  if (othersOpen) {
    toast.error(`${vaultLabel(lost)} stopped unexpectedly, so it was closed.`, {
      description: 'Reopen it to continue. Changes that finished saving are kept.'
    })
  } else {
    toast.error('The vault engine stopped unexpectedly, so the vault was closed.', {
      description: 'Reopen it to continue. Changes that finished saving are kept.'
    })
  }

  const epoch = broadcastEpoch
  // Losing a background vault (or the only one) is safe to mirror now. Losing the active one
  // while others are open waits for main to say which vault it activated instead.
  if (activeSessionId !== sessionId || !othersOpen) {
    const state = knownState()
    mainState = {
      sessions: state.sessions.filter((session) => session.id !== sessionId),
      activeSessionId: state.activeSessionId === sessionId ? null : state.activeSessionId
    }
    renderOpenVaults()
  }
  void resyncOpenVaults(epoch, () => withoutSession(knownState(), sessionId))
}

function resetSessionStore(): void {
  mainState = null
  pendingSwitch = null
  clearTimeout(categoriesReloadTimer)
  parkedCategories.clear()
  clearVaultViews()
  resetTabs()
  useSessionStore.setState(initialSessionState())
}

const sessionActions: SessionActions = {
  async createVault(request) {
    return createVaultRequest({
      vaultPath: normalizeVaultPath(request.vaultPath),
      lockMode: request.lockMode,
      password: request.lockMode === 'password' ? request.password : undefined
    })
  },
  async openVault(request) {
    return openVaultRequest({
      vaultPath: normalizeVaultPath(request.vaultPath),
      password: request.lockMode === 'password' ? request.password : undefined
    })
  },
  connectRemote: connectRemoteRequest,
  async unlockHosted(password) {
    const locked = useSessionStore.getState().sessions.filter((session) => session.locked)
    return unlockHostedRequest(locked.length === 1 ? locked[0].id : undefined, password)
  },
  migrateVaultSchema,
  lockVault,
  lockServer,
  reloadCategories,
  restoreSession
}

const openVaultsActions: Omit<OpenVaultsHandle, 'sessions' | 'activeSessionId' | 'activeSession'> =
  {
    switchVault,
    closeVault: closeVaultById,
    closeAllVaults: closeAllVaultsRequest,
    openVault: openVaultRequest,
    createVault: createVaultRequest,
    connectRemote: connectRemoteRequest,
    unlockHosted: unlockHostedRequest
  }

export function SessionProvider({ children }: { children: ReactNode }): React.JSX.Element {
  useEffect(() => {
    const api = window.naivault
    const unsubscribers: Array<() => void> = []
    if (api?.onOpenVaultsChanged instanceof Function) {
      unsubscribers.push(api.onOpenVaultsChanged(receiveBroadcast))
    }
    if (api?.onSessionLost instanceof Function) {
      unsubscribers.push(api.onSessionLost(({ sessionId }) => handleSessionLost(sessionId)))
    }

    let cancelled = false
    void restoreSession(() => !cancelled)

    return () => {
      cancelled = true
      for (const unsubscribe of unsubscribers) unsubscribe()
      resetSessionStore()
    }
  }, [])

  return <>{children}</>
}

/**
 * Remounts vault-scoped pages when the active vault changes, so no page carries one vault's
 * local state (selection, a running rebuild's progress, a loaded config) into another. The
 * shell around it, and the warm NovelAI webviews in it, stay mounted.
 */
export function VaultScopedOutlet(): React.JSX.Element {
  const activeSessionId = useSessionStore((state) => state.activeSessionId)
  return (
    <Fragment key={activeSessionId ?? 'none'}>
      <Outlet />
    </Fragment>
  )
}

export function useActiveSessionId(): string | null {
  return useSessionStore((state) => state.activeSessionId)
}

export function useVaultSession(): SessionContextValue {
  return {
    status: useSessionStore((state) => state.status),
    sessions: useSessionStore((state) => state.sessions),
    activeSessionId: useSessionStore((state) => state.activeSessionId),
    session: useSessionStore((state) => state.session),
    categories: useSessionStore((state) => state.categories),
    categoriesStatus: useSessionStore((state) => state.categoriesStatus),
    categoriesError: useSessionStore((state) => state.categoriesError),
    ...sessionActions
  }
}

/** Every open vault and the actions a vault switcher needs. */
export function useOpenVaults(): OpenVaultsHandle {
  return {
    sessions: useSessionStore((state) => state.sessions),
    activeSessionId: useSessionStore((state) => state.activeSessionId),
    activeSession: useSessionStore((state) => state.session),
    ...openVaultsActions
  }
}

export interface RecentVault {
  vaultPath: string
  lockMode: VaultLockMode
  openedAt: string
}

const RECENT_VAULTS_KEY = 'naivault.recentVaults'
const RECENT_VAULTS_LIMIT = 5

function rememberRecentVault(vaultPath: string, lockMode: VaultLockMode): void {
  if (!('window' in globalThis)) return
  try {
    const existing = loadRecentVaults()
    const next: RecentVault[] = [
      { vaultPath, lockMode, openedAt: new Date().toISOString() },
      ...existing.filter((entry) => entry.vaultPath !== vaultPath)
    ].slice(0, RECENT_VAULTS_LIMIT)
    window.localStorage.setItem(RECENT_VAULTS_KEY, JSON.stringify(next))
  } catch {
    // ignore storage errors
  }
}

/** A legacy vault was upgraded: its recent entry now points at the `.nvlhd`, in place. */
function replaceRecentVault(oldPath: string, newPath: string, lockMode: VaultLockMode): void {
  if (!('window' in globalThis)) return
  const existing = loadRecentVaults()
  const index = existing.findIndex((entry) => entry.vaultPath === oldPath)
  if (index === -1) {
    rememberRecentVault(newPath, lockMode)
    return
  }
  const next: RecentVault[] = []
  for (const [at, entry] of existing.entries()) {
    if (at === index) next.push({ ...entry, vaultPath: newPath })
    else if (entry.vaultPath !== newPath) next.push(entry)
  }
  persistRecentVaults(next)
}

export function loadRecentVaults(): RecentVault[] {
  if (!('window' in globalThis)) return []
  try {
    const raw = window.localStorage.getItem(RECENT_VAULTS_KEY)
    if (!raw) return []
    const parsed: unknown = JSON.parse(raw)
    if (!Array.isArray(parsed)) return []
    return parsed.filter((entry): entry is RecentVault => {
      if (!(entry instanceof Object)) return false
      if (!('vaultPath' in entry) || !('lockMode' in entry)) return false
      // Identity under string coercion accepts exactly the primitive text values JSON.parse can
      // produce, so a corrupted entry with a non-string vaultPath is still dropped.
      return (
        entry.vaultPath === String(entry.vaultPath) &&
        (entry.lockMode === 'open' || entry.lockMode === 'password')
      )
    })
  } catch {
    return []
  }
}

export function clearRecentVaults(): void {
  if (!('window' in globalThis)) return
  try {
    window.localStorage.removeItem(RECENT_VAULTS_KEY)
  } catch {
    // ignore storage errors
  }
}

export function persistRecentVaults(entries: RecentVault[]): void {
  if (!('window' in globalThis)) return
  try {
    if (entries.length === 0) {
      window.localStorage.removeItem(RECENT_VAULTS_KEY)
    } else {
      window.localStorage.setItem(RECENT_VAULTS_KEY, JSON.stringify(entries))
    }
  } catch {
    // ignore storage errors
  }
}
