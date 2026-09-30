import {
  ChevronRightIcon,
  FolderOpenIcon,
  ImagesIcon,
  LockKeyholeIcon,
  NetworkIcon,
  PlusIcon,
  ShieldCheckIcon,
  TagsIcon,
  Trash2Icon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { useEffect, useState } from 'react'
import { Navigate, Outlet, useNavigate } from 'react-router-dom'
import type { VaultSession } from '../../../shared'
import { PrivacyText } from '../components/privacy-text'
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
import { Skeleton } from '../components/ui/skeleton'
import { CreateVaultDialog } from '../components/vault-dialogs/create-vault-dialog'
import { OpenVaultDialog } from '../components/vault-dialogs/open-vault-dialog'
import { RecentVaultPasswordDialog } from '../components/vault-dialogs/recent-vault-password-dialog'
import { RecentVaultsList } from '../components/vault-dialogs/recent-vaults-list'
import { UnlockHostedDialog } from '../components/vault-dialogs/unlock-hosted-dialog'
import { useRecentVaultOpener } from '../components/vault-dialogs/use-recent-vault-opener'
import { vaultLabel } from '../lib/vault-identity'
import { openNetworkVaultsDialog } from '../stores/network-vaults-dialog'
import { usePrivacyMode } from '../stores/privacy-mode'
import {
  clearRecentRemoteClients,
  loadRecentRemoteClients,
  type RecentRemoteClient
} from '../stores/remote-clients'
import { useOpenVaults, useVaultSession } from './session'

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

interface HostedUnlockState {
  open: boolean
  /** The locked hosted vault to unlock; null unlocks "the" hosted vault (legacy single-vault main). */
  session: VaultSession | null
}

export function LockedSplash(): React.JSX.Element {
  const { sessions } = useOpenVaults()
  const [privacyMode] = usePrivacyMode()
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
  const [hostedUnlock, setHostedUnlock] = useState<HostedUnlockState>({
    open: false,
    session: null
  })
  const legacyHostedAvailable = useLegacyHostedServer()
  const continueAfterOpen = (): void => {
    navigate('/items', { replace: true })
  }
  const recent = useRecentVaultOpener(continueAfterOpen, (vaultPath, message) =>
    setOpenState({ open: true, vaultPath, error: message })
  )
  const busy = recent.pendingVaultPath !== null

  // One card per hosted vault locked with "Lock this app". An older main that does not list
  // locked vaults still gets the single card while its server runs.
  const lockedHosted = sessions.filter((session) => session.locked)
  const hostedCards: Array<VaultSession | null> =
    lockedHosted.length > 0 ? lockedHosted : legacyHostedAvailable ? [null] : []

  const dismissWelcome = (): void => {
    try {
      window.localStorage?.setItem(WELCOME_FLAG, '1')
    } catch {
      // ignore
    }
    setShowWelcome(false)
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
                disabled={busy}
              />
              <SplashActionCard
                icon={PlusIcon}
                title="Create New Vault"
                description="Set a vault path and choose the lock mode."
                onClick={() => setCreateOpen(true)}
                disabled={busy}
              />
              <SplashActionCard
                icon={NetworkIcon}
                title="Connect to Server"
                description="Browse vaults shared by other NaiVault apps on your network."
                onClick={() => openNetworkVaultsDialog()}
                disabled={busy}
              />
              {/* One card per hosted vault locked with "Lock this app". */}
              {hostedCards.map((session) => (
                <SplashActionCard
                  key={session?.id ?? 'hosted'}
                  icon={LockKeyholeIcon}
                  title="Unlock Hosted Vault"
                  description={
                    session ? (
                      <>
                        <PrivacyText hidden={privacyMode} className="font-medium text-foreground">
                          {vaultLabel(session)}
                        </PrivacyText>{' '}
                        is locked in this app. Unlock it to use it again.
                      </>
                    ) : (
                      "Unlock this app's hosted vault without stopping the server."
                    )
                  }
                  onClick={() => setHostedUnlock({ open: true, session })}
                  disabled={busy}
                />
              ))}
            </div>
            <RecentVaultsList onSelect={recent.select} pendingVaultPath={recent.pendingVaultPath} />
            <RecentRemoteClientsList onSelect={(host) => openNetworkVaultsDialog(host)} />
          </section>
        </div>
      </main>
      <OpenVaultDialog
        open={openState.open}
        onOpenChange={(next) => setOpenState((current) => ({ ...current, open: next }))}
        initialVaultPath={openState.vaultPath}
        initialRequirePassword={openState.requirePassword}
        initialError={openState.error ?? null}
        onOpened={continueAfterOpen}
      />
      <RecentVaultPasswordDialog
        open={recent.passwordRequest.open}
        vaultPath={recent.passwordRequest.vaultPath}
        onOpenChange={recent.setPasswordRequestOpen}
        onOpened={continueAfterOpen}
      />
      <CreateVaultDialog
        open={createOpen}
        onOpenChange={setCreateOpen}
        onCreated={continueAfterOpen}
      />
      <UnlockHostedDialog
        open={hostedUnlock.open}
        onOpenChange={(next) => setHostedUnlock((current) => ({ ...current, open: next }))}
        session={hostedUnlock.session}
        onUnlocked={continueAfterOpen}
      />
      <WelcomeDialog open={showWelcome} onClose={dismissWelcome} />
    </LockedPageChrome>
  )
}

/**
 * Whether this app hosts a running server with no locked vault listed for it: how a main
 * process from before multi-vault reports a hosted vault locked with "Lock this app".
 */
function useLegacyHostedServer(): boolean {
  const [available, setAvailable] = useState(false)

  useEffect(() => {
    const getServer = window.naivault.getVaultServer
    if (!(getServer instanceof Function)) return undefined
    let cancelled = false
    getServer()
      .then((info) => {
        if (!cancelled) setAvailable(info.state === 'running')
      })
      .catch(() => {
        if (!cancelled) setAvailable(false)
      })
    return () => {
      cancelled = true
    }
  }, [])

  return available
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

function RecentRemoteClientsList({
  onSelect
}: {
  onSelect: (host: string) => void
}): React.JSX.Element | null {
  const [recent, setRecent] = useState<RecentRemoteClient[]>(() => loadRecentRemoteClients())
  const [privacyMode] = usePrivacyMode()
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
        {recent.map((entry) => {
          const label = entry.displayName ?? entry.computerName
          return (
            <li key={entry.host}>
              <button
                type="button"
                aria-label={privacyMode ? 'Recent server' : undefined}
                className="flex w-full items-center justify-between gap-3 rounded-md border bg-card px-3 py-2 text-left text-sm transition-[background-color] duration-200 ease-soft hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60"
                onClick={() => onSelect(entry.host)}
              >
                <span className="flex min-w-0 items-center gap-2">
                  <NetworkIcon className="size-4 shrink-0 text-muted-foreground" />
                  <PrivacyText hidden={privacyMode} className="min-w-0 font-medium">
                    {label ?? entry.host}
                  </PrivacyText>
                </span>
                {label && (
                  <PrivacyText
                    hidden={privacyMode}
                    className="hidden min-w-0 text-xs text-muted-foreground sm:inline-block"
                  >
                    {entry.computerName && entry.displayName
                      ? `${entry.computerName} · ${entry.host}`
                      : entry.host}
                  </PrivacyText>
                )}
              </button>
            </li>
          )
        })}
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
  description: React.ReactNode
  onClick: () => void
  disabled?: boolean
}): React.JSX.Element {
  return (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      className="group flex h-full min-w-0 rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
    >
      <Card className="flex w-full min-w-0 flex-row items-center gap-3 p-4 transition hover:bg-accent group-focus-visible:border-ring">
        <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground">
          <Icon className="size-5" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <CardTitle className="text-base">{title}</CardTitle>
          <CardDescription className="min-w-0">{description}</CardDescription>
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
