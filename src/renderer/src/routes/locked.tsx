import {
  ChevronRightIcon,
  FolderOpenIcon,
  ImagesIcon,
  KeyRoundIcon,
  Loader2Icon,
  LockKeyholeIcon,
  NetworkIcon,
  PlusIcon,
  SaveIcon,
  ShieldCheckIcon,
  TagsIcon,
  Trash2Icon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { FormEvent, useEffect, useState } from 'react'
import { Navigate, Outlet, useNavigate } from 'react-router-dom'
import type { VaultLockMode } from '../../../shared'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger
} from '../components/ui/alert-dialog'
import { Button } from '../components/ui/button'
import { Card, CardDescription, CardTitle } from '../components/ui/card'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '../components/ui/dialog'
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from '../components/ui/field'
import { Input } from '../components/ui/input'
import { Skeleton } from '../components/ui/skeleton'
import { RemoteClientDialog, type RemoteClientConnection } from '../components/remote-client-dialog'
import { ToggleGroup, ToggleGroupItem } from '../components/ui/toggle-group'
import {
  canSubmitCreate,
  defaultVaultPath,
  errorMessage,
  isMissingPasswordError,
  type CaughtError
} from '../lib/session-utils'
import {
  clearRecentVaults,
  loadRecentVaults,
  persistRecentVaults,
  type CreateVaultFormState,
  type RecentVault,
  useVaultSession
} from './session'
import {
  clearRecentRemoteClients,
  loadRecentRemoteClients,
  type RecentRemoteClient
} from '../stores/remote-clients'

const WELCOME_FLAG = 'naivault.hasSeenWelcome'
const WELCOME_FEATURES: Array<{
  icon: LucideIcon
  title: string
  description: string
}> = [
  {
    icon: LockKeyholeIcon,
    title: 'Encrypted vaults',
    description:
      'Local `.naivl` files protected with a master password or kept open for trusted devices.'
  },
  {
    icon: ImagesIcon,
    title: 'Fast browsing',
    description:
      'Virtualized thumbnails keep large collections smooth, with full NovelAI metadata on tap.'
  },
  {
    icon: UploadIcon,
    title: 'Bulk ingest',
    description:
      'Drop a folder of PNGs, preview metadata, and import in one batch with category assignment.'
  },
  {
    icon: TagsIcon,
    title: 'Caption tags',
    description:
      'Browse by NovelAI caption tags or your own categories without leaving the gallery.'
  }
]
const PASSWORD_STRENGTH_LABELS = ['Too short', 'Weak', 'Fair', 'Strong']
const PASSWORD_STRENGTH_COLORS = ['bg-muted', 'bg-destructive', 'bg-ring', 'bg-secondary']

export function LockedRoute(): React.JSX.Element {
  const { status } = useVaultSession()

  if (status === 'checking') {
    return <BootScreen />
  }

  if (status === 'unlocked') {
    return <Navigate to="/items" replace />
  }

  return <Outlet />
}

export function BootScreen(): React.JSX.Element {
  return (
    <LockedPageChrome>
      <main className="min-h-0 flex-1 overflow-y-auto p-6">
        <div className="flex min-h-full items-center justify-center">
          <section className="flex w-full max-w-3xl flex-col gap-5">
            <div className="flex flex-col gap-2">
              <Skeleton className="size-12 rounded-xl" />
              <Skeleton className="h-8 w-40" />
              <Skeleton className="h-4 w-80" />
            </div>
            <div className="grid gap-3 md:grid-cols-2">
              <Skeleton className="h-32 rounded-xl" />
              <Skeleton className="h-32 rounded-xl" />
            </div>
          </section>
        </div>
      </main>
    </LockedPageChrome>
  )
}

interface OpenDialogState {
  open: boolean
  vaultPath?: string
  requirePassword?: boolean
  error?: string | null
}

interface RecentPasswordState {
  open: boolean
  vaultPath: string | null
}

export function LockedSplash(): React.JSX.Element {
  const { openVault, connectRemote } = useVaultSession()
  const { unlockHosted } = useVaultSession()
  const navigate = useNavigate()
  const [showWelcome, setShowWelcome] = useState(() => {
    if (!('window' in globalThis)) return false
    try {
      return !window.localStorage?.getItem(WELCOME_FLAG)
    } catch {
      return false
    }
  })
  const [createOpen, setCreateOpen] = useState(false)
  const [openState, setOpenState] = useState<OpenDialogState>({ open: false })
  const [recentPasswordState, setRecentPasswordState] = useState<RecentPasswordState>({
    open: false,
    vaultPath: null
  })
  const [pendingRecentPath, setPendingRecentPath] = useState<string | null>(null)
  const [remoteOpen, setRemoteOpen] = useState(false)
  const [remoteHost, setRemoteHost] = useState('')
  const [hostedAvailable, setHostedAvailable] = useState(false)
  const [hostedUnlockOpen, setHostedUnlockOpen] = useState(false)
  const [hostedPassword, setHostedPassword] = useState('')
  const [hostedBusy, setHostedBusy] = useState(false)
  const [hostedError, setHostedError] = useState<string | null>(null)

  useEffect(() => {
    const getServer = window.naivault.getVaultServer
    if (!(getServer instanceof Function)) return undefined
    let cancelled = false
    getServer()
      .then((info) => {
        if (!cancelled) setHostedAvailable(info.state === 'running')
      })
      .catch(() => {
        if (!cancelled) setHostedAvailable(false)
      })
    return () => {
      cancelled = true
    }
  }, [])
  const continueAfterOpen = (): void => {
    navigate('/items', { replace: true })
  }

  const dismissWelcome = (): void => {
    try {
      window.localStorage?.setItem(WELCOME_FLAG, '1')
    } catch {
      // ignore
    }
    setShowWelcome(false)
  }

  const handleOpenDialogChange = (next: boolean): void => {
    setOpenState((current) => ({ ...current, open: next }))
  }

  const handleRecentPasswordChange = (next: boolean): void => {
    setRecentPasswordState((current) => ({ ...current, open: next }))
  }

  async function handleRecentSelect(vaultPath: string): Promise<void> {
    if (pendingRecentPath) return
    setPendingRecentPath(vaultPath)
    try {
      await openVault({ vaultPath, lockMode: 'open', password: '' })
      continueAfterOpen()
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const failure = nextError as CaughtError
      if (isMissingPasswordError(failure)) {
        setRecentPasswordState({ open: true, vaultPath })
      } else {
        setOpenState({ open: true, vaultPath, error: errorMessage(failure) })
      }
    } finally {
      setPendingRecentPath(null)
    }
  }

  return (
    <LockedPageChrome>
      <main className="min-h-0 flex-1 overflow-y-auto p-6">
        <div className="flex min-h-full items-center justify-center py-4">
          <section className="flex w-full max-w-3xl flex-col gap-6">
            <div className="flex flex-col items-start gap-3">
              <span
                aria-hidden
                className="flex size-14 items-center justify-center rounded-md border border-ring bg-primary text-secondary"
              >
                <ShieldCheckIcon className="size-7" />
              </span>
              <h1 className="text-4xl font-bold tracking-normal text-secondary">NaiVault</h1>
              <p className="max-w-xl text-sm text-muted-foreground">
                Open an existing encrypted image vault or create a new `.naivl` vault to start
                browsing.
              </p>
            </div>
            <div className="grid gap-3 md:grid-cols-2">
              <SplashActionCard
                icon={FolderOpenIcon}
                title="Open Existing Vault"
                description="Unlock a `.naivl` file from disk."
                onClick={() => setOpenState({ open: true })}
                disabled={pendingRecentPath !== null}
              />
              <SplashActionCard
                icon={PlusIcon}
                title="Create New Vault"
                description="Set a vault path and choose the lock mode."
                onClick={() => setCreateOpen(true)}
                disabled={pendingRecentPath !== null}
              />
              <SplashActionCard
                icon={NetworkIcon}
                title="Connect to Server"
                description="Browse a vault shared by another NaiVault app."
                onClick={() => {
                  // A fresh connect starts empty; only a recent-server click prefills the host.
                  setRemoteHost('')
                  setRemoteOpen(true)
                }}
                disabled={pendingRecentPath !== null}
              />
            </div>
            {hostedAvailable && (
              <SplashActionCard
                icon={LockKeyholeIcon}
                title="Unlock Hosted Vault"
                description="Unlock this app's hosted vault without stopping the server."
                onClick={() => {
                  setHostedPassword('')
                  setHostedError(null)
                  setHostedUnlockOpen(true)
                }}
                disabled={pendingRecentPath !== null}
              />
            )}
            <RecentVaultsList onSelect={handleRecentSelect} pendingVaultPath={pendingRecentPath} />
            <RecentRemoteClientsList
              onSelect={(host) => {
                setRemoteHost(host)
                setRemoteOpen(true)
              }}
            />
          </section>
        </div>
      </main>
      <OpenVaultDialog
        open={openState.open}
        onOpenChange={handleOpenDialogChange}
        initialVaultPath={openState.vaultPath}
        initialRequirePassword={openState.requirePassword}
        initialError={openState.error ?? null}
        onOpened={continueAfterOpen}
      />
      <RecentVaultPasswordDialog
        open={recentPasswordState.open}
        vaultPath={recentPasswordState.vaultPath}
        onOpenChange={handleRecentPasswordChange}
        onOpened={continueAfterOpen}
      />
      <CreateVaultDialog open={createOpen} onOpenChange={setCreateOpen} />
      <RemoteClientDialog
        open={remoteOpen}
        onOpenChange={setRemoteOpen}
        initialHost={remoteHost}
        onScan={() => window.naivault.scanRemoteVaults()}
        onConnect={async (connection: RemoteClientConnection) => {
          await connectRemote(connection)
          continueAfterOpen()
        }}
      />
      <Dialog open={hostedUnlockOpen} onOpenChange={setHostedUnlockOpen}>
        <DialogContent className="sm:max-w-sm">
          <DialogHeader>
            <DialogTitle>Unlock Hosted Vault</DialogTitle>
            <DialogDescription>
              Unlock this client only. The server and any other connected clients keep running.
            </DialogDescription>
          </DialogHeader>
          <form
            className="flex flex-col gap-5"
            onSubmit={async (event) => {
              event.preventDefault()
              if (hostedBusy) return
              setHostedBusy(true)
              setHostedError(null)
              try {
                await unlockHosted(hostedPassword)
                setHostedUnlockOpen(false)
                continueAfterOpen()
              } catch (caught) {
                // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
                setHostedError(errorMessage(caught as CaughtError))
              } finally {
                setHostedBusy(false)
              }
            }}
          >
            <FieldGroup>
              <Field>
                <FieldLabel htmlFor="hosted-vault-password">Vault password (optional)</FieldLabel>
                <Input
                  id="hosted-vault-password"
                  type="password"
                  value={hostedPassword}
                  onChange={(event) => setHostedPassword(event.target.value)}
                  autoComplete="current-password"
                  autoFocus
                  disabled={hostedBusy}
                />
              </Field>
              {hostedError && <FieldError>{hostedError}</FieldError>}
            </FieldGroup>
            <DialogFooter>
              <Button
                type="button"
                variant="ghost"
                disabled={hostedBusy}
                onClick={() => setHostedUnlockOpen(false)}
              >
                Cancel
              </Button>
              <Button type="submit" disabled={hostedBusy}>
                {hostedBusy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
                {hostedBusy ? 'Unlocking...' : 'Unlock'}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      <WelcomeDialog open={showWelcome} onClose={dismissWelcome} />
    </LockedPageChrome>
  )
}

function LockedPageChrome({ children }: { children: React.ReactNode }): React.JSX.Element {
  return (
    <div className="flex h-svh min-w-0 flex-col overflow-hidden bg-sidebar">
      <header aria-hidden className="app-drag-region h-12 shrink-0" />
      {/* Same inset rounded panel as the unlocked shell, so unlocking does not jump. */}
      <div className="mx-2 mb-2 flex min-h-0 flex-1 flex-col overflow-hidden rounded-panel border border-sidebar-border/80 bg-background">
        {children}
      </div>
    </div>
  )
}

function RecentVaultsList({
  onSelect,
  pendingVaultPath
}: {
  onSelect: (vaultPath: string) => void | Promise<void>
  pendingVaultPath: string | null
}): React.JSX.Element | null {
  const [recent, setRecent] = useState<RecentVault[]>(() => loadRecentVaults())

  useEffect(() => {
    if (recent.length === 0) return
    let cancelled = false
    const vaultPaths = recent.map((entry) => entry.vaultPath)
    window.naivault
      .checkVaultPathsExist({ vaultPaths })
      .then(({ existing }) => {
        if (cancelled) return
        if (existing.length === vaultPaths.length) return
        const existingSet = new Set(existing)
        const next = recent.filter((entry) => existingSet.has(entry.vaultPath))
        persistRecentVaults(next)
        setRecent(next)
      })
      .catch(() => {
        // ignore — keep the current list rather than dropping entries on a transient failure
      })
    return () => {
      cancelled = true
    }
    // Only run once on mount; subsequent changes to `recent` are driven by this effect itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  if (recent.length === 0) return null

  const handleClear = (): void => {
    clearRecentVaults()
    setRecent([])
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Recent vaults
        </p>
        <AlertDialog>
          <AlertDialogTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={pendingVaultPath !== null}
              className="h-7 px-2 text-xs text-muted-foreground hover:text-foreground"
            >
              <Trash2Icon data-icon="inline-start" />
              Clear
            </Button>
          </AlertDialogTrigger>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Clear recent vaults?</AlertDialogTitle>
              <AlertDialogDescription>
                This only removes the local shortcut list. Your vault files stay on disk.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction variant="destructive" onClick={handleClear}>
                Clear
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </div>
      <ul className="flex flex-col gap-1">
        {recent.map((entry) => {
          const pending = pendingVaultPath === entry.vaultPath
          return (
            <li key={entry.vaultPath}>
              <button
                type="button"
                disabled={pendingVaultPath !== null}
                className="flex w-full items-center justify-between gap-3 rounded-md border bg-card px-3 py-2 text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
                onClick={() => void onSelect(entry.vaultPath)}
              >
                <span className="flex min-w-0 items-center gap-2">
                  {pending ? (
                    <Loader2Icon className="size-4 shrink-0 animate-spin text-muted-foreground" />
                  ) : (
                    <FolderOpenIcon className="size-4 shrink-0 text-muted-foreground" />
                  )}
                  <span className="min-w-0 truncate font-medium">
                    {extractFileName(entry.vaultPath)}
                  </span>
                </span>
                <span className="hidden truncate text-xs text-muted-foreground sm:inline">
                  {entry.vaultPath}
                </span>
              </button>
            </li>
          )
        })}
      </ul>
    </div>
  )
}

function RecentRemoteClientsList({
  onSelect
}: {
  onSelect: (host: string) => void
}): React.JSX.Element | null {
  const [recent, setRecent] = useState<RecentRemoteClient[]>(() => loadRecentRemoteClients())
  if (recent.length === 0) return null

  const clear = (): void => {
    clearRecentRemoteClients()
    setRecent([])
  }

  return (
    <div className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Recent servers
        </p>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-7 px-2 text-xs text-muted-foreground hover:text-foreground"
          onClick={clear}
        >
          <Trash2Icon data-icon="inline-start" />
          Clear
        </Button>
      </div>
      <ul className="flex flex-col gap-1">
        {recent.map((entry) => (
          <li key={entry.host}>
            <button
              type="button"
              className="flex w-full items-center gap-2 rounded-md border bg-card px-3 py-2 text-left text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60"
              onClick={() => onSelect(entry.host)}
            >
              <NetworkIcon className="size-4 shrink-0 text-muted-foreground" />
              <span className="truncate font-medium">{entry.host}</span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  )
}

function SplashActionCard({
  icon: Icon,
  title,
  description,
  onClick,
  disabled
}: {
  icon: LucideIcon
  title: string
  description: string
  onClick: () => void
  disabled?: boolean
}): React.JSX.Element {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className="group flex h-full rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
    >
      <Card className="flex w-full flex-row items-center gap-3 p-4 transition hover:bg-accent group-focus-visible:border-ring">
        <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground">
          <Icon className="size-5" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <CardTitle className="text-base">{title}</CardTitle>
          <CardDescription>{description}</CardDescription>
        </div>
        <ChevronRightIcon className="size-5 shrink-0 text-muted-foreground" />
      </Card>
    </button>
  )
}

function WelcomeDialog({
  open,
  onClose
}: {
  open: boolean
  onClose: () => void
}): React.JSX.Element {
  return (
    <Dialog open={open} onOpenChange={(value) => !value && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>Welcome to NaiVault</DialogTitle>
          <DialogDescription>
            A private, local-first vault for your NovelAI generations.
          </DialogDescription>
        </DialogHeader>
        <ul className="flex flex-col gap-3 pt-1">
          {WELCOME_FEATURES.map((feature) => (
            <li key={feature.title} className="flex items-start gap-3">
              <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-muted text-foreground">
                <feature.icon className="size-4" />
              </span>
              <div className="flex flex-col gap-0.5">
                <p className="text-sm font-medium">{feature.title}</p>
                <p className="text-xs text-muted-foreground">{feature.description}</p>
              </div>
            </li>
          ))}
        </ul>
        <DialogFooter>
          <Button onClick={onClose}>Continue</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function RecentVaultPasswordDialog({
  open,
  vaultPath,
  onOpenChange,
  onOpened
}: {
  open: boolean
  vaultPath: string | null
  onOpenChange: (open: boolean) => void
  onOpened: (needsMigration?: boolean) => void
}): React.JSX.Element {
  const { openVault } = useVaultSession()
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    const resetTimer = window.setTimeout(() => {
      setPassword('')
      setError(null)
      setBusy(false)
    }, 0)
    return () => window.clearTimeout(resetTimer)
  }, [open])

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    if (!vaultPath || busy) return
    setBusy(true)
    setError(null)
    try {
      const session = await openVault({ vaultPath, lockMode: 'password', password })
      onOpenChange(false)
      onOpened(session.needsMigration)
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(nextError as CaughtError))
      setPassword('')
    } finally {
      setBusy(false)
    }
  }

  const displayName = vaultPath ? extractFileName(vaultPath) : ''

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>Unlock Vault</DialogTitle>
          <DialogDescription>
            {displayName
              ? `Enter the master password for ${displayName}.`
              : 'Enter the master password to unlock this vault.'}
          </DialogDescription>
        </DialogHeader>
        <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="recent-vault-password">Password</FieldLabel>
              <Input
                id="recent-vault-password"
                type="password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                autoComplete="current-password"
                autoFocus
                required
                disabled={busy}
              />
            </Field>
            {error && <FieldError>{error}</FieldError>}
          </FieldGroup>
          <DialogFooter>
            <Button
              type="button"
              variant="ghost"
              disabled={busy}
              onClick={() => onOpenChange(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={busy || password.length === 0}>
              {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              {busy ? 'Unlocking...' : 'Unlock'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function OpenVaultDialog({
  open,
  onOpenChange,
  initialVaultPath,
  initialRequirePassword,
  initialError,
  onOpened
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialVaultPath?: string
  initialRequirePassword?: boolean
  initialError?: string | null
  onOpened: (needsMigration?: boolean) => void
}): React.JSX.Element {
  const { openVault } = useVaultSession()
  const [vaultPath, setVaultPath] = useState<string>(initialVaultPath ?? defaultVaultPath)
  const [password, setPassword] = useState('')
  const [requirePassword, setRequirePassword] = useState<boolean>(initialRequirePassword ?? false)
  const [busy, setBusy] = useState(false)
  const [selectingPath, setSelectingPath] = useState(false)
  const [error, setError] = useState<string | null>(initialError ?? null)
  const [selectedFileName, setSelectedFileName] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    const resetTimer = window.setTimeout(() => {
      setVaultPath(initialVaultPath ?? defaultVaultPath)
      setPassword('')
      setRequirePassword(initialRequirePassword ?? false)
      setError(initialError ?? null)
      setSelectedFileName(null)
      setBusy(false)
      setSelectingPath(false)
    }, 0)
    return () => window.clearTimeout(resetTimer)
  }, [open, initialVaultPath, initialRequirePassword, initialError])

  async function handleSelectPath(): Promise<void> {
    if (busy || selectingPath) return
    setSelectingPath(true)
    setError(null)
    try {
      const result = await window.naivault.selectOpenVaultPath()
      if (result.vaultPath) {
        setVaultPath(result.vaultPath)
        setSelectedFileName(extractFileName(result.vaultPath))
      }
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(nextError as CaughtError))
    } finally {
      setSelectingPath(false)
    }
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(null)
    try {
      const session = await openVault({
        vaultPath,
        lockMode: requirePassword ? 'password' : 'open',
        password: requirePassword ? password : ''
      })
      onOpenChange(false)
      onOpened(session.needsMigration)
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const failure = nextError as CaughtError
      if (!requirePassword && isMissingPasswordError(failure)) {
        setRequirePassword(true)
        setPassword('')
        setError('This vault is password protected. Enter the password below to unlock it.')
      } else {
        setError(errorMessage(failure))
      }
    } finally {
      setBusy(false)
    }
  }

  // A blank path is valid: it opens the default Documents vault, as the help text says.
  const canSubmit = !requirePassword || password.trim().length > 0

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Open Vault</DialogTitle>
          <DialogDescription>
            Open an explicit `.naivl` file or use the default Documents vault path.
          </DialogDescription>
        </DialogHeader>
        <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="open-vault-path">Vault file path</FieldLabel>
              <div className="flex flex-col gap-2 sm:flex-row">
                <Input
                  className="min-w-0"
                  id="open-vault-path"
                  value={vaultPath}
                  onChange={(event) => setVaultPath(event.target.value)}
                  placeholder={defaultVaultPath}
                  disabled={busy}
                />
                <Button
                  disabled={busy || selectingPath}
                  type="button"
                  variant="outline"
                  className="sm:w-auto"
                  onClick={handleSelectPath}
                >
                  <FolderOpenIcon data-icon="inline-start" />
                  {selectingPath ? 'Selecting...' : 'Browse'}
                </Button>
              </div>
              {selectedFileName ? (
                <FieldDescription>Selected: {selectedFileName}</FieldDescription>
              ) : (
                <FieldDescription>
                  Leave blank to use the default Documents vault path:{' '}
                  <span className="font-mono">{defaultVaultPath}</span>
                </FieldDescription>
              )}
            </Field>
            {requirePassword && (
              <Field>
                <FieldLabel htmlFor="open-password">Password</FieldLabel>
                <Input
                  id="open-password"
                  value={password}
                  onChange={(event) => setPassword(event.target.value)}
                  type="password"
                  autoComplete="current-password"
                  autoFocus
                  required
                  disabled={busy}
                />
              </Field>
            )}
            {error && <FieldError>{error}</FieldError>}
          </FieldGroup>
          <DialogFooter>
            <Button
              type="button"
              variant="ghost"
              disabled={busy}
              onClick={() => onOpenChange(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={busy || !canSubmit}>
              {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              {busy ? 'Opening...' : 'Unlock Vault'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function CreateVaultDialog({
  open,
  onOpenChange
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}): React.JSX.Element {
  const { createVault } = useVaultSession()
  const navigate = useNavigate()
  const [formState, setFormState] = useState<CreateVaultFormState>({
    vaultPath: defaultVaultPath,
    lockMode: 'open',
    password: ''
  })
  const [busy, setBusy] = useState(false)
  const [selectingPath, setSelectingPath] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [selectedFileName, setSelectedFileName] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    const resetTimer = window.setTimeout(() => {
      setFormState({ vaultPath: defaultVaultPath, lockMode: 'open', password: '' })
      setError(null)
      setSelectedFileName(null)
      setBusy(false)
      setSelectingPath(false)
    }, 0)
    return () => window.clearTimeout(resetTimer)
  }, [open])

  async function handleSelectPath(): Promise<void> {
    if (busy || selectingPath) return
    setSelectingPath(true)
    setError(null)
    try {
      const result = await window.naivault.selectCreateVaultPath()
      if (result.vaultPath) {
        setFormState((current) => ({ ...current, vaultPath: result.vaultPath! }))
        setSelectedFileName(extractFileName(result.vaultPath))
      }
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(nextError as CaughtError))
    } finally {
      setSelectingPath(false)
    }
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(null)
    try {
      await createVault(formState)
      onOpenChange(false)
      navigate('/items', { replace: true })
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(nextError as CaughtError))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Create Vault</DialogTitle>
          <DialogDescription>
            Create an open or password-protected `.naivl` vault.
          </DialogDescription>
        </DialogHeader>
        <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="create-vault-path">Vault file path</FieldLabel>
              <div className="flex flex-col gap-2 sm:flex-row">
                <Input
                  className="min-w-0"
                  id="create-vault-path"
                  value={formState.vaultPath}
                  onChange={(event) =>
                    setFormState((current) => ({ ...current, vaultPath: event.target.value }))
                  }
                  placeholder={defaultVaultPath}
                  required
                  disabled={busy}
                />
                <Button
                  disabled={busy || selectingPath}
                  type="button"
                  variant="outline"
                  className="sm:w-auto"
                  onClick={handleSelectPath}
                >
                  <SaveIcon data-icon="inline-start" />
                  {selectingPath ? 'Selecting...' : 'Save As'}
                </Button>
              </div>
              {selectedFileName ? (
                <FieldDescription>Selected: {selectedFileName}</FieldDescription>
              ) : (
                <FieldDescription>
                  Use a `.naivl` path or pick one with the native save dialog.
                </FieldDescription>
              )}
            </Field>
            <LockModeFields
              lockMode={formState.lockMode}
              password={formState.password}
              passwordId="create-password"
              autoComplete="new-password"
              showStrength
              onLockModeChange={(lockMode) =>
                setFormState((current) => ({ ...current, lockMode, password: '' }))
              }
              onPasswordChange={(password) => setFormState((current) => ({ ...current, password }))}
            />
            {error && <FieldError>{error}</FieldError>}
          </FieldGroup>
          <DialogFooter>
            <Button
              type="button"
              variant="ghost"
              disabled={busy}
              onClick={() => onOpenChange(false)}
            >
              Cancel
            </Button>
            <Button type="submit" disabled={busy || !canSubmitCreate(formState)}>
              {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              {busy ? 'Creating...' : 'Create and Unlock'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function LockModeFields({
  lockMode,
  password,
  passwordId,
  autoComplete,
  showStrength = false,
  onLockModeChange,
  onPasswordChange
}: {
  lockMode: VaultLockMode
  password: string
  passwordId: string
  autoComplete: 'new-password' | 'current-password'
  showStrength?: boolean
  onLockModeChange: (lockMode: VaultLockMode) => void
  onPasswordChange: (password: string) => void
}): React.JSX.Element {
  const hint =
    lockMode === 'open'
      ? 'No password is required to open this vault.'
      : 'A master password will be required each time you unlock it.'

  return (
    <>
      <Field>
        <FieldLabel>Lock mode</FieldLabel>
        <ToggleGroup
          type="single"
          value={lockMode}
          onValueChange={(value) => {
            if (!value) return
            // SAFETY: the toggle items above enumerate exactly the VaultLockMode variants
            onLockModeChange(value as VaultLockMode)
          }}
          variant="outline"
          className="w-full sm:w-auto"
          aria-label="Lock mode"
        >
          <ToggleGroupItem value="open">
            <FolderOpenIcon data-icon="inline-start" />
            Open
          </ToggleGroupItem>
          <ToggleGroupItem value="password">
            <KeyRoundIcon data-icon="inline-start" />
            Password
          </ToggleGroupItem>
        </ToggleGroup>
        <FieldDescription>{hint}</FieldDescription>
      </Field>
      {lockMode === 'password' && (
        <Field>
          <FieldLabel htmlFor={passwordId}>Password</FieldLabel>
          <Input
            id={passwordId}
            value={password}
            onChange={(event) => onPasswordChange(event.target.value)}
            type="password"
            autoComplete={autoComplete}
            required
          />
          {showStrength && <PasswordStrengthMeter password={password} />}
        </Field>
      )}
    </>
  )
}

function PasswordStrengthMeter({ password }: { password: string }): React.JSX.Element {
  const strength = scorePasswordStrength(password)

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex gap-1" role="presentation" aria-hidden>
        {[1, 2, 3].map((segment) => (
          <div
            key={segment}
            className={
              'h-1.5 flex-1 rounded-full ' +
              (strength >= segment ? PASSWORD_STRENGTH_COLORS[strength] : 'bg-muted')
            }
          />
        ))}
      </div>
      <FieldDescription>Password strength: {PASSWORD_STRENGTH_LABELS[strength]}</FieldDescription>
    </div>
  )
}

function scorePasswordStrength(password: string): 0 | 1 | 2 | 3 {
  const length = password.length
  if (length < 8) return 0
  const variety =
    (/[a-z]/.test(password) ? 1 : 0) +
    (/[A-Z]/.test(password) ? 1 : 0) +
    (/[0-9]/.test(password) ? 1 : 0) +
    (/[^A-Za-z0-9]/.test(password) ? 1 : 0)
  if (length >= 12 && variety >= 3) return 3
  if (length >= 10 && variety >= 2) return 2
  return 1
}

function extractFileName(filePath: string): string {
  return filePath.split(/[\\/]/).filter(Boolean).at(-1) ?? filePath
}
