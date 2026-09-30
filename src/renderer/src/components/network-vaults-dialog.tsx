import {
  CheckCircle2Icon,
  CheckIcon,
  ChevronRightIcon,
  KeyRoundIcon,
  Loader2Icon,
  NetworkIcon,
  RadarIcon,
  RefreshCwIcon,
  ServerIcon
} from 'lucide-react'
import { FormEvent, useEffect, useId, useRef, useState, type RefObject } from 'react'
import { flushSync } from 'react-dom'
import type {
  ConnectRemoteVaultRequest,
  DiscoveredRemoteVault,
  VaultSession
} from '../../../shared'
import {
  displayAddress,
  openSessionForAddresses,
  tryEachAddress,
  verifyRemoteVault
} from '../lib/remote-vaults'
import { errorMessage, naivaultErrorCode, type CaughtError } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { useOpenVaults } from '../routes/session'
import { closeNetworkVaultsDialog, useNetworkVaultsDialog } from '../stores/network-vaults-dialog'
import { usePrivacyMode } from '../stores/privacy-mode'
import { PrivacyText } from './privacy-text'
import { Badge } from './ui/badge'
import { Button } from './ui/button'
import { Checkbox } from './ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from './ui/dialog'
import { Field, FieldError, FieldGroup, FieldLabel } from './ui/field'
import { Input } from './ui/input'

/** How long a LAN scan listens for announcements. */
const SCAN_TIMEOUT_MS = 2500

type PasswordCheck =
  | { kind: 'idle' }
  | { kind: 'checking' }
  | { kind: 'verified'; endpoint: string }
  | { kind: 'wrong' }
  | { kind: 'unreachable' }
  | { kind: 'failed'; message: string }

type ConnectProgress =
  | { kind: 'idle' }
  | { kind: 'connecting' }
  | { kind: 'opened'; sessionId: string }
  | { kind: 'failed'; message: string }

/** One vault in the list: found by the LAN scan, or entered by address. */
interface NetworkVaultRow {
  /** The scan's instance id, or `manual:<endpoint>` for an entered address. */
  key: string
  /** Best first, as main ranked them. */
  addresses: string[]
  computerName: string
  fileName?: string
  authRequired: boolean
  manual: boolean
  selected: boolean
  /** Held in memory only while the dialog is open; never persisted. */
  password: string
  check: PasswordCheck
  connect: ConnectProgress
}

type ScanState = { kind: 'scanning' } | { kind: 'done' } | { kind: 'failed'; message: string }

/** Mounted once at the app root; the splash and the vault switcher open it through its store. */
export function NetworkVaultsDialogHost(): React.JSX.Element {
  const { open, manualHost, openCount } = useNetworkVaultsDialog()
  return (
    <NetworkVaultsDialog
      key={openCount}
      open={open}
      onOpenChange={(next) => {
        if (!next) closeNetworkVaultsDialog()
      }}
      initialManualHost={manualHost}
    />
  )
}

export function NetworkVaultsDialog({
  open,
  onOpenChange,
  initialManualHost = ''
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  initialManualHost?: string
}): React.JSX.Element {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="gap-3 sm:max-w-lg [&>*]:min-w-0">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <NetworkIcon className="size-5" />
            Network vaults
          </DialogTitle>
          <DialogDescription>
            Open vaults shared by other NaiVault apps on your network. Pick as many as you like.
          </DialogDescription>
        </DialogHeader>
        {/* Inside the content, so every opening scans afresh and forgets typed passwords. */}
        <NetworkVaultsPanel
          initialManualHost={initialManualHost}
          onDone={() => onOpenChange(false)}
        />
      </DialogContent>
    </Dialog>
  )
}

function NetworkVaultsPanel({
  initialManualHost,
  onDone
}: {
  initialManualHost: string
  onDone: () => void
}): React.JSX.Element {
  const { sessions, connectRemote, switchVault } = useOpenVaults()
  const [privacyMode] = usePrivacyMode()
  const [rows, setRows] = useState<NetworkVaultRow[]>([])
  const [scan, setScan] = useState<ScanState>({ kind: 'scanning' })
  const [opening, setOpening] = useState(false)
  const passwordInputs = useRef(new Map<string, HTMLInputElement>())
  const checkboxes = useRef(new Map<string, HTMLButtonElement>())
  const openButton = useRef<HTMLButtonElement>(null)
  const scanToken = useRef(0)

  /** Lists what answers on the LAN; only the newest scan's answer is applied. */
  async function scanNetwork(token: number): Promise<void> {
    try {
      const found = await window.naivault.scanRemoteVaults({ timeoutMs: SCAN_TIMEOUT_MS })
      if (token !== scanToken.current) return
      setRows((current) => mergeScan(current, found))
      setScan({ kind: 'done' })
    } catch (caught) {
      if (token !== scanToken.current) return
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setScan({ kind: 'failed', message: errorMessage(caught as CaughtError) })
    }
  }

  function rescan(): void {
    setScan({ kind: 'scanning' })
    void scanNetwork(++scanToken.current)
  }

  // The panel mounts when the dialog opens (already "scanning"): that opening starts the scan.
  useEffect(() => {
    const tokens = scanToken
    void scanNetwork(++tokens.current)
    return () => {
      tokens.current += 1
    }
  }, [])

  const isOpen = (row: NetworkVaultRow): boolean => isOpenElsewhere(row, sessions)
  const isReady = (row: NetworkVaultRow): boolean => isRowReady(row, sessions)

  const groups = groupRows(rows)
  const ordered = groups.flatMap((group) => group.rows)
  const toOpen = ordered.filter((row) => row.selected && isReady(row))
  const readyUnselected = ordered.filter((row) => !row.selected && isReady(row))

  const updateRow = (key: string, change: (row: NetworkVaultRow) => NetworkVaultRow): void => {
    setRows((current) => current.map((row) => (row.key === key ? change(row) : row)))
  }

  async function checkPassword(row: NetworkVaultRow, advanceFocus: boolean): Promise<void> {
    if (row.check.kind === 'checking' || !row.password) return
    updateRow(row.key, (current) => ({ ...current, check: { kind: 'checking' } }))
    try {
      const verified = await verifyRemoteVault(row.addresses, row.password)
      const next = advanceFocus ? nextUnverifiedRow(ordered, row.key, isOpen) : undefined
      flushSync(() =>
        updateRow(row.key, (current) => ({
          ...current,
          selected: true,
          fileName: current.fileName ?? verified.fileName,
          computerName: current.computerName || verified.computerName || '',
          check: { kind: 'verified', endpoint: verified.endpoint }
        }))
      )
      // The password field is gone now; keep focus somewhere useful instead of on <body>.
      const target = next
        ? passwordInputs.current.get(next.key)
        : advanceFocus
          ? openButton.current
          : checkboxes.current.get(row.key)
      target?.focus()
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const check = passwordCheckFailure(caught as CaughtError)
      flushSync(() => updateRow(row.key, (current) => ({ ...current, check })))
      const input = passwordInputs.current.get(row.key)
      input?.focus()
      input?.select()
    }
  }

  function toggleRow(row: NetworkVaultRow, selected: boolean): void {
    flushSync(() => updateRow(row.key, (current) => ({ ...current, selected })))
    // Picking a vault that still needs its password leads straight to the password field.
    if (selected && row.authRequired && row.check.kind !== 'verified') {
      passwordInputs.current.get(row.key)?.focus()
    }
  }

  function addManualRow(added: NetworkVaultRow): void {
    const next = withManualRow(rows, added)
    flushSync(() => setRows(next.rows))
    checkboxes.current.get(next.key)?.focus()
  }

  async function openSelected(): Promise<void> {
    if (opening || toOpen.length === 0) return
    setOpening(true)
    setRows((current) =>
      current.map((row) =>
        toOpen.some(({ key }) => key === row.key)
          ? { ...row, connect: { kind: 'connecting' } }
          : row
      )
    )
    // Started together (main queues them); each row reports its own outcome as it lands.
    const outcomes = await Promise.all(
      toOpen.map(async (row) => {
        const connect = await connectRow(row, connectRemote)
        updateRow(row.key, (current) => ({ ...current, connect }))
        return connect
      })
    )
    setOpening(false)
    const first = outcomes.find((outcome) => outcome.kind === 'opened')
    if (first?.kind === 'opened') {
      try {
        await switchVault(first.sessionId)
      } catch {
        // It opened; main keeps whichever vault it activated. Nothing to show here.
      }
    }
    if (outcomes.every((outcome) => outcome.kind === 'opened')) onDone()
  }

  const scanning = scan.kind === 'scanning'

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <div className="flex items-center justify-between gap-2">
        <ScanStatus scan={scan} found={rows.length} />
        <Button type="button" variant="ghost" size="xs" onClick={rescan} disabled={scanning}>
          <RefreshCwIcon data-icon="inline-start" className={cn(scanning && 'animate-spin')} />
          Rescan
        </Button>
      </div>
      {scan.kind === 'failed' && <FieldError>{scan.message}</FieldError>}
      <div className="no-scrollbar -mx-1 max-h-[min(24rem,48vh)] overflow-y-auto px-1">
        {rows.length === 0 ? (
          <EmptyNetworkList scanning={scanning} />
        ) : (
          <div className="flex flex-col gap-3">
            {groups.map((group) => (
              <NetworkVaultGroup key={group.name} name={group.name} privacyMode={privacyMode}>
                {group.rows.map((row) => (
                  <NetworkVaultRowItem
                    key={row.key}
                    row={row}
                    alreadyOpen={isOpen(row)}
                    ready={isReady(row)}
                    privacyMode={privacyMode}
                    busy={opening}
                    checkboxRef={(element) => keepElement(checkboxes, row.key, element)}
                    passwordRef={(element) => keepElement(passwordInputs, row.key, element)}
                    onToggle={(selected) => toggleRow(row, selected)}
                    onPasswordChange={(password) =>
                      updateRow(row.key, (current) => ({
                        ...current,
                        password,
                        check: current.check.kind === 'checking' ? current.check : { kind: 'idle' }
                      }))
                    }
                    onCheck={(advanceFocus) => void checkPassword(row, advanceFocus)}
                  />
                ))}
              </NetworkVaultGroup>
            ))}
          </div>
        )}
      </div>
      <ManualAddressSection
        initialHost={initialManualHost}
        disabled={opening}
        onAdd={addManualRow}
      />
      <DialogFooter className="items-center">
        <Button
          type="button"
          variant="ghost"
          disabled={opening || readyUnselected.length === 0}
          onClick={() =>
            setRows((current) =>
              current.map((row) => (isReady(row) ? { ...row, selected: true } : row))
            )
          }
        >
          Select all ready
        </Button>
        <Button
          ref={openButton}
          type="button"
          disabled={opening || toOpen.length === 0}
          onClick={() => void openSelected()}
        >
          {opening && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
          {openButtonLabel(opening, toOpen.length)}
        </Button>
      </DialogFooter>
    </div>
  )
}

function EmptyNetworkList({ scanning }: { scanning: boolean }): React.JSX.Element {
  if (scanning) {
    return (
      <div className="flex flex-col items-center gap-2 rounded-panel border border-dashed px-4 py-8 text-center text-sm text-muted-foreground">
        <Loader2Icon aria-hidden className="size-5 animate-spin" />
        Looking for vaults on this network…
      </div>
    )
  }
  return (
    <div className="flex flex-col items-center gap-2 rounded-panel border border-dashed px-4 py-8 text-center">
      <span className="flex size-9 items-center justify-center rounded-item bg-muted text-muted-foreground">
        <RadarIcon aria-hidden className="size-4.5" />
      </span>
      <p className="text-sm font-medium">No vaults found</p>
      <p className="max-w-xs text-xs text-muted-foreground">
        Make sure both devices are on the same Wi-Fi and the other app&apos;s vault server is
        started with LAN access on. You can also enter its address below.
      </p>
    </div>
  )
}

function NetworkVaultGroup({
  name,
  privacyMode,
  children
}: {
  name: string
  privacyMode: boolean
  children: React.ReactNode
}): React.JSX.Element {
  const headingId = useId()
  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-1.5">
      <h3
        id={headingId}
        className="flex min-w-0 items-center gap-1.5 px-1 font-sans text-[11px] font-medium uppercase tracking-wide text-muted-foreground"
      >
        {privacyMode ? (
          <PrivacyText hidden>{name}</PrivacyText>
        ) : (
          <span className="min-w-0 truncate">{name}</span>
        )}
      </h3>
      <ul className="flex flex-col gap-1.5">{children}</ul>
    </section>
  )
}

function NetworkVaultRowItem({
  row,
  alreadyOpen,
  ready,
  privacyMode,
  busy,
  checkboxRef,
  passwordRef,
  onToggle,
  onPasswordChange,
  onCheck
}: {
  row: NetworkVaultRow
  alreadyOpen: boolean
  ready: boolean
  privacyMode: boolean
  busy: boolean
  checkboxRef: (element: HTMLButtonElement | null) => void
  passwordRef: (element: HTMLInputElement | null) => void
  onToggle: (selected: boolean) => void
  onPasswordChange: (password: string) => void
  onCheck: (advanceFocus: boolean) => void
}): React.JSX.Element {
  const checkboxId = useId()
  const view = rowView(row, alreadyOpen)

  return (
    <li
      className={cn(
        'flex min-w-0 flex-col gap-2 rounded-item border border-border/80 bg-card/60 px-3 py-2.5 transition-[background-color,border-color,opacity] duration-200 ease-soft',
        row.selected && ready && 'border-ring/50 bg-accent/40',
        !view.selectable && 'opacity-70'
      )}
    >
      <div className="flex min-w-0 items-center gap-3">
        {view.selectable ? (
          <Checkbox
            ref={checkboxRef}
            id={checkboxId}
            checked={row.selected}
            disabled={busy}
            onCheckedChange={(checked) => onToggle(checked === true)}
            aria-label={privacyMode ? 'Select this vault' : undefined}
          />
        ) : (
          <span aria-hidden className="size-4 shrink-0" />
        )}
        <RowSummary
          row={row}
          name={view.name}
          address={view.address}
          labelFor={view.selectable ? checkboxId : undefined}
          privacyMode={privacyMode}
          showPasswordBadge={view.needsPassword}
        />
        <RowStatus
          alreadyOpen={alreadyOpen}
          opened={view.opened}
          connecting={row.connect.kind === 'connecting'}
          ready={ready}
        />
      </div>
      {view.needsPassword && (
        <RowPasswordField
          row={row}
          busy={busy}
          accessibleName={privacyMode ? 'this vault' : view.name}
          passwordRef={passwordRef}
          onPasswordChange={onPasswordChange}
          onCheck={onCheck}
        />
      )}
      <RowNotes row={row} showVerified={view.showVerified} />
    </li>
  )
}

interface RowView {
  address: string
  name: string
  opened: boolean
  /** Can be picked: not open already, here or before this dialog. */
  selectable: boolean
  needsPassword: boolean
  showVerified: boolean
}

function rowView(row: NetworkVaultRow, alreadyOpen: boolean): RowView {
  const address = displayAddress(row.addresses[0] ?? '')
  const opened = row.connect.kind === 'opened'
  const selectable = !alreadyOpen && !opened
  const verified = row.check.kind === 'verified'
  return {
    address,
    name: row.fileName || row.computerName || address,
    opened,
    selectable,
    needsPassword: selectable && row.authRequired && !verified,
    showVerified: selectable && row.authRequired && verified
  }
}

/** "Password correct" once checked, and why opening this vault failed. */
function RowNotes({
  row,
  showVerified
}: {
  row: NetworkVaultRow
  showVerified: boolean
}): React.JSX.Element {
  return (
    <>
      {showVerified && (
        <p className="flex items-center gap-1.5 pl-7 text-xs text-secondary">
          <CheckCircle2Icon aria-hidden className="size-3.5" />
          Password correct
        </p>
      )}
      {row.connect.kind === 'failed' && (
        <p role="alert" className="pl-7 text-xs text-destructive">
          {row.connect.message}
        </p>
      )}
    </>
  )
}

/** The icon, name, address and badges of one row. */
function RowSummary({
  row,
  name,
  address,
  labelFor,
  privacyMode,
  showPasswordBadge
}: {
  row: NetworkVaultRow
  name: string
  address: string
  labelFor: string | undefined
  privacyMode: boolean
  showPasswordBadge: boolean
}): React.JSX.Element {
  return (
    <>
      <span
        aria-hidden
        className="flex size-7 shrink-0 items-center justify-center rounded-item bg-muted text-muted-foreground"
      >
        <ServerIcon className="size-3.5" />
      </span>
      <label htmlFor={labelFor} className="min-w-0 flex-1">
        <PrivacyText hidden={privacyMode} className="block text-sm font-medium">
          {name}
        </PrivacyText>
        {address !== name && (
          <PrivacyText hidden={privacyMode} className="block text-xs text-muted-foreground">
            {address}
          </PrivacyText>
        )}
      </label>
      {row.manual && <Badge variant="outline">Added</Badge>}
      {showPasswordBadge && (
        <Badge variant="outline">
          <KeyRoundIcon data-icon="inline-start" />
          Password
        </Badge>
      )}
    </>
  )
}

/** The inline password check for a vault that needs one. */
function RowPasswordField({
  row,
  busy,
  accessibleName,
  passwordRef,
  onPasswordChange,
  onCheck
}: {
  row: NetworkVaultRow
  busy: boolean
  accessibleName: string
  passwordRef: (element: HTMLInputElement | null) => void
  onPasswordChange: (password: string) => void
  onCheck: (advanceFocus: boolean) => void
}): React.JSX.Element {
  const helperId = useId()
  const checking = row.check.kind === 'checking'
  return (
    <div className="flex flex-col gap-1 pl-7">
      <div className="flex items-center gap-2">
        <Input
          ref={passwordRef}
          type="password"
          autoComplete="off"
          aria-label={`Password for ${accessibleName}`}
          aria-invalid={row.check.kind === 'wrong' ? true : undefined}
          aria-describedby={row.check.kind === 'idle' ? undefined : helperId}
          placeholder="Vault password"
          value={row.password}
          readOnly={checking || busy}
          onChange={(event) => onPasswordChange(event.target.value)}
          onKeyDown={(event) => {
            if (event.key !== 'Enter') return
            event.preventDefault()
            onCheck(true)
          }}
        />
        <Button
          type="button"
          variant="outline"
          size="icon"
          aria-label="Check password"
          disabled={busy || row.password.length === 0}
          onClick={() => (checking ? undefined : onCheck(false))}
        >
          {checking ? <Loader2Icon className="animate-spin" /> : <CheckIcon />}
        </Button>
      </div>
      <PasswordHelper id={helperId} check={row.check} onRetry={() => onCheck(false)} />
    </div>
  )
}

function RowStatus({
  alreadyOpen,
  opened,
  connecting,
  ready
}: {
  alreadyOpen: boolean
  opened: boolean
  connecting: boolean
  ready: boolean
}): React.JSX.Element | null {
  if (opened) {
    return (
      <span className="flex items-center gap-1 text-xs text-secondary">
        <CheckCircle2Icon aria-hidden className="size-3.5" />
        Opened
      </span>
    )
  }
  if (alreadyOpen) return <Badge variant="secondary">Already open</Badge>
  if (connecting) {
    return (
      <span className="flex items-center gap-1 text-xs text-muted-foreground">
        <Loader2Icon aria-hidden className="size-3.5 animate-spin" />
        Opening…
      </span>
    )
  }
  if (ready) return <span className="text-xs text-muted-foreground">Ready</span>
  return null
}

function PasswordHelper({
  id,
  check,
  onRetry
}: {
  id: string
  check: PasswordCheck
  onRetry: () => void
}): React.JSX.Element | null {
  switch (check.kind) {
    case 'wrong':
      return (
        <p id={id} className="text-xs text-destructive">
          Wrong password
        </p>
      )
    case 'unreachable':
      return (
        <p id={id} className="flex items-center gap-1 text-xs text-destructive">
          Can&apos;t reach this vault.
          <Button type="button" variant="link" size="xs" className="h-auto p-0" onClick={onRetry}>
            Retry
          </Button>
        </p>
      )
    case 'failed':
      return (
        <p id={id} className="text-xs text-destructive">
          {check.message}
        </p>
      )
    case 'checking':
      return (
        <p id={id} className="text-xs text-muted-foreground">
          Checking…
        </p>
      )
    default:
      return null
  }
}

/** "Enter address": checks a vault by address, then adds it to the list above. */
function ManualAddressSection({
  initialHost,
  disabled,
  onAdd
}: {
  initialHost: string
  disabled: boolean
  onAdd: (row: NetworkVaultRow) => void
}): React.JSX.Element {
  const regionId = useId()
  const [expanded, setExpanded] = useState(initialHost.length > 0)
  const [host, setHost] = useState(initialHost)
  const [password, setPassword] = useState('')
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [passwordInvalid, setPasswordInvalid] = useState(false)
  const passwordInput = useRef<HTMLInputElement>(null)

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    const trimmed = host.trim()
    if (!trimmed || checking) return
    setChecking(true)
    setError(null)
    setPasswordInvalid(false)
    try {
      const verified = await verifyRemoteVault([trimmed], password || undefined)
      onAdd({
        key: `manual:${verified.endpoint}`,
        addresses: [verified.endpoint],
        computerName: verified.computerName ?? '',
        fileName: verified.fileName,
        authRequired: verified.authRequired,
        manual: true,
        selected: true,
        password: verified.authRequired ? password : '',
        check: verified.authRequired
          ? { kind: 'verified', endpoint: verified.endpoint }
          : { kind: 'idle' },
        connect: { kind: 'idle' }
      })
      setHost('')
      setPassword('')
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const failure = caught as CaughtError
      const code = naivaultErrorCode(failure)
      if (code === 'missing_password' || code === 'wrong_password') {
        flushSync(() => {
          setPasswordInvalid(true)
          setError(code === 'missing_password' ? 'This vault needs a password.' : 'Wrong password')
        })
        passwordInput.current?.focus()
        passwordInput.current?.select()
      } else {
        setError(errorMessage(failure))
      }
    } finally {
      setChecking(false)
    }
  }

  return (
    <div className="flex flex-col gap-2 border-t border-border/70 pt-3">
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="self-start"
        aria-expanded={expanded}
        aria-controls={regionId}
        onClick={() => setExpanded((current) => !current)}
      >
        <ChevronRightIcon
          data-icon="inline-start"
          className={cn('transition-transform duration-200 ease-soft', expanded && 'rotate-90')}
        />
        Enter address
      </Button>
      {expanded && (
        <form
          id={regionId}
          className="flex flex-col gap-3 animate-in fade-in-0 slide-in-from-top-1 duration-200 ease-soft"
          onSubmit={handleSubmit}
          aria-busy={checking}
        >
          <FieldGroup className="gap-3 sm:flex-row sm:items-end">
            <Field className="min-w-0 flex-[3]">
              <FieldLabel htmlFor={`${regionId}-host`}>Server address</FieldLabel>
              <Input
                id={`${regionId}-host`}
                value={host}
                onChange={(event) => setHost(event.target.value)}
                placeholder="192.168.1.10:45823"
                autoComplete="url"
                autoFocus={initialHost.length > 0}
                readOnly={checking}
                disabled={disabled}
              />
            </Field>
            <Field className="min-w-0 flex-[2]">
              <FieldLabel htmlFor={`${regionId}-password`}>Password (optional)</FieldLabel>
              <Input
                ref={passwordInput}
                id={`${regionId}-password`}
                type="password"
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                autoComplete="off"
                aria-invalid={passwordInvalid ? true : undefined}
                aria-describedby={error ? `${regionId}-error` : undefined}
                readOnly={checking}
                disabled={disabled}
              />
            </Field>
            <Button
              type="submit"
              variant="outline"
              disabled={disabled || checking || host.trim().length === 0}
            >
              {checking && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              {checking ? 'Checking…' : 'Add'}
            </Button>
          </FieldGroup>
          {error && <FieldError id={`${regionId}-error`}>{error}</FieldError>}
        </form>
      )}
    </div>
  )
}

/** Adds newly found vaults and refreshes known ones, keeping what the user typed or picked. */
function mergeScan(rows: NetworkVaultRow[], found: DiscoveredRemoteVault[]): NetworkVaultRow[] {
  const next = [...rows]
  for (const vault of found) {
    const index = next.findIndex((row) => row.key === vault.instanceId)
    if (index >= 0) {
      next[index] = {
        ...next[index],
        addresses: vault.addresses,
        computerName: vault.computerName,
        fileName: vault.fileName,
        authRequired: vault.authRequired
      }
      continue
    }
    // An address entered by hand already covers this vault.
    const endpoints = normalizedEndpoints(vault.addresses)
    if (next.some((row) => row.manual && rowEndpoints(row).some((value) => endpoints.has(value))))
      continue
    next.push({
      key: vault.instanceId,
      addresses: vault.addresses,
      computerName: vault.computerName,
      fileName: vault.fileName,
      authRequired: vault.authRequired,
      manual: false,
      // A vault without a password is ready as found; pick it by default.
      selected: !vault.authRequired,
      password: '',
      check: { kind: 'idle' },
      connect: { kind: 'idle' }
    })
  }
  return next
}

interface NetworkVaultGroupModel {
  name: string
  rows: NetworkVaultRow[]
}

/** Rows grouped by computer, both sorted by name so rescans do not reshuffle the list. */
function groupRows(rows: NetworkVaultRow[]): NetworkVaultGroupModel[] {
  const byName = new Map<string, NetworkVaultRow[]>()
  for (const row of rows) {
    const name = row.computerName || 'Entered by address'
    byName.set(name, [...(byName.get(name) ?? []), row])
  }
  const compare = (left: string, right: string): number =>
    left.localeCompare(right, undefined, { sensitivity: 'base', numeric: true })
  return [...byName.entries()]
    .sort(([left], [right]) => compare(left, right))
    .map(([name, groupRows]) => ({
      name,
      rows: [...groupRows].sort((left, right) =>
        compare(
          left.fileName ?? left.addresses[0] ?? '',
          right.fileName ?? right.addresses[0] ?? ''
        )
      )
    }))
}

function rowEndpoints(row: NetworkVaultRow): string[] {
  const addresses =
    row.check.kind === 'verified' ? [row.check.endpoint, ...row.addresses] : row.addresses
  return [...normalizedEndpoints(addresses)]
}

function normalizedEndpoints(addresses: readonly string[]): Set<string> {
  return new Set(addresses.map((address) => displayAddress(address)))
}

function connectFailureMessage(error: CaughtError): string {
  const code = naivaultErrorCode(error)
  if (code === 'unreachable_host') return "Can't reach this vault. Check that it is still running."
  if (code === 'wrong_password' || code === 'missing_password')
    return 'The password no longer matches. Check it and try again.'
  return errorMessage(error)
}

function ScanStatus({ scan, found }: { scan: ScanState; found: number }): React.JSX.Element {
  return (
    <p role="status" className="flex items-center gap-1.5 text-xs text-muted-foreground">
      {scan.kind === 'scanning' && <Loader2Icon aria-hidden className="size-3.5 animate-spin" />}
      {scan.kind === 'scanning'
        ? 'Scanning…'
        : scan.kind === 'failed'
          ? 'Scan failed'
          : `${found} ${found === 1 ? 'vault' : 'vaults'} found`}
    </p>
  )
}

function openButtonLabel(opening: boolean, count: number): string {
  if (opening) return 'Opening…'
  if (count === 0) return 'Open vaults'
  return `Open ${count} ${count === 1 ? 'vault' : 'vaults'}`
}

/** For callback refs: keeps `elements.current[key]` pointing at the mounted element. */
function keepElement<Target>(
  elements: RefObject<Map<string, Target>>,
  key: string,
  element: Target | null
): void {
  if (element) elements.current.set(key, element)
  else elements.current.delete(key)
}

/** Open in this app already, other than by this dialog opening it just now. */
function isOpenElsewhere(row: NetworkVaultRow, sessions: readonly VaultSession[]): boolean {
  if (row.connect.kind === 'opened') return false
  return openSessionForAddresses(sessions, rowEndpoints(row)) !== undefined
}

/** Can be opened now: not open yet, and its password (if any) checked. */
function isRowReady(row: NetworkVaultRow, sessions: readonly VaultSession[]): boolean {
  if (row.connect.kind === 'opened' || isOpenElsewhere(row, sessions)) return false
  return !row.authRequired || row.check.kind === 'verified'
}

/** The next row after `key` (wrapping around) that still needs its password checked. */
function nextUnverifiedRow(
  ordered: NetworkVaultRow[],
  key: string,
  isOpen: (row: NetworkVaultRow) => boolean
): NetworkVaultRow | undefined {
  const index = ordered.findIndex((row) => row.key === key)
  const after = [...ordered.slice(index + 1), ...ordered.slice(0, Math.max(index, 0))]
  return after.find(
    (row) =>
      row.authRequired &&
      row.check.kind !== 'verified' &&
      row.connect.kind !== 'opened' &&
      !isOpen(row)
  )
}

function passwordCheckFailure(failure: CaughtError): PasswordCheck {
  const code = naivaultErrorCode(failure)
  if (code === 'wrong_password' || code === 'missing_password') return { kind: 'wrong' }
  if (code === 'unreachable_host') return { kind: 'unreachable' }
  return { kind: 'failed', message: errorMessage(failure) }
}

interface ManualRowUpdate {
  rows: NetworkVaultRow[]
  /** The row the address went to, new or existing. */
  key: string
}

/**
 * The list with an entered address added. An address that belongs to a listed vault updates
 * that row (with the checked password) instead of adding a duplicate.
 */
function withManualRow(rows: NetworkVaultRow[], added: NetworkVaultRow): ManualRowUpdate {
  const endpoints = normalizedEndpoints(added.addresses)
  const existing = rows.find((row) => rowEndpoints(row).some((value) => endpoints.has(value)))
  if (!existing) return { rows: [...rows, added], key: added.key }
  const updated: NetworkVaultRow = {
    ...existing,
    selected: true,
    password: added.password || existing.password,
    check: added.check.kind === 'verified' ? added.check : existing.check,
    connect: existing.connect.kind === 'failed' ? { kind: 'idle' } : existing.connect
  }
  return {
    rows: rows.map((row) => (row.key === existing.key ? updated : row)),
    key: existing.key
  }
}

/** Opens one row's vault in the background, on its checked endpoint or any announced address. */
async function connectRow(
  row: NetworkVaultRow,
  connectRemote: (request: ConnectRemoteVaultRequest) => Promise<VaultSession>
): Promise<ConnectProgress> {
  const addresses = row.check.kind === 'verified' ? [row.check.endpoint] : row.addresses
  try {
    const session = await tryEachAddress(addresses, (host) =>
      connectRemote({
        host,
        activate: false,
        password: row.password || undefined,
        displayName: row.fileName,
        computerName: row.computerName || undefined
      })
    )
    return { kind: 'opened', sessionId: session.id }
  } catch (caught) {
    // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
    return { kind: 'failed', message: connectFailureMessage(caught as CaughtError) }
  }
}
