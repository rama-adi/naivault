import { AlertTriangleIcon, Loader2Icon, LockIcon, NetworkIcon } from 'lucide-react'
import { useEffect, useState } from 'react'
import type { RemoteAccess, VaultServerInfo, VaultSession } from '../../../shared'
import { errorMessage, otherVaultsStayOpen, type CaughtError } from '../lib/session-utils'
import { useOpenVaults } from '../routes/session'
import { LockConfirmDialog } from './lock-confirm-dialog'
import { Alert, AlertDescription } from './ui/alert'
import { Button } from './ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from './ui/card'
import { Field, FieldContent, FieldDescription, FieldGroup, FieldLabel } from './ui/field'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from './ui/select'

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
            <Alert variant="destructive">
              <AlertTriangleIcon />
              <AlertDescription>
                The v1 LAN transport uses HTTP. Use it only on a trusted private network until
                certificate-pinned TLS is available.
              </AlertDescription>
            </Alert>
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
