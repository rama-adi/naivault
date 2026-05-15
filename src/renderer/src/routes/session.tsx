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
  createVault: (request: CreateVaultFormState) => Promise<void>
  openVault: (request: OpenVaultFormState) => Promise<void>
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
    setSession(null)
    setCategories([])
    setCategoriesStatus('idle')
    setCategoriesError(null)
  }, [])

  const activateSession = useCallback((nextSession: VaultSession): void => {
    setSession(nextSession)
    setStatus('unlocked')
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
    async (request: CreateVaultFormState): Promise<void> => {
      const nextSession = await window.naivault.createVault({
        vaultPath: normalizeVaultPath(request.vaultPath),
        lockMode: request.lockMode,
        password: request.lockMode === 'password' ? request.password : undefined
      })
      activateSession(nextSession)
    },
    [activateSession]
  )

  const openVault = useCallback(
    async (request: OpenVaultFormState): Promise<void> => {
      const nextSession = await window.naivault.openVault({
        vaultPath: normalizeVaultPath(request.vaultPath),
        password: request.lockMode === 'password' ? request.password : undefined
      })
      activateSession(nextSession)
    },
    [activateSession]
  )

  const lockVault = useCallback(async (): Promise<void> => {
    const currentSessionId = session?.id
    clearSensitiveState()
    setStatus('locked')
    await window.naivault.closeVault(currentSessionId ? { sessionId: currentSessionId } : undefined)
  }, [clearSensitiveState, session])

  const value = useMemo<SessionContextValue>(
    () => ({
      status,
      session,
      categories,
      categoriesStatus,
      categoriesError,
      createVault,
      openVault,
      lockVault,
      reloadCategories
    }),
    [
      categories,
      categoriesError,
      categoriesStatus,
      createVault,
      lockVault,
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
