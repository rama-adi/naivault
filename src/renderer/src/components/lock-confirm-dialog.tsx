import { LockIcon } from 'lucide-react'
import { ReactNode, useState } from 'react'
import { errorMessage, lockVaultDescription, type CaughtError } from '../lib/session-utils'
import { vaultLabel } from '../lib/vault-identity'
import { useOpenVaults, useVaultSession } from '../routes/session'
import { usePrivacyMode } from '../stores/privacy-mode'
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
} from './ui/alert-dialog'
import { Button } from './ui/button'

/**
 * Confirms locking the active vault. Without an explicit `title`/`description` the copy
 * follows how many vaults are open: with others open it names the vault, says the others
 * stay open, and offers "Lock all" as well.
 */
export function LockConfirmDialog({
  trigger,
  triggerAriaLabel,
  title,
  description,
  confirmLabel = 'Lock Vault',
  onConfirm
}: {
  trigger: ReactNode
  triggerAriaLabel?: string
  title?: string
  description?: string
  confirmLabel?: string
  /** Defaults to locking the active vault. */
  onConfirm?: () => Promise<void>
}): React.JSX.Element {
  const { lockVault } = useVaultSession()
  const { sessions, activeSession, closeAllVaults } = useOpenVaults()
  const [privacyMode] = usePrivacyMode()
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const others = sessions.filter((session) => session.id !== activeSession?.id).length
  const defaultCopy = title === undefined && description === undefined
  const offerLockAll = defaultCopy && others > 0
  const shownTitle =
    title ??
    (others > 0 && activeSession && !privacyMode
      ? `Lock ${vaultLabel(activeSession)}?`
      : 'Lock this vault?')
  const shownDescription = description ?? lockVaultDescription(others)

  async function run(action: () => Promise<void>): Promise<void> {
    setBusy(true)
    setError(null)
    try {
      await action()
      // No navigation here: another open vault may take over (the route follows it), and
      // when none is left the unlocked-route guard returns to the splash.
      setOpen(false)
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(nextError as CaughtError))
    } finally {
      setBusy(false)
    }
  }

  return (
    <AlertDialog open={open} onOpenChange={setOpen}>
      <AlertDialogTrigger asChild aria-label={triggerAriaLabel}>
        {trigger}
      </AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle className="min-w-0 break-words">{shownTitle}</AlertDialogTitle>
          <AlertDialogDescription>{shownDescription}</AlertDialogDescription>
        </AlertDialogHeader>
        {error && <p className="text-sm text-destructive">{error}</p>}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy}>Cancel</AlertDialogCancel>
          {offerLockAll && (
            <Button
              type="button"
              variant="outline"
              disabled={busy}
              onClick={() => void run(closeAllVaults)}
            >
              Lock all
            </Button>
          )}
          <AlertDialogAction
            variant="destructive"
            disabled={busy}
            onClick={(event) => {
              event.preventDefault()
              void run(onConfirm ?? lockVault)
            }}
          >
            <LockIcon data-icon="inline-start" />
            {busy ? 'Locking...' : confirmLabel}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
