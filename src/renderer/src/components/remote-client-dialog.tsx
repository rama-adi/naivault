import { FormEvent, useEffect, useState } from 'react'
import { Loader2Icon, NetworkIcon } from 'lucide-react'
import { Button } from './ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from './ui/dialog'
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from './ui/field'
import { Input } from './ui/input'

/** Values entered on the splash screen when connecting to a NaiVault web server. */
export interface RemoteClientConnection {
  host: string
  password?: string
}

interface RemoteClientDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  onConnect: (connection: RemoteClientConnection) => Promise<void>
  initialHost?: string
  initialError?: string | null
}

/**
 * Presentational connection dialog. The transport is intentionally supplied by the caller so
 * this component can be used with the native IPC client as well as a browser/web client.
 */
export function RemoteClientDialog({
  open,
  onOpenChange,
  onConnect,
  initialHost = '',
  initialError = null
}: RemoteClientDialogProps): React.JSX.Element {
  const [host, setHost] = useState(initialHost)
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(initialError)

  useEffect(() => {
    if (!open) return
    const timer = window.setTimeout(() => {
      setHost(initialHost)
      setPassword('')
      setError(initialError)
      setBusy(false)
    }, 0)
    return () => window.clearTimeout(timer)
  }, [initialError, initialHost, open])

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    const normalizedHost = host.trim()
    if (!normalizedHost || busy) return

    setBusy(true)
    setError(null)
    try {
      await onConnect({ host: normalizedHost, password: password || undefined })
      onOpenChange(false)
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <NetworkIcon className="size-5" />
            Connect to a NaiVault server
          </DialogTitle>
          <DialogDescription>
            Enter the local or network address shown by the server. The server controls its vault
            settings; this client only receives the access it grants.
          </DialogDescription>
        </DialogHeader>
        <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="remote-client-host">Server address</FieldLabel>
              <Input
                id="remote-client-host"
                value={host}
                onChange={(event) => setHost(event.target.value)}
                placeholder="http://192.168.1.10:45823"
                autoComplete="url"
                autoFocus
                required
                disabled={busy}
              />
              <FieldDescription>
                Include the port when connecting over your network.
              </FieldDescription>
            </Field>
            <Field>
              <FieldLabel htmlFor="remote-client-password">Password (optional)</FieldLabel>
              <Input
                id="remote-client-password"
                type="password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                autoComplete="current-password"
                disabled={busy}
              />
              <FieldDescription>
                If the server requires a vault password, enter it here.
              </FieldDescription>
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
            <Button type="submit" disabled={busy || host.trim().length === 0}>
              {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              {busy ? 'Connecting...' : 'Connect'}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
