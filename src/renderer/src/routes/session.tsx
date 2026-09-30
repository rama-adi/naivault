/* eslint-disable react-refresh/only-export-components */
import { ReactNode, useEffect } from 'react'
import { toast } from 'sonner'
import { create } from 'zustand'
import type {
  Category,
  ConnectRemoteVaultRequest,
  VaultLockMode,
  VaultSession
} from '../../../shared'
import { errorMessage, normalizeVaultPath, type CaughtError } from '../lib/session-utils'
import { clearGalleryCache } from '../stores/gallery-cache'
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

interface SessionState {
  status: SessionStatus
  session: VaultSession | null
  categories: Category[]
  categoriesStatus: 'idle' | 'loading' | 'ready' | 'error'
  categoriesError: string | null
}

interface SessionActions {
  createVault: (request: CreateVaultFormState) => Promise<VaultSession>
  openVault: (request: OpenVaultFormState) => Promise<VaultSession>
  connectRemote: (request: ConnectRemoteVaultRequest) => Promise<VaultSession>
  unlockHosted: (password?: string) => Promise<VaultSession>
  migrateVaultSchema: (backcompatTarget: number | null) => Promise<void>
  lockVault: () => Promise<void>
  lockServer: () => Promise<void>
  reloadCategories: () => Promise<void>
  restoreSession: (shouldApply?: () => boolean) => Promise<void>
  resetSessionStore: () => void
  /** The main process reported the open vault died (engine crash); drop to the splash. */
  handleSessionLost: (sessionId: string) => void
}

interface SessionStore extends SessionState, SessionActions {}

export interface SessionContextValue
  extends SessionState, Omit<SessionActions, 'resetSessionStore' | 'handleSessionLost'> {}

const initialSessionState = (): SessionState => ({
  status: 'checking',
  session: null,
  categories: [],
  categoriesStatus: 'idle',
  categoriesError: null
})

const useSessionStore = create<SessionStore>((set, get) => {
  const clearSensitiveState = (): void => {
    clearGalleryCache()
    clearTagsCache()
    set({
      session: null,
      categories: [],
      categoriesStatus: 'idle',
      categoriesError: null
    })
  }

  const activateSession = (nextSession: VaultSession): void => {
    const currentSessionId = get().session?.id
    clearGalleryCache()
    if (currentSessionId !== nextSession.id) clearTagsCache()
    set({
      session: nextSession,
      status: 'unlocked',
      categories: currentSessionId === nextSession.id ? get().categories : [],
      categoriesStatus: currentSessionId === nextSession.id ? get().categoriesStatus : 'idle',
      categoriesError: currentSessionId === nextSession.id ? get().categoriesError : null
    })
    if (nextSession.source !== 'remote')
      rememberRecentVault(nextSession.vaultPath, nextSession.lockMode)
  }

  return {
    ...initialSessionState(),
    async restoreSession(shouldApply): Promise<void> {
      set({ status: 'checking' })
      try {
        const restoredSession = await window.naivault.getSession()
        if (shouldApply && !shouldApply()) return
        if (restoredSession) {
          activateSession(restoredSession)
        } else {
          clearSensitiveState()
          set({ status: 'locked' })
        }
      } catch {
        if (shouldApply && !shouldApply()) return
        clearSensitiveState()
        set({ status: 'locked' })
      }
    },
    async createVault(request): Promise<VaultSession> {
      const nextSession = await window.naivault.createVault({
        vaultPath: normalizeVaultPath(request.vaultPath),
        lockMode: request.lockMode,
        password: request.lockMode === 'password' ? request.password : undefined
      })
      activateSession(nextSession)
      return nextSession
    },
    async openVault(request): Promise<VaultSession> {
      const nextSession = await window.naivault.openVault({
        vaultPath: normalizeVaultPath(request.vaultPath),
        password: request.lockMode === 'password' ? request.password : undefined
      })
      activateSession(nextSession)
      return nextSession
    },
    async connectRemote(request): Promise<VaultSession> {
      const nextSession = await window.naivault.connectRemoteVault({
        host: request.host.trim(),
        password: request.password || undefined
      })
      activateSession(nextSession)
      if (nextSession.remoteHost) rememberRecentRemoteClient(nextSession.remoteHost)
      else rememberRecentRemoteClient(request.host)
      return nextSession
    },
    async unlockHosted(password): Promise<VaultSession> {
      const nextSession = await window.naivault.unlockVaultServer({
        password: password || undefined
      })
      activateSession(nextSession)
      return nextSession
    },
    async migrateVaultSchema(backcompatTarget): Promise<void> {
      const { session } = get()
      if (!session) return
      const response = await window.naivault.migrateVaultSchema({
        sessionId: session.id,
        backcompatTarget
      })
      set((current) => ({
        session: current.session
          ? {
              ...current.session,
              schemaVersion: response.schemaVersion,
              backcompatTarget: response.backcompatTarget,
              needsMigration: false
            }
          : current.session
      }))
    },
    async lockVault(): Promise<void> {
      const currentSessionId = get().session?.id
      // Close first: if it fails the vault is still open in main, so the UI must stay
      // unlocked and the lock dialog must be able to show the error.
      await window.naivault.closeVault(
        currentSessionId ? { sessionId: currentSessionId } : undefined
      )
      clearSensitiveState()
      set({ status: 'locked' })
    },
    async lockServer(): Promise<void> {
      const currentSessionId = get().session?.id
      if (!currentSessionId) return
      await window.naivault.lockVaultServer({ sessionId: currentSessionId })
      clearSensitiveState()
      set({ status: 'locked' })
    },
    async reloadCategories(): Promise<void> {
      const { session } = get()
      if (!session) {
        set({ categories: [], categoriesStatus: 'idle' })
        return
      }

      set({ categoriesStatus: 'loading', categoriesError: null })
      try {
        const nextCategories = await window.naivault.loadCategories(session.id)
        if (get().session?.id !== session.id) return
        set({ categories: nextCategories, categoriesStatus: 'ready' })
      } catch (error) {
        if (get().session?.id !== session.id) return
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        const message = errorMessage(error as CaughtError)
        // A failed background reload keeps the last good list instead of blanking the sidebar.
        if (get().categories.length > 0) {
          set({ categoriesStatus: 'ready', categoriesError: message })
          return
        }
        set({ categories: [], categoriesStatus: 'error', categoriesError: message })
      }
    },
    resetSessionStore(): void {
      set(initialSessionState())
    },
    handleSessionLost(sessionId): void {
      if (get().session?.id !== sessionId) return
      clearSensitiveState()
      set({ status: 'locked' })
      toast.error('The vault engine stopped unexpectedly, so the vault was closed.', {
        description: 'Reopen it to continue. Changes that finished saving are kept.'
      })
    }
  }
})

export function SessionProvider({ children }: { children: ReactNode }): React.JSX.Element {
  const status = useSessionStore((state) => state.status)
  const session = useSessionStore((state) => state.session)
  const restoreSession = useSessionStore((state) => state.restoreSession)
  const reloadCategories = useSessionStore((state) => state.reloadCategories)

  useEffect(() => {
    const subscribe = window.naivault?.onSessionLost
    if (!(subscribe instanceof Function)) return undefined
    return subscribe(({ sessionId }) => useSessionStore.getState().handleSessionLost(sessionId))
  }, [])

  useEffect(() => {
    let cancelled = false

    async function restoreInitialSession(): Promise<void> {
      await restoreSession(() => !cancelled)
    }

    void restoreInitialSession()

    return () => {
      cancelled = true
      useSessionStore.getState().resetSessionStore()
    }
  }, [restoreSession])

  useEffect(() => {
    if (status === 'unlocked' && session) {
      const timeoutId = window.setTimeout(() => {
        void reloadCategories()
      }, 0)
      return () => window.clearTimeout(timeoutId)
    }
    return undefined
  }, [reloadCategories, session, status])

  return <>{children}</>
}

export function useVaultSession(): SessionContextValue {
  return {
    status: useSessionStore((state) => state.status),
    session: useSessionStore((state) => state.session),
    categories: useSessionStore((state) => state.categories),
    categoriesStatus: useSessionStore((state) => state.categoriesStatus),
    categoriesError: useSessionStore((state) => state.categoriesError),
    createVault: useSessionStore((state) => state.createVault),
    openVault: useSessionStore((state) => state.openVault),
    connectRemote: useSessionStore((state) => state.connectRemote),
    unlockHosted: useSessionStore((state) => state.unlockHosted),
    migrateVaultSchema: useSessionStore((state) => state.migrateVaultSchema),
    lockVault: useSessionStore((state) => state.lockVault),
    lockServer: useSessionStore((state) => state.lockServer),
    reloadCategories: useSessionStore((state) => state.reloadCategories),
    restoreSession: useSessionStore((state) => state.restoreSession)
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
