/* eslint-disable react-refresh/only-export-components */
import {
  createContext,
  ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState
} from 'react'
import type { Category, VaultLockMode, VaultSession } from '../../../shared'
import { errorMessage, normalizeVaultPath } from '../lib/session-utils'
import { clearGalleryCache } from '../stores/gallery-cache'
import { clearTagsCache, ensureTagsCache } from '../stores/tags-cache'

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

interface SessionContextValue {
  status: SessionStatus
  session: VaultSession | null
  categories: Category[]
  categoriesStatus: 'idle' | 'loading' | 'ready' | 'error'
  categoriesError: string | null
  createVault: (request: CreateVaultFormState) => Promise<VaultSession>
  openVault: (request: OpenVaultFormState) => Promise<VaultSession>
  migrateVaultSchema: (backcompatTarget: number | null) => Promise<void>
  lockVault: () => Promise<void>
  reloadCategories: () => Promise<void>
}

const SessionContext = createContext<SessionContextValue | null>(null)

export function SessionProvider({ children }: { children: ReactNode }): React.JSX.Element {
  const [status, setStatus] = useState<SessionStatus>('checking')
  const [session, setSession] = useState<VaultSession | null>(null)
  const [categories, setCategories] = useState<Category[]>([])
  const [categoriesStatus, setCategoriesStatus] =
    useState<SessionContextValue['categoriesStatus']>('idle')
  const [categoriesError, setCategoriesError] = useState<string | null>(null)

  const clearSensitiveState = useCallback((): void => {
    clearGalleryCache()
    clearTagsCache()
    setSession(null)
    setCategories([])
    setCategoriesStatus('idle')
    setCategoriesError(null)
  }, [])

  const activateSession = useCallback((nextSession: VaultSession): void => {
    clearGalleryCache()
    setSession(nextSession)
    setStatus('unlocked')
    rememberRecentVault(nextSession.vaultPath, nextSession.lockMode)
    void ensureTagsCache(nextSession.id)
  }, [])

  const reloadCategories = useCallback(async (): Promise<void> => {
    if (!session) {
      setCategories([])
      setCategoriesStatus('idle')
      return
    }

    setCategoriesStatus('loading')
    setCategoriesError(null)
    try {
      const nextCategories = await window.naivault.loadCategories(session.id)
      setCategories(nextCategories)
      setCategoriesStatus('ready')
    } catch (error) {
      setCategories([])
      setCategoriesStatus('error')
      setCategoriesError(errorMessage(error))
    }
  }, [session])

  useEffect(() => {
    let cancelled = false

    async function restoreSession(): Promise<void> {
      setStatus('checking')
      try {
        const restoredSession = await window.naivault.getSession()
        if (cancelled) return
        if (restoredSession) {
          activateSession(restoredSession)
        } else {
          clearSensitiveState()
          setStatus('locked')
        }
      } catch {
        if (cancelled) return
        clearSensitiveState()
        setStatus('locked')
      }
    }

    void restoreSession()

    return () => {
      cancelled = true
    }
  }, [activateSession, clearSensitiveState])

  useEffect(() => {
    if (status === 'unlocked' && session) {
      const timeoutId = window.setTimeout(() => {
        void reloadCategories()
      }, 0)
      return () => window.clearTimeout(timeoutId)
    }
    return undefined
  }, [reloadCategories, session, status])

  const createVault = useCallback(
    async (request: CreateVaultFormState): Promise<VaultSession> => {
      const nextSession = await window.naivault.createVault({
        vaultPath: normalizeVaultPath(request.vaultPath),
        lockMode: request.lockMode,
        password: request.lockMode === 'password' ? request.password : undefined
      })
      activateSession(nextSession)
      return nextSession
    },
    [activateSession]
  )

  const openVault = useCallback(
    async (request: OpenVaultFormState): Promise<VaultSession> => {
      const nextSession = await window.naivault.openVault({
        vaultPath: normalizeVaultPath(request.vaultPath),
        password: request.lockMode === 'password' ? request.password : undefined
      })
      activateSession(nextSession)
      return nextSession
    },
    [activateSession]
  )

  const lockVault = useCallback(async (): Promise<void> => {
    const currentSessionId = session?.id
    clearSensitiveState()
    setStatus('locked')
    await window.naivault.closeVault(currentSessionId ? { sessionId: currentSessionId } : undefined)
  }, [clearSensitiveState, session])

  const migrateVaultSchema = useCallback(
    async (backcompatTarget: number | null): Promise<void> => {
      if (!session) return
      const response = await window.naivault.migrateVaultSchema({
        sessionId: session.id,
        backcompatTarget
      })
      setSession((current) =>
        current
          ? {
              ...current,
              schemaVersion: response.schemaVersion,
              backcompatTarget: response.backcompatTarget,
              needsMigration: false
            }
          : current
      )
    },
    [session]
  )

  const value = useMemo<SessionContextValue>(
    () => ({
      status,
      session,
      categories,
      categoriesStatus,
      categoriesError,
      createVault,
      openVault,
      migrateVaultSchema,
      lockVault,
      reloadCategories
    }),
    [
      categories,
      categoriesError,
      categoriesStatus,
      createVault,
      lockVault,
      migrateVaultSchema,
      openVault,
      reloadCategories,
      session,
      status
    ]
  )

  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>
}

export function useVaultSession(): SessionContextValue {
  const context = useContext(SessionContext)
  if (!context) {
    throw new Error('useVaultSession must be used within SessionProvider')
  }
  return context
}

export interface RecentVault {
  vaultPath: string
  lockMode: VaultLockMode
  openedAt: string
}

const RECENT_VAULTS_KEY = 'naivault.recentVaults'
const RECENT_VAULTS_LIMIT = 5

function rememberRecentVault(vaultPath: string, lockMode: VaultLockMode): void {
  if (typeof window === 'undefined') return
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
  if (typeof window === 'undefined') return []
  try {
    const raw = window.localStorage.getItem(RECENT_VAULTS_KEY)
    if (!raw) return []
    const parsed = JSON.parse(raw) as unknown
    if (!Array.isArray(parsed)) return []
    return parsed.filter(
      (entry): entry is RecentVault =>
        typeof entry === 'object' &&
        entry !== null &&
        typeof (entry as RecentVault).vaultPath === 'string' &&
        ((entry as RecentVault).lockMode === 'open' ||
          (entry as RecentVault).lockMode === 'password')
    )
  } catch {
    return []
  }
}

export function clearRecentVaults(): void {
  if (typeof window === 'undefined') return
  try {
    window.localStorage.removeItem(RECENT_VAULTS_KEY)
  } catch {
    // ignore storage errors
  }
}

export function persistRecentVaults(entries: RecentVault[]): void {
  if (typeof window === 'undefined') return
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
