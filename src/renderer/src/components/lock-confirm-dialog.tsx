import { LockIcon } from 'lucide-react'
import { ReactNode, useState } from 'react'
import { errorMessage, type CaughtError } from '../lib/session-utils'
import { useVaultSession } from '../routes/session'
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

export function LockConfirmDialog({
  trigger,
  triggerAriaLabel,
  title = 'Lock this vault?',
  description = 'Locks the vault and returns to the splash screen. All loaded images and categories will be cleared.',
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
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleLock(): Promise<void> {
    setBusy(true)
    setError(null)
    try {
      await (onConfirm ?? lockVault)()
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
          <AlertDialogTitle>{title}</AlertDialogTitle>
          <AlertDialogDescription>{description}</AlertDialogDescription>
        </AlertDialogHeader>
        {error && <p className="text-sm text-destructive">{error}</p>}
        <AlertDialogFooter>
          <AlertDialogCancel disabled={busy}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={busy}
            onClick={(event) => {
              event.preventDefault()
              void handleLock()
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
