import { LockIcon } from 'lucide-react'
import { ReactNode, useState } from 'react'
import { useNavigate } from 'react-router-dom'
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
  triggerAriaLabel
}: {
  trigger: ReactNode
  triggerAriaLabel?: string
}): React.JSX.Element {
  const { lockVault } = useVaultSession()
  const navigate = useNavigate()
  const [open, setOpen] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleLock(): Promise<void> {
    setBusy(true)
    setError(null)
    try {
      await lockVault()
      setOpen(false)
      navigate('/', { replace: true })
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
          <AlertDialogTitle>Lock this vault?</AlertDialogTitle>
          <AlertDialogDescription>
            Locks the vault and returns to the splash screen. All loaded images and categories will
            be cleared.
          </AlertDialogDescription>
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
            {busy ? 'Locking...' : 'Lock Vault'}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
