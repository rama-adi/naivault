import {
  ChevronRightIcon,
  FolderOpenIcon,
  ImagesIcon,
  KeyRoundIcon,
  Loader2Icon,
  LockKeyholeIcon,
  PlusIcon,
  SaveIcon,
  ShieldCheckIcon,
  TagsIcon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { FormEvent, ReactNode, useState } from 'react'
import { Navigate, NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom'
import type { VaultLockMode } from '../../../shared'
import { Button } from '../components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card'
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
import { ToggleGroup, ToggleGroupItem } from '../components/ui/toggle-group'
import {
  canSubmitCreate,
  canSubmitOpen,
  defaultVaultPath,
  errorMessage
} from '../lib/session-utils'
import {
  loadRecentVaults,
  type CreateVaultFormState,
  type OpenVaultFormState,
  useVaultSession
} from './session'

const WELCOME_FLAG = 'naivault.hasSeenWelcome'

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
    <main className="flex min-h-svh items-center justify-center bg-background p-6">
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
    </main>
  )
}

export function LockedSplash(): React.JSX.Element {
  const [showWelcome, setShowWelcome] = useState(() => {
    if (typeof window === 'undefined') return false
    try {
      return !window.localStorage?.getItem(WELCOME_FLAG)
    } catch {
      return false
    }
  })

  const dismissWelcome = (): void => {
    try {
      window.localStorage?.setItem(WELCOME_FLAG, '1')
    } catch {
      // ignore
    }
    setShowWelcome(false)
  }

  return (
    <main className="flex min-h-svh items-center justify-center bg-background p-6">
      <section className="flex w-full max-w-3xl flex-col gap-6">
        <div className="flex flex-col items-start gap-3">
          <span
            aria-hidden
            className="flex size-14 items-center justify-center rounded-2xl bg-gradient-to-br from-blue-500 to-cyan-400 text-white shadow-md"
          >
            <ShieldCheckIcon className="size-7" />
          </span>
          <h1 className="text-3xl font-semibold tracking-tight">NaiVault</h1>
          <p className="max-w-xl text-sm text-muted-foreground">
            Open an existing encrypted image vault or create a new `.naivl` vault to start browsing.
          </p>
        </div>
        <div className="grid gap-3 md:grid-cols-2">
          <SplashActionCard
            to="/open"
            icon={FolderOpenIcon}
            title="Open Existing Vault"
            description="Unlock a `.naivl` file from disk."
          />
          <SplashActionCard
            to="/create"
            icon={PlusIcon}
            title="Create New Vault"
            description="Set a vault path and choose the lock mode."
          />
        </div>
        <RecentVaultsList />
      </section>
      <WelcomeDialog open={showWelcome} onClose={dismissWelcome} />
    </main>
  )
}

function RecentVaultsList(): React.JSX.Element | null {
  const navigate = useNavigate()
  const recent = loadRecentVaults()

  if (recent.length === 0) return null

  return (
    <div className="flex flex-col gap-2">
      <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
        Recent vaults
      </p>
      <ul className="flex flex-col gap-1">
        {recent.map((entry) => (
          <li key={entry.vaultPath}>
            <button
              type="button"
              className="flex w-full items-center justify-between gap-3 rounded-md border bg-card px-3 py-2 text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60"
              onClick={() => navigate('/open', { state: { vaultPath: entry.vaultPath } })}
            >
              <span className="flex min-w-0 items-center gap-2">
                <FolderOpenIcon className="size-4 shrink-0 text-muted-foreground" />
                <span className="min-w-0 truncate font-medium">
                  {extractFileName(entry.vaultPath)}
                </span>
              </span>
              <span className="hidden truncate text-xs text-muted-foreground sm:inline">
                {entry.vaultPath}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </div>
  )
}

function SplashActionCard({
  to,
  icon: Icon,
  title,
  description
}: {
  to: string
  icon: LucideIcon
  title: string
  description: string
}): React.JSX.Element {
  return (
    <NavLink
      to={to}
      className="group flex h-full rounded-xl text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60"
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
    </NavLink>
  )
}

function WelcomeDialog({
  open,
  onClose
}: {
  open: boolean
  onClose: () => void
}): React.JSX.Element {
  const features: Array<{ icon: LucideIcon; title: string; description: string }> = [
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
          {features.map((feature) => (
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

export function CreateVaultScreen(): React.JSX.Element {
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

  async function handleSelectPath(): Promise<void> {
    setSelectingPath(true)
    setError(null)
    try {
      const result = await window.naivault.selectCreateVaultPath()
      if (result.vaultPath) {
        setFormState((current) => ({ ...current, vaultPath: result.vaultPath! }))
        setSelectedFileName(extractFileName(result.vaultPath))
      }
    } catch (nextError) {
      setError(errorMessage(nextError))
    } finally {
      setSelectingPath(false)
    }
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    setBusy(true)
    setError(null)
    try {
      await createVault(formState)
      setFormState({ vaultPath: defaultVaultPath, lockMode: 'open', password: '' })
      navigate('/items', { replace: true })
    } catch (nextError) {
      setError(errorMessage(nextError))
    } finally {
      setBusy(false)
    }
  }

  return (
    <LockedFormShell
      title="Create Vault"
      description="Create an open or password-protected `.naivl` vault."
      icon={PlusIcon}
    >
      <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="create-vault-path">Vault file path</FieldLabel>
            <div className="flex flex-col gap-2 sm:flex-row">
              <Input
                className="min-w-0"
                id="create-vault-path"
                value={formState.vaultPath}
                onChange={(event) => setFormState({ ...formState, vaultPath: event.target.value })}
                placeholder={defaultVaultPath}
                required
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
            onLockModeChange={(lockMode) => setFormState({ ...formState, lockMode, password: '' })}
            onPasswordChange={(password) => setFormState({ ...formState, password })}
          />
          {error && <FieldError>{error}</FieldError>}
        </FieldGroup>
        <div className="flex items-center justify-between gap-2">
          <Button asChild variant="ghost">
            <NavLink to="/">Cancel</NavLink>
          </Button>
          <Button disabled={busy || !canSubmitCreate(formState)} type="submit">
            {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
            {busy ? 'Creating...' : 'Create and Unlock'}
          </Button>
        </div>
      </form>
    </LockedFormShell>
  )
}

export function OpenVaultScreen(): React.JSX.Element {
  const { openVault } = useVaultSession()
  const navigate = useNavigate()
  const location = useLocation()
  const incomingVaultPath = (location.state as { vaultPath?: string } | null)?.vaultPath
  const [formState, setFormState] = useState<OpenVaultFormState>({
    vaultPath: incomingVaultPath ?? defaultVaultPath,
    lockMode: 'open',
    password: ''
  })
  const [busy, setBusy] = useState(false)
  const [selectingPath, setSelectingPath] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [selectedFileName, setSelectedFileName] = useState<string | null>(null)

  async function handleSelectPath(): Promise<void> {
    setSelectingPath(true)
    setError(null)
    try {
      const result = await window.naivault.selectOpenVaultPath()
      if (result.vaultPath) {
        setFormState((current) => ({ ...current, vaultPath: result.vaultPath! }))
        setSelectedFileName(extractFileName(result.vaultPath))
      }
    } catch (nextError) {
      setError(errorMessage(nextError))
    } finally {
      setSelectingPath(false)
    }
  }

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    setBusy(true)
    setError(null)
    try {
      await openVault(formState)
      setFormState({ vaultPath: defaultVaultPath, lockMode: 'open', password: '' })
      navigate('/items', { replace: true })
    } catch (nextError) {
      setError(errorMessage(nextError))
    } finally {
      setBusy(false)
    }
  }

  return (
    <LockedFormShell
      title="Open Vault"
      description="Open an explicit `.naivl` file or use the default Documents vault path."
      icon={FolderOpenIcon}
    >
      <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="open-vault-path">Vault file path</FieldLabel>
            <div className="flex flex-col gap-2 sm:flex-row">
              <Input
                className="min-w-0"
                id="open-vault-path"
                value={formState.vaultPath}
                onChange={(event) => setFormState({ ...formState, vaultPath: event.target.value })}
                placeholder={defaultVaultPath}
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
          <LockModeFields
            lockMode={formState.lockMode}
            password={formState.password}
            passwordId="open-password"
            autoComplete="current-password"
            onLockModeChange={(lockMode) => setFormState({ ...formState, lockMode, password: '' })}
            onPasswordChange={(password) => setFormState({ ...formState, password })}
          />
          {error && <FieldError>{error}</FieldError>}
        </FieldGroup>
        <div className="flex items-center justify-between gap-2">
          <Button asChild variant="ghost">
            <NavLink to="/">Cancel</NavLink>
          </Button>
          <Button disabled={busy || !canSubmitOpen(formState)} type="submit">
            {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
            {busy ? 'Opening...' : 'Unlock Vault'}
          </Button>
        </div>
      </form>
    </LockedFormShell>
  )
}

function LockedFormShell({
  title,
  description,
  icon: Icon,
  children
}: {
  title: string
  description: string
  icon: LucideIcon
  children: ReactNode
}): React.JSX.Element {
  return (
    <main className="flex min-h-svh items-center justify-center bg-background p-6">
      <Card className="w-full max-w-xl">
        <CardHeader>
          <div className="flex items-center gap-3">
            <div className="flex size-9 items-center justify-center rounded-lg bg-muted">
              <Icon className="size-[18px]" />
            </div>
            <div className="flex min-w-0 flex-col gap-1">
              <CardTitle>{title}</CardTitle>
              <CardDescription>{description}</CardDescription>
            </div>
          </div>
        </CardHeader>
        <CardContent>{children}</CardContent>
      </Card>
    </main>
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
          onValueChange={(value) => value && onLockModeChange(value as VaultLockMode)}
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
  const labels = ['Too short', 'Weak', 'Fair', 'Strong']
  const colors = [
    'bg-muted',
    'bg-red-500 dark:bg-red-500',
    'bg-amber-500 dark:bg-amber-500',
    'bg-emerald-500 dark:bg-emerald-500'
  ]

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex gap-1" role="presentation" aria-hidden>
        {[1, 2, 3].map((segment) => (
          <div
            key={segment}
            className={
              'h-1.5 flex-1 rounded-full ' + (strength >= segment ? colors[strength] : 'bg-muted')
            }
          />
        ))}
      </div>
      <FieldDescription>Password strength: {labels[strength]}</FieldDescription>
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
