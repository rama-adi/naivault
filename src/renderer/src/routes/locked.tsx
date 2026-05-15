import { FolderOpenIcon, KeyRoundIcon, PlusIcon, SaveIcon, type LucideIcon } from 'lucide-react'
import { FormEvent, ReactNode, useState } from 'react'
import { Navigate, NavLink, Outlet, useNavigate } from 'react-router-dom'
import type { VaultLockMode } from '../../../shared'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle
} from '../components/ui/card'
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from '../components/ui/field'
import { Input } from '../components/ui/input'
import { Skeleton } from '../components/ui/skeleton'
import {
  canSubmitCreate,
  canSubmitOpen,
  defaultVaultPath,
  errorMessage
} from '../lib/session-utils'
import { type CreateVaultFormState, type OpenVaultFormState, useVaultSession } from './session'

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
      <Card className="w-full max-w-sm">
        <CardHeader>
          <CardTitle>Opening NaiVault</CardTitle>
          <CardDescription>Restoring the active vault session.</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <Skeleton className="h-4 w-2/3" />
          <Skeleton className="h-4 w-full" />
          <Skeleton className="h-4 w-4/5" />
        </CardContent>
      </Card>
    </main>
  )
}

export function LockedSplash(): React.JSX.Element {
  return (
    <main className="flex min-h-svh items-center justify-center bg-background p-6">
      <section className="flex w-full max-w-3xl flex-col gap-5">
        <div className="flex flex-col gap-2">
          <Badge className="w-fit" variant="secondary">
            Locked
          </Badge>
          <h1 className="text-3xl font-semibold tracking-tight">NaiVault</h1>
          <p className="max-w-xl text-sm text-muted-foreground">
            Open an existing encrypted image vault or create a new `.naivl` vault to start browsing.
          </p>
        </div>
        <div className="grid gap-3 md:grid-cols-2">
          <Card>
            <CardHeader>
              <CardTitle>Open Existing Vault</CardTitle>
              <CardDescription>Unlock a `.naivl` file from disk.</CardDescription>
            </CardHeader>
            <CardFooter>
              <Button asChild>
                <NavLink to="/open">
                  <FolderOpenIcon data-icon="inline-start" />
                  Open Vault
                </NavLink>
              </Button>
            </CardFooter>
          </Card>
          <Card>
            <CardHeader>
              <CardTitle>Create New Vault</CardTitle>
              <CardDescription>Set a vault path and choose the lock mode.</CardDescription>
            </CardHeader>
            <CardFooter>
              <Button asChild variant="outline">
                <NavLink to="/create">
                  <PlusIcon data-icon="inline-start" />
                  Create Vault
                </NavLink>
              </Button>
            </CardFooter>
          </Card>
        </div>
      </section>
    </main>
  )
}

export function CreateVaultScreen(): React.JSX.Element {
  const { createVault } = useVaultSession()
  const navigate = useNavigate()
  const [formState, setFormState] = useState<CreateVaultFormState>({
    vaultPath: defaultVaultPath,
    lockMode: 'password',
    password: ''
  })
  const [busy, setBusy] = useState(false)
  const [selectingPath, setSelectingPath] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleSelectPath(): Promise<void> {
    setSelectingPath(true)
    setError(null)
    try {
      const result = await window.naivault.selectCreateVaultPath()
      if (result.vaultPath) {
        setFormState((current) => ({ ...current, vaultPath: result.vaultPath! }))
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
      setFormState({ vaultPath: defaultVaultPath, lockMode: 'password', password: '' })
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
      <form className="flex flex-col gap-5" onSubmit={handleSubmit}>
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
            <FieldDescription>
              Use a `.naivl` path or pick one with the native save dialog.
            </FieldDescription>
          </Field>
          <LockModeFields
            lockMode={formState.lockMode}
            password={formState.password}
            passwordId="create-password"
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
  const [formState, setFormState] = useState<OpenVaultFormState>({
    vaultPath: defaultVaultPath,
    lockMode: 'password',
    password: ''
  })
  const [busy, setBusy] = useState(false)
  const [selectingPath, setSelectingPath] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleSelectPath(): Promise<void> {
    setSelectingPath(true)
    setError(null)
    try {
      const result = await window.naivault.selectOpenVaultPath()
      if (result.vaultPath) {
        setFormState((current) => ({ ...current, vaultPath: result.vaultPath! }))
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
      setFormState({ vaultPath: defaultVaultPath, lockMode: 'password', password: '' })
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
      <form className="flex flex-col gap-5" onSubmit={handleSubmit}>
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
            <FieldDescription>
              Leave the default path to try `Documents/naivault.naivl`, or pick a vault with the
              native open dialog.
            </FieldDescription>
          </Field>
          <LockModeFields
            lockMode={formState.lockMode}
            password={formState.password}
            passwordId="open-password"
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
              <Icon />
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
  onLockModeChange,
  onPasswordChange
}: {
  lockMode: VaultLockMode
  password: string
  passwordId: string
  onLockModeChange: (lockMode: VaultLockMode) => void
  onPasswordChange: (password: string) => void
}): React.JSX.Element {
  return (
    <>
      <Field>
        <FieldLabel>Lock mode</FieldLabel>
        <div className="grid gap-2 sm:grid-cols-2">
          <Button
            aria-pressed={lockMode === 'open'}
            type="button"
            variant={lockMode === 'open' ? 'default' : 'outline'}
            onClick={() => onLockModeChange('open')}
          >
            <FolderOpenIcon data-icon="inline-start" />
            Open
          </Button>
          <Button
            aria-pressed={lockMode === 'password'}
            type="button"
            variant={lockMode === 'password' ? 'default' : 'outline'}
            onClick={() => onLockModeChange('password')}
          >
            <KeyRoundIcon data-icon="inline-start" />
            Password
          </Button>
        </div>
      </Field>
      {lockMode === 'password' && (
        <Field>
          <FieldLabel htmlFor={passwordId}>Password</FieldLabel>
          <Input
            id={passwordId}
            value={password}
            onChange={(event) => onPasswordChange(event.target.value)}
            type="password"
            autoComplete="current-password"
            required
          />
        </Field>
      )}
    </>
  )
}
