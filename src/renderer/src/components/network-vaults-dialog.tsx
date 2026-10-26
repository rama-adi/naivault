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
import type { ConnectRemoteVaultRequest, RemoteHost, VaultSession } from '../../../shared'
import {
  displayAddress,
  openSessionForAddresses,
  pairingCodeDigits,
  tryEachAddress,
  verifyRemoteVault
} from '../lib/remote-vaults'
import { errorMessage, naivaultErrorCode, type CaughtError } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { useOpenVaults } from '../routes/session'
import { closeNetworkVaultsDialog, useNetworkVaultsDialog } from '../stores/network-vaults-dialog'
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

/** Where a row's password or pairing code check stands. */
type LoginCheck =
  | { kind: 'idle' }
  | { kind: 'checking' }
  | { kind: 'verified'; endpoint: string }
  | { kind: 'wrong' }
  | { kind: 'rate-limited' }
  | { kind: 'unreachable' }
  | { kind: 'failed'; message: string }

type ConnectProgress =
  | { kind: 'idle' }
  | { kind: 'connecting' }
  | { kind: 'opened'; sessionId: string }
  | { kind: 'failed'; message: string }

/** A connect can also learn that the vault wants this device paired first. */
type ConnectOutcome = ConnectProgress | { kind: 'needs-code' }

const PAIRING_CODE_LENGTH = 6

/** One vault in the list: shared by a host found by the LAN scan, or by one entered by address. */
interface NetworkVaultRow {
  /** `<host>/<vault id>`. */
  key: string
  /** The host's scan instance id, or `manual:<endpoint>` for an entered address. */
  hostKey: string
  /** Which of the host's vaults. */
  vaultId: string
  /** The host's, best first, as main ranked them. */
  addresses: string[]
  computerName: string
  fileName?: string
  authRequired: boolean
  /**
   * The vault answered `pairing_required`: pairing is on and this device has no key for it yet.
   * Scans cannot tell; a connect or address check finds out.
   */
  pairing: boolean
  manual: boolean
  selected: boolean
  /** Held in memory only while the dialog is open; never persisted. */
  password: string
  /** The host's 6-digit code, in memory only; single use, so cleared once it pairs. */
  code: string
  check: LoginCheck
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
  const [rows, setRows] = useState<NetworkVaultRow[]>([])
  const [scan, setScan] = useState<ScanState>({ kind: 'scanning' })
  const [opening, setOpening] = useState(false)
  /** Each row's password or pairing code field; a row shows at most one. */
  const loginInputs = useRef(new Map<string, HTMLInputElement>())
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

  /**
   * Checks a row's password. A pairing code instead pairs this device and opens the vault in
   * one step; main keeps the device key, so later opens need no code.
   */
  async function checkLogin(row: NetworkVaultRow, advanceFocus: boolean): Promise<void> {
    if (row.check.kind === 'checking' || !loginComplete(row)) return
    if (row.pairing) return pairAndOpen(row)
    updateRow(row.key, (current) => ({ ...current, check: { kind: 'checking' } }))
    try {
      const verified = await verifyRemoteVault(row.addresses, row.vaultId, {
        password: row.password
      })
      const next = advanceFocus ? nextUnverifiedRow(ordered, row.key, isOpen) : undefined
      flushSync(() =>
        updateRow(row.key, (current) => ({
          ...current,
          selected: true,
          code: '',
          fileName: current.fileName ?? verified.fileName,
          computerName: current.computerName || verified.computerName || '',
          check: { kind: 'verified', endpoint: verified.endpoint }
        }))
      )
      // The field is gone now; keep focus somewhere useful instead of on <body>.
      const target = next
        ? loginInputs.current.get(next.key)
        : advanceFocus
          ? openButton.current
          : checkboxes.current.get(row.key)
      target?.focus()
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const check = loginCheckFailure(caught as CaughtError)
      flushSync(() => updateRow(row.key, (current) => ({ ...current, check })))
      const input = loginInputs.current.get(row.key)
      input?.focus()
      input?.select()
    }
  }

  /**
   * Connects with the host's code, which pairs this device on the way. The dialog closes once
   * every other picked vault is open too; otherwise focus moves to what still needs the user.
   */
  async function pairAndOpen(row: NetworkVaultRow): Promise<void> {
    updateRow(row.key, (current) => ({
      ...current,
      check: { kind: 'checking' },
      connect: { kind: 'connecting' }
    }))
    let session: VaultSession
    try {
      session = await tryEachAddress(row.addresses, (host) =>
        connectRemote({
          host,
          vaultId: row.vaultId,
          activate: false,
          pairingCode: row.code,
          displayName: row.fileName,
          computerName: row.computerName || undefined
        })
      )
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const check = loginCheckFailure(caught as CaughtError)
      flushSync(() =>
        updateRow(row.key, (current) => ({ ...current, check, connect: { kind: 'idle' } }))
      )
      const input = loginInputs.current.get(row.key)
      input?.focus()
      input?.select()
      return
    }
    const endpoint = session.remoteHost ?? row.addresses[0] ?? ''
    flushSync(() =>
      updateRow(row.key, (current) => ({
        ...current,
        selected: true,
        code: '',
        fileName: current.fileName ?? session.displayName,
        computerName: current.computerName || session.remoteComputerName || '',
        check: { kind: 'verified', endpoint },
        connect: { kind: 'opened', sessionId: session.id }
      }))
    )
    try {
      await switchVault(session.id)
    } catch {
      // It opened; main keeps whichever vault it activated. Nothing to show here.
    }
    const waiting = ordered.filter(
      (other) =>
        other.key !== row.key && other.selected && other.connect.kind !== 'opened' && !isOpen(other)
    )
    if (waiting.length === 0) {
      onDone()
      return
    }
    const next = nextUnverifiedRow(ordered, row.key, isOpen)
    ;(next ? loginInputs.current.get(next.key) : openButton.current)?.focus()
  }

  function toggleRow(row: NetworkVaultRow, selected: boolean): void {
    flushSync(() => updateRow(row.key, (current) => ({ ...current, selected })))
    // Picking a vault that still needs its password or code leads straight to that field.
    if (selected && needsLogin(row) && row.check.kind !== 'verified') {
      loginInputs.current.get(row.key)?.focus()
    }
  }

  function addManualHost(host: RemoteHost): void {
    const next = withManualHost(rows, host)
    flushSync(() => setRows(next.rows))
    // Straight to the first of its vaults that wants a password, else to its checkbox.
    const first = next.keys
      .map((key) => next.rows.find((row) => row.key === key))
      .find((row) => row && needsLogin(row) && row.check.kind !== 'verified')
    ;(first
      ? loginInputs.current.get(first.key)
      : checkboxes.current.get(next.keys[0] ?? '')
    )?.focus()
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
        const outcome = await connectRow(row, connectRemote)
        updateRow(row.key, (current) =>
          outcome.kind === 'needs-code'
            ? // Ask for the host's code in the row; the vault opens once it pairs.
              {
                ...current,
                pairing: true,
                code: '',
                check: { kind: 'idle' },
                connect: { kind: 'idle' }
              }
            : { ...current, connect: outcome }
        )
        return outcome
      })
    )
    flushSync(() => setOpening(false))
    const pairingRow = toOpen.find((_row, index) => outcomes[index]?.kind === 'needs-code')
    if (pairingRow) loginInputs.current.get(pairingRow.key)?.focus()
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
              <NetworkVaultGroup key={group.key} name={group.name}>
                {group.rows.map((row) => (
                  <NetworkVaultRowItem
                    key={row.key}
                    row={row}
                    alreadyOpen={isOpen(row)}
                    ready={isReady(row)}
                    busy={opening}
                    checkboxRef={(element) => keepElement(checkboxes, row.key, element)}
                    loginRef={(element) => keepElement(loginInputs, row.key, element)}
                    onToggle={(selected) => toggleRow(row, selected)}
                    onLoginChange={(value) =>
                      updateRow(row.key, (current) => ({
                        ...current,
                        ...(current.pairing ? { code: value } : { password: value }),
                        check: current.check.kind === 'checking' ? current.check : { kind: 'idle' }
                      }))
                    }
                    onCheck={(advanceFocus) => void checkLogin(row, advanceFocus)}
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
        onAdd={addManualHost}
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
        Make sure both devices are on the same Wi-Fi and the other app shares a vault with LAN
        access on. You can also enter its address below.
      </p>
    </div>
  )
}

function NetworkVaultGroup({
  name,
  children
}: {
  name: string
  children: React.ReactNode
}): React.JSX.Element {
  const headingId = useId()
  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-1.5">
      <h3
        id={headingId}
        className="flex min-w-0 items-center gap-1.5 px-1 font-sans text-[11px] font-medium uppercase tracking-wide text-muted-foreground"
      >
        <span className="min-w-0 truncate" title={name}>
          {name}
        </span>
      </h3>
      <ul className="flex flex-col gap-1.5">{children}</ul>
    </section>
  )
}

function NetworkVaultRowItem({
  row,
  alreadyOpen,
  ready,
  busy,
  checkboxRef,
  loginRef,
  onToggle,
  onLoginChange,
  onCheck
}: {
  row: NetworkVaultRow
  alreadyOpen: boolean
  ready: boolean
  busy: boolean
  checkboxRef: (element: HTMLButtonElement | null) => void
  loginRef: (element: HTMLInputElement | null) => void
  onToggle: (selected: boolean) => void
  /** The typed password, or the code's digits for a vault that wants pairing. */
  onLoginChange: (value: string) => void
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
          />
        ) : (
          <span aria-hidden className="size-4 shrink-0" />
        )}
        <RowSummary
          row={row}
          name={view.name}
          address={view.address}
          labelFor={view.selectable ? checkboxId : undefined}
          showPasswordBadge={view.needsLogin && row.authRequired}
        />
        <RowStatus
          alreadyOpen={alreadyOpen}
          opened={view.opened}
          connecting={row.connect.kind === 'connecting'}
          ready={ready}
        />
      </div>
      {view.needsLogin && (
        <RowLoginField
          row={row}
          busy={busy}
          accessibleName={view.name}
          inputRef={loginRef}
          onChange={onLoginChange}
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
  /** Shows the password field, or the code field for a vault that wants pairing. */
  needsLogin: boolean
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
    needsLogin: selectable && needsLogin(row) && !verified,
    showVerified: selectable && needsLogin(row) && verified
  }
}

/** "Password correct" once checked, and why opening this vault failed. A code opens at once. */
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
  showPasswordBadge
}: {
  row: NetworkVaultRow
  name: string
  address: string
  labelFor: string | undefined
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
        <span className="block max-w-full truncate text-sm font-medium" title={name}>
          {name}
        </span>
        {address !== name && (
          <span className="block max-w-full truncate text-xs text-muted-foreground" title={address}>
            {address}
          </span>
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

/** The inline password check, or the pairing code entry for a vault that wants this device paired. */
function RowLoginField({
  row,
  busy,
  accessibleName,
  inputRef,
  onChange,
  onCheck
}: {
  row: NetworkVaultRow
  busy: boolean
  accessibleName: string
  inputRef: (element: HTMLInputElement | null) => void
  onChange: (value: string) => void
  onCheck: (advanceFocus: boolean) => void
}): React.JSX.Element {
  const helperId = useId()
  const checking = row.check.kind === 'checking'
  const complete = loginComplete(row)
  const field = row.pairing
    ? ({
        value: row.code,
        type: 'text',
        inputMode: 'numeric',
        autoComplete: 'one-time-code',
        maxLength: PAIRING_CODE_LENGTH,
        className: 'font-mono tracking-[0.2em]',
        'aria-label': `Pairing code for ${accessibleName}`,
        placeholder: '6-digit code'
      } as const)
    : ({
        value: row.password,
        type: 'password',
        autoComplete: 'off',
        'aria-label': `Password for ${accessibleName}`,
        placeholder: 'Vault password'
      } as const)
  // A code row always explains where the code comes from.
  const described = row.pairing || row.check.kind !== 'idle'
  return (
    <div className="flex flex-col gap-1 pl-7">
      <div className="flex items-center gap-2">
        <Input
          ref={inputRef}
          {...field}
          aria-invalid={row.check.kind === 'wrong' ? true : undefined}
          aria-describedby={described ? helperId : undefined}
          readOnly={checking || busy}
          onChange={(event) =>
            onChange(row.pairing ? pairingCodeDigits(event.target.value) : event.target.value)
          }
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
          aria-label={row.pairing ? 'Pair and open' : 'Check password'}
          disabled={busy || !complete}
          onClick={() => (checking ? undefined : onCheck(false))}
        >
          {checking ? <Loader2Icon className="animate-spin" /> : <CheckIcon />}
        </Button>
      </div>
      <LoginHelper
        id={helperId}
        check={row.check}
        pairing={row.pairing}
        onRetry={() => onCheck(false)}
      />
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

function LoginHelper({
  id,
  check,
  pairing,
  onRetry
}: {
  id: string
  check: LoginCheck
  pairing: boolean
  onRetry: () => void
}): React.JSX.Element | null {
  switch (check.kind) {
    case 'wrong':
      return (
        <p id={id} className="text-xs text-destructive">
          {pairing
            ? 'Wrong code. It changes every minute and after each use, so enter the one the host shows now.'
            : 'Wrong password'}
        </p>
      )
    case 'rate-limited':
      return (
        <p id={id} className="text-xs text-destructive">
          Too many tries. Wait a moment, then try again.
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
      return pairing ? (
        <p id={id} className="text-xs text-muted-foreground">
          This vault needs pairing. Enter the 6-digit code shown on the host under Settings → LAN
          Access.
        </p>
      ) : null
  }
}

/** "Enter address": asks a host which vaults it shares, then lists them above. */
function ManualAddressSection({
  initialHost,
  disabled,
  onAdd
}: {
  initialHost: string
  disabled: boolean
  onAdd: (host: RemoteHost) => void
}): React.JSX.Element {
  const regionId = useId()
  const [expanded, setExpanded] = useState(initialHost.length > 0)
  const [host, setHost] = useState(initialHost)
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    const trimmed = host.trim()
    if (!trimmed || checking) return
    setChecking(true)
    setError(null)
    try {
      const found = await window.naivault.listRemoteVaults({ host: trimmed })
      if (found.vaults.length === 0) {
        setError('This computer shares no vaults with this device.')
        return
      }
      onAdd(found)
      setHost('')
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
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
            <Field className="min-w-0 flex-1">
              <FieldLabel htmlFor={`${regionId}-host`}>Server address</FieldLabel>
              <Input
                id={`${regionId}-host`}
                value={host}
                onChange={(event) => setHost(event.target.value)}
                placeholder="192.168.1.10:45823"
                autoComplete="url"
                autoFocus={initialHost.length > 0}
                aria-invalid={error ? true : undefined}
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

/** A fresh row for one vault a host shares. */
function vaultRow(
  host: RemoteHost,
  vault: RemoteHost['vaults'][number],
  hostKey: string,
  manual: boolean
): NetworkVaultRow {
  return {
    key: `${hostKey}/${vault.vaultId}`,
    hostKey,
    vaultId: vault.vaultId,
    addresses: host.addresses,
    computerName: host.computerName,
    fileName: vault.fileName,
    authRequired: vault.authRequired,
    // A device with a stored key needs no code; opening the vault finds out.
    pairing: false,
    manual,
    // A vault without a password is ready as found; pick it by default.
    selected: !vault.authRequired,
    password: '',
    code: '',
    check: { kind: 'idle' },
    connect: { kind: 'idle' }
  }
}

/** Adds the vaults of newly found hosts and refreshes known ones, keeping what the user typed or picked. */
function mergeScan(rows: NetworkVaultRow[], found: RemoteHost[]): NetworkVaultRow[] {
  const next = [...rows]
  for (const host of found) {
    // An address entered by hand already covers this host.
    const endpoints = normalizedEndpoints(host.addresses)
    const manual = next.some(
      (row) => row.manual && rowEndpoints(row).some((value) => endpoints.has(value))
    )
    if (manual) continue
    for (const vault of host.vaults) {
      const fresh = vaultRow(host, vault, host.instanceId, false)
      const index = next.findIndex((row) => row.key === fresh.key)
      if (index < 0) {
        next.push(fresh)
        continue
      }
      next[index] = {
        ...next[index],
        addresses: host.addresses,
        computerName: host.computerName,
        fileName: vault.fileName,
        authRequired: vault.authRequired,
        pairing: next[index].pairing && !vault.authRequired
      }
    }
  }
  return next
}

interface NetworkVaultGroupModel {
  key: string
  name: string
  rows: NetworkVaultRow[]
}

/**
 * Rows grouped by the host sharing them, hosts and vaults both sorted by name so rescans do
 * not reshuffle the list.
 */
function groupRows(rows: NetworkVaultRow[]): NetworkVaultGroupModel[] {
  const byHost = new Map<string, NetworkVaultRow[]>()
  for (const row of rows) byHost.set(row.hostKey, [...(byHost.get(row.hostKey) ?? []), row])
  const compare = (left: string, right: string): number =>
    left.localeCompare(right, undefined, { sensitivity: 'base', numeric: true })
  return [...byHost.entries()]
    .map(([key, hostRows]) => {
      const first = hostRows[0]
      const address = displayAddress(first?.addresses[0] ?? '')
      return {
        key,
        name: first?.computerName || address || 'Entered by address',
        rows: [...hostRows].sort((left, right) =>
          compare(left.fileName ?? left.vaultId, right.fileName ?? right.vaultId)
        )
      }
    })
    .sort((left, right) => compare(left.name, right.name) || compare(left.key, right.key))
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
  return openSessionForAddresses(sessions, rowEndpoints(row), row.vaultId) !== undefined
}

/** Can be opened now: not open yet, and its password checked or this device paired. */
function isRowReady(row: NetworkVaultRow, sessions: readonly VaultSession[]): boolean {
  if (row.connect.kind === 'opened' || isOpenElsewhere(row, sessions)) return false
  return !needsLogin(row) || row.check.kind === 'verified'
}

/** Needs a password, or the host's pairing code, before it can open. */
function needsLogin(row: NetworkVaultRow): boolean {
  return row.authRequired || row.pairing
}

/** Enough typed to check: any password, or all six code digits. */
function loginComplete(row: NetworkVaultRow): boolean {
  return row.pairing ? row.code.length === PAIRING_CODE_LENGTH : row.password.length > 0
}

/** The next row after `key` (wrapping around) that still needs its password or code checked. */
function nextUnverifiedRow(
  ordered: NetworkVaultRow[],
  key: string,
  isOpen: (row: NetworkVaultRow) => boolean
): NetworkVaultRow | undefined {
  const index = ordered.findIndex((row) => row.key === key)
  const after = [...ordered.slice(index + 1), ...ordered.slice(0, Math.max(index, 0))]
  return after.find(
    (row) =>
      needsLogin(row) &&
      row.check.kind !== 'verified' &&
      row.connect.kind !== 'opened' &&
      !isOpen(row)
  )
}

function loginCheckFailure(failure: CaughtError): LoginCheck {
  const code = naivaultErrorCode(failure)
  if (code === 'wrong_password' || code === 'missing_password' || code === 'wrong_code') {
    return { kind: 'wrong' }
  }
  if (code === 'rate_limited') return { kind: 'rate-limited' }
  if (code === 'unreachable_host') return { kind: 'unreachable' }
  return { kind: 'failed', message: errorMessage(failure) }
}

interface ManualHostUpdate {
  rows: NetworkVaultRow[]
  /** The rows of the host's vaults, new or existing. */
  keys: string[]
}

/**
 * The list with the vaults of a host entered by address. A vault already listed (the scan
 * found its host) is picked instead of added twice.
 */
function withManualHost(rows: NetworkVaultRow[], host: RemoteHost): ManualHostUpdate {
  const endpoints = normalizedEndpoints(host.addresses)
  const next = [...rows]
  const keys: string[] = []
  const hostKey = `manual:${displayAddress(host.addresses[0] ?? '')}`
  for (const vault of host.vaults) {
    const index = next.findIndex(
      (row) =>
        row.vaultId === vault.vaultId && rowEndpoints(row).some((value) => endpoints.has(value))
    )
    if (index < 0) {
      const added = vaultRow(host, vault, hostKey, true)
      next.push(added)
      keys.push(added.key)
      continue
    }
    const existing = next[index]
    next[index] = {
      ...existing,
      selected: true,
      connect: existing.connect.kind === 'failed' ? { kind: 'idle' } : existing.connect
    }
    keys.push(existing.key)
  }
  return { rows: next, keys }
}

/**
 * Opens one row's vault in the background, on its checked endpoint or any announced address.
 * A paired device logs in with the key main stored, so no code is sent here.
 */
async function connectRow(
  row: NetworkVaultRow,
  connectRemote: (request: ConnectRemoteVaultRequest) => Promise<VaultSession>
): Promise<ConnectOutcome> {
  const addresses = row.check.kind === 'verified' ? [row.check.endpoint] : row.addresses
  try {
    const session = await tryEachAddress(addresses, (host) =>
      connectRemote({
        host,
        vaultId: row.vaultId,
        activate: false,
        password: row.password || undefined,
        displayName: row.fileName,
        computerName: row.computerName || undefined
      })
    )
    return { kind: 'opened', sessionId: session.id }
  } catch (caught) {
    // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
    const failure = caught as CaughtError
    if (naivaultErrorCode(failure) === 'pairing_required') return { kind: 'needs-code' }
    return { kind: 'failed', message: connectFailureMessage(failure) }
  }
}
