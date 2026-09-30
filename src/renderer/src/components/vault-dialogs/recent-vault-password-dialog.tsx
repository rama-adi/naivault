import { Loader2Icon } from 'lucide-react'
import { FormEvent, useEffect, useState } from 'react'
import { errorMessage, vaultName, type CaughtError } from '../../lib/session-utils'
import { useVaultSession } from '../../routes/session'
import { usePrivacyMode } from '../../stores/privacy-mode'
import { Button } from '../ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '../ui/dialog'
import { Field, FieldError, FieldGroup, FieldLabel } from '../ui/field'
import { Input } from '../ui/input'

/** Asks for the master password of a recent vault that turned out to be password protected. */
export function RecentVaultPasswordDialog({
  open,
  vaultPath,
  onOpenChange,
  onOpened
}: {
  open: boolean
  vaultPath: string | null
  onOpenChange: (open: boolean) => void
  onOpened?: (needsMigration?: boolean) => void
}): React.JSX.Element {
  const { openVault } = useVaultSession()
  const [privacyMode] = usePrivacyMode()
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
      onOpened?.(session.needsMigration)
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(nextError as CaughtError))
      setPassword('')
    } finally {
      setBusy(false)
    }
  }

  const displayName = vaultPath && !privacyMode ? vaultName(vaultPath) : ''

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
