import {
  AlertTriangleIcon,
  Loader2Icon,
  LockIcon,
  NetworkIcon,
  ShieldCheckIcon
} from 'lucide-react'
import { useEffect, useId, useState } from 'react'
import type {
  PairedDevice,
  PairingStatus,
  RemoteAccess,
  ServerAuthMode,
  VaultServerInfo,
  VaultSession
} from '../../../shared'
import {
  errorMessage,
  formatDate,
  otherVaultsStayOpen,
  type CaughtError
} from '../lib/session-utils'
import { useOpenVaults } from '../routes/session'
import { LockConfirmDialog } from './lock-confirm-dialog'
import { Alert, AlertDescription } from './ui/alert'
import { Button } from './ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from './ui/card'
import { Checkbox } from './ui/checkbox'
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel
} from './ui/field'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from './ui/select'

/** The pairing code rotates every minute; polling once a second keeps the countdown honest. */
const PAIRING_POLL_MS = 1_000
/** Devices only change when one pairs (the code also rotates then) or is removed here. */
const DEVICES_POLL_MS = 5_000

export function ServerAccessCard({
  session,
  onLock
}: {
  session: VaultSession | null
  onLock: () => Promise<void>
}): React.JSX.Element | null {
  const [server, setServer] = useState<VaultServerInfo | null>(null)
  const { sessions } = useOpenVaults()
  const others = sessions.filter((open) => open.id !== session?.id).length
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const hostedId = session && session.source !== 'remote' ? session.id : null
  const [pairing, setPairing] = usePairingStatus(hostedId, server?.lanEnabled === true)

  useEffect(() => {
    if (
      !session ||
      session.source === 'remote' ||
      !('getVaultServer' in window.naivault) ||
      !(window.naivault.getVaultServer instanceof Function)
    ) {
      return undefined
    }
    let cancelled = false
    window.naivault
      .getVaultServer({ sessionId: session.id })
      .then((info) => {
        if (!cancelled) setServer(info)
      })
      .catch(() => {
        if (!cancelled) setServer(null)
      })
    return () => {
      cancelled = true
    }
  }, [session])

  if (!session || session.source === 'remote') return null
  const sessionId = session.id

  async function toggle(): Promise<void> {
    if (busy) return
    setBusy(true)
    setError(null)
    try {
      setServer(
        server?.lanEnabled
          ? await window.naivault.stopVaultServer({ sessionId })
          : await window.naivault.startVaultServer({
              sessionId,
              defaultAccess: server?.defaultAccess ?? 'read'
            })
      )
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
    } finally {
      setBusy(false)
    }
  }

  async function updateAccess(access: RemoteAccess): Promise<void> {
    if (!server || busy) return
    setBusy(true)
    setError(null)
    try {
      setServer(
        await window.naivault.updateVaultServerAccess({
          sessionId,
          defaultAccess: access,
          itemRules: server.itemRules
        })
      )
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
    } finally {
      setBusy(false)
    }
  }

  async function setPairingRequired(required: boolean): Promise<void> {
    if (busy) return
    setBusy(true)
    setError(null)
    try {
      setPairing(await window.naivault.setPairingRequired({ sessionId, required }))
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-2">
          <NetworkIcon className="size-5" /> LAN Access
        </CardTitle>
        <CardDescription>
          This vault is already available locally on this device. Open it to your LAN to let trusted
          devices read it; no cloud service is involved.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {error && (
          <Alert variant="destructive">
            <AlertTriangleIcon />
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <div className="flex flex-wrap items-center gap-3">
          <Button onClick={() => void toggle()} disabled={busy}>
            {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
            {server?.lanEnabled ? 'Close LAN access' : 'Open to LAN'}
          </Button>
          <span className="text-sm text-muted-foreground">
            {server?.lanEnabled ? 'Open to LAN' : 'Local only'}
          </span>
        </div>
        {server?.lanEnabled && (
          <div className="flex flex-col gap-4">
            <TransportNotice mode={authModeOf(server, pairing)} />
            <FieldGroup>
              <Field orientation="horizontal">
                <FieldLabel>Local address</FieldLabel>
                <FieldContent>
                  <p className="select-text font-mono text-xs">
                    {server.localAddress ?? 'Unavailable'}
                  </p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Network address</FieldLabel>
                <FieldContent>
                  <div className="flex flex-col gap-1">
                    {server.networkAddresses.map((address) => (
                      <p key={address} className="select-text font-mono text-xs">
                        {address}
                      </p>
                    ))}
                  </div>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Discoverable as</FieldLabel>
                <FieldContent>
                  <p className="select-text font-mono text-xs">
                    {server.discoverableAs ?? 'Unavailable'}
                  </p>
                  <FieldDescription>
                    The name other devices see when they scan the local network for vaults.
                  </FieldDescription>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Default access</FieldLabel>
                <FieldContent>
                  <Select
                    value={server.defaultAccess}
                    disabled={busy}
                    onValueChange={(value) => {
                      // SAFETY: Radix Select emits the SelectItem string values declared below, all valid RemoteAccess.
                      void updateAccess(value as RemoteAccess)
                    }}
                  >
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="none">No access</SelectItem>
                      <SelectItem value="read">Read only</SelectItem>
                      <SelectItem value="write">Read/write policy</SelectItem>
                    </SelectContent>
                  </Select>
                  <FieldDescription>
                    Read/write lets other devices add or remove images on this vault over the
                    network. Keep Read only if other devices should just browse.
                  </FieldDescription>
                </FieldContent>
              </Field>
              {pairing?.available && (
                <>
                  <PairingFields
                    status={pairing}
                    busy={busy}
                    onRequiredChange={(required) => void setPairingRequired(required)}
                  />
                  <PairedDevices
                    sessionId={sessionId}
                    required={pairing.required}
                    code={pairing.code}
                    busy={busy}
                  />
                </>
              )}
              <div className="flex flex-wrap items-center gap-3 pt-2">
                <LockConfirmDialog
                  title="Lock this app?"
                  description={
                    others > 0
                      ? `Locks this vault in this app and closes its access for other devices until you unlock it again. ${otherVaultsStayOpen(others)}`
                      : 'Locks this app and closes vault access for other devices until you unlock it again.'
                  }
                  confirmLabel="Lock this app"
                  onConfirm={onLock}
                  trigger={
                    <Button variant="destructive" disabled={busy}>
                      <LockIcon data-icon="inline-start" />
                      Lock this app
                    </Button>
                  }
                />
                <FieldDescription>
                  {others > 0
                    ? 'Locks this vault here and closes its access for other devices until you unlock it. Your other open vaults stay open.'
                    : 'Locks this app and closes vault access for other devices until you unlock.'}
                </FieldDescription>
              </div>
            </FieldGroup>
          </div>
        )}
      </CardContent>
    </Card>
  )
}

/**
 * The pairing switch of a hosted vault and, while it is on, the current code. Loads once, then
 * polls about once a second while pairing is on, LAN access is open and the window is visible,
 * so the countdown stays current and a used code is replaced on screen. Null until known, and
 * for backends without pairing.
 */
function usePairingStatus(
  sessionId: string | null,
  lanEnabled: boolean
): [PairingStatus | null, (status: PairingStatus) => void] {
  const [status, setStatus] = useState<PairingStatus | null>(null)
  const polling = lanEnabled && status?.required === true

  useEffect(() => {
    if (!sessionId) return undefined
    let cancelled = false
    const load = (): Promise<void> =>
      window.naivault.getPairingStatus({ sessionId }).then(
        (next) => {
          if (!cancelled) setStatus(next)
        },
        () => {
          // Keep the last known status; the next poll tries again.
        }
      )
    void load()
    if (!polling) {
      return () => {
        cancelled = true
      }
    }
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, PAIRING_POLL_MS)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
  }, [sessionId, polling])

  return [status, setStatus]
}

function authModeOf(server: VaultServerInfo, pairing: PairingStatus | null): ServerAuthMode {
  // The pairing switch changes the mode without a server restart, so it wins once known.
  if (server.authMode === 'password' || !pairing?.available) return server.authMode
  return pairing.required ? 'pairing' : 'open'
}

/** What protects this vault on the network, per login mode. */
function TransportNotice({ mode }: { mode: ServerAuthMode }): React.JSX.Element {
  if (mode === 'open') {
    return (
      <Alert variant="warning">
        <AlertTriangleIcon />
        <AlertDescription>
          Encrypted, but anyone on your network can connect. Set a vault password or turn on
          pairing.
        </AlertDescription>
      </Alert>
    )
  }
  return (
    <Alert>
      <ShieldCheckIcon />
      <AlertDescription>
        {mode === 'password'
          ? 'Encrypted with your vault password. The password never leaves this device.'
          : 'Encrypted. New devices need the pairing code shown here.'}
      </AlertDescription>
    </Alert>
  )
}

function PairingFields({
  status,
  busy,
  onRequiredChange
}: {
  status: PairingStatus
  busy: boolean
  onRequiredChange: (required: boolean) => void
}): React.JSX.Element {
  const toggleId = useId()
  const codeId = useId()
  return (
    <>
      <Field orientation="horizontal" data-disabled={busy}>
        <Checkbox
          id={toggleId}
          checked={status.required}
          disabled={busy}
          onCheckedChange={(checked) => onRequiredChange(checked === true)}
        />
        <FieldContent>
          <FieldLabel htmlFor={toggleId}>Require pairing code</FieldLabel>
          <FieldDescription>
            New devices enter a code shown here once; after that they connect on their own. Turning
            this on disconnects the devices connected now.
          </FieldDescription>
        </FieldContent>
      </Field>
      {status.required && status.code && (
        <Field orientation="horizontal">
          <FieldLabel htmlFor={codeId}>Pairing code</FieldLabel>
          <FieldContent>
            <output
              id={codeId}
              className="select-text font-mono text-xl font-semibold tracking-[0.3em] tabular-nums"
            >
              {status.code}
            </output>
            <FieldDescription>{codeLifetime(status.expiresInMs)}</FieldDescription>
          </FieldContent>
        </Field>
      )}
    </>
  )
}

function codeLifetime(expiresInMs: number | undefined): string {
  if (expiresInMs === undefined) return 'Each code works once.'
  const seconds = Math.max(0, Math.ceil(expiresInMs / 1000))
  return `New code in ${seconds} s. Each code works once.`
}

/**
 * Devices that paired with this vault, with Remove. Reloads whenever the code changes (a
 * device that pairs uses it up) and every few seconds while pairing is on.
 */
function PairedDevices({
  sessionId,
  required,
  code,
  busy
}: {
  sessionId: string
  required: boolean
  code: string | undefined
  busy: boolean
}): React.JSX.Element | null {
  const [devices, setDevices] = useState<PairedDevice[] | null>(null)
  const [removing, setRemoving] = useState<string | null>(null)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    let cancelled = false
    const load = (): Promise<void> =>
      window.naivault.listPairedDevices({ sessionId }).then(
        (next) => {
          if (!cancelled) setDevices(next)
        },
        () => {
          // Keep the last list; the next refresh tries again.
        }
      )
    void load()
    if (!required) {
      return () => {
        cancelled = true
      }
    }
    const timer = window.setInterval(() => {
      if (document.visibilityState === 'visible') void load()
    }, DEVICES_POLL_MS)
    return () => {
      cancelled = true
      window.clearInterval(timer)
    }
    // `code` is a refresh trigger: it rotates when a device pairs.
  }, [sessionId, required, code])

  async function remove(device: PairedDevice): Promise<void> {
    if (removing) return
    setRemoving(device.id)
    setError(null)
    try {
      await window.naivault.removePairedDevice({ sessionId, deviceId: device.id })
      setDevices((current) => current?.filter((candidate) => candidate.id !== device.id) ?? null)
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
    } finally {
      setRemoving(null)
    }
  }

  if (!devices || (devices.length === 0 && !required)) return null
  return (
    <Field orientation="horizontal">
      <FieldLabel>Paired devices</FieldLabel>
      <FieldContent>
        {devices.length === 0 ? (
          <FieldDescription>No devices have paired yet.</FieldDescription>
        ) : (
          <ul aria-label="Paired devices" className="flex flex-col gap-1.5">
            {devices.map((device) => (
              <li
                key={device.id}
                className="flex min-w-0 items-center gap-3 rounded-item border border-border/80 px-3 py-2"
              >
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm font-medium" title={device.name}>
                    {device.name}
                  </p>
                  <p className="text-xs text-muted-foreground">
                    Paired {formatDate(device.pairedAt)} ·{' '}
                    {device.lastSeenAt
                      ? `Last seen ${formatDate(device.lastSeenAt)}`
                      : 'Not seen since pairing'}
                  </p>
                </div>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  aria-label={`Remove ${device.name}`}
                  disabled={busy || removing !== null}
                  onClick={() => void remove(device)}
                >
                  {removing === device.id && (
                    <Loader2Icon className="animate-spin" data-icon="inline-start" />
                  )}
                  Remove
                </Button>
              </li>
            ))}
          </ul>
        )}
        <FieldDescription>
          Remove signs a device out. While pairing is on, it needs a new code to connect again.
        </FieldDescription>
        {error && <FieldError>{error}</FieldError>}
      </FieldContent>
    </Field>
  )
}
