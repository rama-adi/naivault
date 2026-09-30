import { Loader2Icon } from 'lucide-react'
import { FormEvent, useRef, useState } from 'react'
import { flushSync } from 'react-dom'
import type { VaultSession } from '../../../../shared'
import { errorMessage, naivaultErrorCode, type CaughtError } from '../../lib/session-utils'
import { vaultLabel } from '../../lib/vault-identity'
import { useOpenVaults, useVaultSession } from '../../routes/session'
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

/**
 * Unlocks a hosted vault that "Lock this app" locked. With `session` it unlocks that vault;
 * without one it unlocks the only locked vault, as before several could be open.
 */
export function UnlockHostedDialog({
  open,
  onOpenChange,
  session,
  onUnlocked
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  session: VaultSession | null
  onUnlocked?: () => void
}): React.JSX.Element {
  const [privacyMode] = usePrivacyMode()
  const name = session && !privacyMode ? vaultLabel(session) : null

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle className="min-w-0 truncate">
            {name ? `Unlock ${name}` : 'Unlock Hosted Vault'}
          </DialogTitle>
          <DialogDescription>
            Use this hosted vault in this app again. Its LAN access resumes as it was before you
            locked it.
          </DialogDescription>
        </DialogHeader>
        {/* Inside the content, so every opening starts with an empty password and no error. */}
        <UnlockHostedForm
          sessionId={session?.id ?? null}
          onCancel={() => onOpenChange(false)}
          onUnlocked={() => {
            onOpenChange(false)
            onUnlocked?.()
          }}
        />
      </DialogContent>
    </Dialog>
  )
}

function UnlockHostedForm({
  sessionId,
  onCancel,
  onUnlocked
}: {
  sessionId: string | null
  onCancel: () => void
  onUnlocked: () => void
}): React.JSX.Element {
  const openVaults = useOpenVaults()
  const { unlockHosted } = useVaultSession()
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const passwordInput = useRef<HTMLInputElement>(null)

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    if (busy) return
    setBusy(true)
    setError(null)
    try {
      if (sessionId) await openVaults.unlockHosted(sessionId, password)
      else await unlockHosted(password)
      onUnlocked()
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const failure = caught as CaughtError
      flushSync(() => {
        setError(
          naivaultErrorCode(failure) === 'missing_password'
            ? 'This vault is password protected. Enter its password to unlock it.'
            : errorMessage(failure)
        )
        setBusy(false)
      })
      passwordInput.current?.focus()
      passwordInput.current?.select()
    }
  }

  return (
    <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="hosted-vault-password">Vault password (optional)</FieldLabel>
          <Input
            ref={passwordInput}
            id="hosted-vault-password"
            type="password"
            value={password}
            onChange={(event) => setPassword(event.target.value)}
            autoComplete="current-password"
            autoFocus
            readOnly={busy}
            aria-invalid={error ? true : undefined}
            aria-describedby={error ? 'hosted-vault-password-error' : undefined}
          />
        </Field>
        {error && <FieldError id="hosted-vault-password-error">{error}</FieldError>}
      </FieldGroup>
      <DialogFooter>
        <Button type="button" variant="ghost" disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button type="submit" disabled={busy}>
          {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
          {busy ? 'Unlocking...' : 'Unlock'}
        </Button>
      </DialogFooter>
    </form>
  )
}
