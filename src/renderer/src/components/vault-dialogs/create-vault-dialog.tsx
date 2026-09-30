import { FolderOpenIcon, KeyRoundIcon, Loader2Icon, SaveIcon } from 'lucide-react'
import { FormEvent, useEffect, useState } from 'react'
import type { VaultLockMode } from '../../../../shared'
import {
  canSubmitCreate,
  defaultVaultPath,
  errorMessage,
  vaultName,
  type CaughtError
} from '../../lib/session-utils'
import { useVaultSession, type CreateVaultFormState } from '../../routes/session'
import { Button } from '../ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '../ui/dialog'
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from '../ui/field'
import { Input } from '../ui/input'
import { ToggleGroup, ToggleGroupItem } from '../ui/toggle-group'

const PASSWORD_STRENGTH_LABELS = ['Too short', 'Weak', 'Fair', 'Strong']
const PASSWORD_STRENGTH_COLORS = ['bg-muted', 'bg-destructive', 'bg-ring', 'bg-secondary']

/** Creates a vault file. The created vault becomes the active one. */
export function CreateVaultDialog({
  open,
  onOpenChange,
  onCreated
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  onCreated?: () => void
}): React.JSX.Element {
  const { createVault } = useVaultSession()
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
        setSelectedFileName(vaultName(result.vaultPath))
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
      onCreated?.()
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
