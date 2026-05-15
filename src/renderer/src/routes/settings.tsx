import { LockIcon } from 'lucide-react'
import { useState } from 'react'
import { useNavigate } from 'react-router-dom'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger
} from '../components/ui/dialog'
import { cn } from '../lib/utils'
import { errorMessage, formatDate, lockModeLabel, vaultName } from '../lib/session-utils'
import { useVaultSession } from './session'

export function SettingsPage(): React.JSX.Element {
  const { lockVault, session } = useVaultSession()
  const navigate = useNavigate()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleLock(): Promise<void> {
    setBusy(true)
    setError(null)
    try {
      await lockVault()
      navigate('/', { replace: true })
    } catch (nextError) {
      setError(errorMessage(nextError))
    } finally {
      setBusy(false)
    }
  }

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-col gap-4">
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold tracking-tight">Vault Settings</h1>
        <p className="text-sm text-muted-foreground">
          Session and lock state for the active vault.
        </p>
      </div>
      <div className="grid gap-4 lg:grid-cols-[1fr_18rem]">
        <Card>
          <CardHeader>
            <CardTitle>Vault</CardTitle>
            <CardDescription>Current main-process session metadata.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            <SettingsRow label="Name" value={vaultName(session?.vaultPath)} />
            <SettingsRow label="Location" value={session?.vaultPath ?? 'No active vault'} />
            <SettingsRow label="Status" value="Unlocked" badge />
            <SettingsRow label="Lock mode" value={lockModeLabel(session?.lockMode)} />
            <SettingsRow label="Opened" value={formatDate(session?.openedAt)} />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Lock Vault</CardTitle>
            <CardDescription>Close the native session and clear renderer state.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            {error && <p className="text-sm text-destructive">{error}</p>}
            <Dialog>
              <DialogTrigger asChild>
                <Button variant="destructive">
                  <LockIcon data-icon="inline-start" />
                  Lock Vault
                </Button>
              </DialogTrigger>
              <DialogContent>
                <DialogHeader>
                  <DialogTitle>Lock this vault?</DialogTitle>
                  <DialogDescription>
                    This closes the main-process vault session, clears loaded categories, and
                    returns to the locked splash.
                  </DialogDescription>
                </DialogHeader>
                <div className="flex justify-end gap-2">
                  <Button disabled={busy} variant="destructive" onClick={handleLock}>
                    {busy ? 'Locking...' : 'Lock Vault'}
                  </Button>
                </div>
              </DialogContent>
            </Dialog>
          </CardContent>
        </Card>
      </div>
    </section>
  )
}

function SettingsRow({
  label,
  value,
  badge = false
}: {
  label: string
  value: string
  badge?: boolean
}): React.JSX.Element {
  return (
    <div className="grid gap-1 text-sm sm:grid-cols-[8rem_1fr] sm:items-center">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className={cn('min-w-0 truncate font-medium', badge && 'font-normal')}>
        {badge ? <Badge variant="secondary">{value}</Badge> : value}
      </dd>
    </div>
  )
}
