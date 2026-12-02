import { FolderOpenIcon, Loader2Icon } from 'lucide-react'
import { FormEvent, useEffect, useState } from 'react'
import {
  defaultVaultPath,
  errorMessage,
  isMissingPasswordError,
  vaultName,
  type CaughtError
} from '../../lib/session-utils'
import { useVaultSession } from '../../routes/session'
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

/** Opens a vault file by path. The opened vault becomes the active one. */
export function OpenVaultDialog({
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
  onOpened?: (needsMigration?: boolean) => void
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
      const session = await openVault({
        vaultPath,
        lockMode: requirePassword ? 'password' : 'open',
        password: requirePassword ? password : ''
      })
      onOpenChange(false)
      onOpened?.(session.needsMigration)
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
            Open a `.nvlhd` vault (or an older `.naivl`, which NaiVault upgrades) or use the default
            Documents vault path.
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
