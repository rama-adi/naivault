import { FormEvent, useEffect, useState } from 'react'
import { Loader2Icon, NetworkIcon, RadarIcon, ServerIcon } from 'lucide-react'
import type { DiscoveredRemoteVault } from '../../../shared'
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
  /**
   * Optional LAN discovery transport. When supplied, a scan control lists the
   * vault servers that answer; picking one fills the address field.
   */
  onScan?: () => Promise<DiscoveredRemoteVault[]>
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
  initialError = null,
  onScan
}: RemoteClientDialogProps): React.JSX.Element {
  const [host, setHost] = useState(initialHost)
  const [password, setPassword] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(initialError)
  const [scanning, setScanning] = useState(false)
  const [scanResults, setScanResults] = useState<DiscoveredRemoteVault[] | null>(null)
  const [scanError, setScanError] = useState<string | null>(null)

  useEffect(() => {
    if (!open) return
    const timer = window.setTimeout(() => {
      setHost(initialHost)
      setPassword('')
      setError(initialError)
      setBusy(false)
      setScanning(false)
      setScanResults(null)
      setScanError(null)
    }, 0)
    return () => window.clearTimeout(timer)
  }, [initialError, initialHost, open])

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    const normalizedHost = host.trim()
    if (!normalizedHost || busy) return

    // A discovered server lists every address it announced; if the preferred one does not
    // answer (VPN or VM-bridge address), fall back to the others before giving up.
    const discovered = scanResults?.find((vault) => vault.addresses.includes(normalizedHost))
    const candidates = discovered
      ? [normalizedHost, ...discovered.addresses.filter((address) => address !== normalizedHost)]
      : [normalizedHost]

    setBusy(true)
    setError(null)
    try {
      for (const [index, candidate] of candidates.entries()) {
        try {
          await onConnect({ host: candidate, password: password || undefined })
          onOpenChange(false)
          return
        } catch (caught) {
          const unreachable =
            caught instanceof Object && 'code' in caught && caught.code === 'unreachable_host'
          if (!unreachable || index === candidates.length - 1) throw caught
        }
      }
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setBusy(false)
    }
  }

  async function handleScan(): Promise<void> {
    if (!onScan || scanning || busy) return
    setScanning(true)
    setScanError(null)
    try {
      setScanResults(await onScan())
    } catch (caught) {
      setScanResults(null)
      setScanError(caught instanceof Error ? caught.message : String(caught))
    } finally {
      setScanning(false)
    }
  }

  function pickAddress(address: string): void {
    if (busy) return
    setHost(address)
    setError(null)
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
                Include the port when connecting over your network, or scan below.
              </FieldDescription>
            </Field>
            {onScan && (
              <Field>
                <Button
                  type="button"
                  variant="outline"
                  onClick={handleScan}
                  disabled={busy || scanning}
                >
                  {scanning && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
                  {!scanning && <RadarIcon data-icon="inline-start" />}
                  {scanning ? 'Scanning the local network...' : 'Scan local network'}
                </Button>
                {scanError && <FieldError>{scanError}</FieldError>}
                {scanResults !== null && scanResults.length === 0 && (
                  <FieldDescription>
                    No vault servers answered. Make sure LAN access is open on the other device, or
                    enter the address manually.
                  </FieldDescription>
                )}
                {scanResults !== null && scanResults.length > 0 && (
                  <div
                    className="flex flex-col gap-1"
                    role="listbox"
                    aria-label="Discovered vault servers"
                  >
                    {scanResults.map((vault) => {
                      const address = vault.addresses[0]
                      const ip = address.replace(/^https?:\/\//, '').replace(/:\d+$/, '')
                      return (
                        <button
                          key={vault.instanceId}
                          type="button"
                          role="option"
                          aria-selected={vault.addresses.includes(host)}
                          onClick={() => pickAddress(address)}
                          title={vault.addresses.join('\n')}
                          className="flex items-center gap-2 rounded-md border border-ring px-3 py-2 text-left text-sm hover:bg-accent disabled:opacity-50"
                          disabled={busy}
                        >
                          <ServerIcon className="size-4 shrink-0 text-muted-foreground" />
                          <span className="flex min-w-0 flex-col">
                            <span className="truncate">
                              {vault.computerName} ({ip})
                            </span>
                            <span className="truncate text-xs text-muted-foreground">
                              {vault.fileName ?? 'Vault'}
                              {vault.authRequired ? ' (password protected)' : ''}
                            </span>
                          </span>
                        </button>
                      )
                    })}
                    <FieldDescription>
                      Pick a server to fill its address, then connect below.
                    </FieldDescription>
                  </div>
                )}
              </Field>
            )}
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
