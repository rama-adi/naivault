import {
  ArchiveIcon,
  CheckIcon,
  ChevronsUpDownIcon,
  LockIcon,
  LockKeyholeIcon,
  NetworkIcon,
  PlusIcon,
  ServerIcon,
  XIcon,
  type LucideIcon
} from 'lucide-react'
import { useId, useState, type ComponentProps, type CSSProperties, type KeyboardEvent } from 'react'
import { toast } from 'sonner'
import type { VaultSession } from '../../../shared'
import { usePlatform } from '../hooks/use-platform'
import { modifierShortcutHint } from '../lib/keyboard-shortcuts'
import { errorMessage, type CaughtError } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { vaultAccent, vaultLabel, vaultSubtitle } from '../lib/vault-identity'
import { useOpenVaults } from '../routes/session'
import { openNetworkVaultsDialog } from '../stores/network-vaults-dialog'
import { AppLockDialog } from './app-lock'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle
} from './ui/alert-dialog'
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover'
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip'
import { AddVaultDialog } from './vault-dialogs/add-vault-dialog'
import { UnlockHostedDialog } from './vault-dialogs/unlock-hosted-dialog'

/** Only the first nine unlocked vaults get a ⌘1…⌘9 shortcut. */
const SHORTCUT_SLOTS = 9

/**
 * The active vault, opening a list of every open vault to switch between, lock one, or add
 * another. `sidebar` is the card at the bottom of the detail sidebar; `rail` is the compact
 * tile at the top of the icon rail, which stays visible on pages that hide the sidebar
 * (NovelAI, where captures import into the active vault).
 */
export function VaultSwitcher({
  placement = 'sidebar'
}: {
  placement?: 'sidebar' | 'rail'
}): React.JSX.Element {
  const { sessions, activeSession, closeAllVaults } = useOpenVaults()
  const [menuOpen, setMenuOpen] = useState(false)
  const [addOpen, setAddOpen] = useState(false)
  const [unlockTarget, setUnlockTarget] = useState<VaultSession | null>(null)
  const [unlockOpen, setUnlockOpen] = useState(false)
  const [lockAllOpen, setLockAllOpen] = useState(false)
  const [lockAppOpen, setLockAppOpen] = useState(false)

  const requestUnlock = (session: VaultSession): void => {
    setUnlockTarget(session)
    setUnlockOpen(true)
  }

  const lockAll = async (): Promise<void> => {
    try {
      await closeAllVaults()
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(caught as CaughtError))
    }
  }

  const rail = placement === 'rail'
  return (
    <>
      <Popover open={menuOpen} onOpenChange={setMenuOpen}>
        {/* The tooltip stays out of the way while the list is open. */}
        <Tooltip open={menuOpen ? false : undefined}>
          <TooltipTrigger asChild>
            <PopoverTrigger asChild>
              <SwitcherTrigger
                placement={placement}
                session={activeSession}
                openCount={sessions.length}
              />
            </PopoverTrigger>
          </TooltipTrigger>
          <TooltipContent side={rail ? 'right' : 'top'} className="max-w-md break-all">
            {switcherTooltip(rail, activeSession, sessions.length)}
          </TooltipContent>
        </Tooltip>
        <PopoverContent
          side={rail ? 'right' : 'top'}
          align="start"
          sideOffset={rail ? 10 : 6}
          aria-label="Open vaults"
          className={cn(
            'min-w-56 border-0 bg-sidebar p-1 text-sidebar-foreground ring-sidebar-border',
            rail ? 'w-60' : 'w-(--radix-popover-trigger-width)'
          )}
          onKeyDown={moveFocusWithArrows}
          onOpenAutoFocus={(event) => {
            // Start on the active vault rather than the first row.
            const current = event.currentTarget
            if (!(current instanceof HTMLElement)) return
            const active = current.querySelector<HTMLElement>('[aria-current="true"]')
            if (!active) return
            event.preventDefault()
            active.focus()
          }}
        >
          <VaultSwitcherMenu
            onClose={() => setMenuOpen(false)}
            onUnlock={(session) => {
              setMenuOpen(false)
              requestUnlock(session)
            }}
            onAddVault={() => {
              setMenuOpen(false)
              setAddOpen(true)
            }}
            onNetworkVaults={() => {
              setMenuOpen(false)
              openNetworkVaultsDialog()
            }}
            onLockApp={() => {
              setMenuOpen(false)
              setLockAppOpen(true)
            }}
            onLockAll={() => {
              setMenuOpen(false)
              if (sessions.length > 1) setLockAllOpen(true)
              else void lockAll()
            }}
          />
        </PopoverContent>
      </Popover>
      <AddVaultDialog open={addOpen} onOpenChange={setAddOpen} onUnlockHosted={requestUnlock} />
      <UnlockHostedDialog open={unlockOpen} onOpenChange={setUnlockOpen} session={unlockTarget} />
      <AppLockDialog open={lockAppOpen} onOpenChange={setLockAppOpen} />
      <AlertDialog open={lockAllOpen} onOpenChange={setLockAllOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Lock all {sessions.length} vaults?</AlertDialogTitle>
            <AlertDialogDescription>
              Closes every open vault, including locked hosted ones, and returns to the splash
              screen. All loaded images and categories will be cleared.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={() => void lockAll()}>
              <LockIcon data-icon="inline-start" />
              Lock all
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}

type SwitcherTriggerProps = ComponentProps<'button'> & {
  placement: 'sidebar' | 'rail'
  session: VaultSession | null
  openCount: number
}

/** The button that opens the list; Radix's triggers pass their props and ref through. */
function SwitcherTrigger({
  placement,
  session,
  openCount,
  ...props
}: SwitcherTriggerProps): React.JSX.Element {
  if (placement === 'rail') {
    return (
      <button
        type="button"
        aria-label="Vault switcher"
        className="app-no-drag relative mb-1 flex size-9 items-center justify-center rounded-item outline-hidden transition-transform duration-200 ease-soft hover:scale-105 focus-visible:ring-2 focus-visible:ring-sidebar-ring active:scale-95"
        {...props}
      >
        {session && <VaultTile session={session} className="size-8" />}
        {openCount > 1 && (
          <span
            aria-hidden
            className="absolute -top-0.5 -right-0.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-secondary px-0.5 text-[9px] font-bold tabular-nums text-secondary-foreground ring-2 ring-sidebar"
          >
            {openCount}
          </span>
        )}
      </button>
    )
  }
  return (
    <button
      type="button"
      aria-label="Switch vault"
      className="group/switcher flex w-full min-w-0 items-center gap-2 rounded-item bg-sidebar-accent/50 px-2 py-1.5 text-left outline-hidden transition-[background-color,box-shadow] duration-200 ease-soft hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring data-[state=open]:bg-sidebar-accent"
      {...props}
    >
      {session && <VaultTile session={session} className="size-7" />}
      <SwitcherCardText session={session} />
      {openCount > 1 && (
        <span className="shrink-0 text-[10px] font-medium tabular-nums text-muted-foreground">
          +{openCount - 1} open
        </span>
      )}
      <ChevronsUpDownIcon
        aria-hidden
        className="size-3.5 shrink-0 text-muted-foreground transition-colors duration-200 ease-soft group-hover/switcher:text-sidebar-foreground"
      />
    </button>
  )
}

/** The rail tile names the vault and the count; the card shows where the vault lives. */
function switcherTooltip(rail: boolean, session: VaultSession | null, openCount: number): string {
  const count = openCount > 1 ? `${openCount} vaults open` : 'Switch vault'
  if (rail) return session ? `${vaultLabel(session)} · ${count}` : count
  if (!session) return ''
  return session.source === 'remote' ? (session.remoteHost ?? session.vaultPath) : session.vaultPath
}

function SwitcherCardText({ session }: { session: VaultSession | null }): React.JSX.Element {
  return (
    <div className="min-w-0 flex-1">
      <span className="block max-w-full truncate text-xs font-medium text-sidebar-foreground">
        {session ? vaultLabel(session) : 'No vault'}
      </span>
      {session && <VaultStatusLine session={session} />}
    </div>
  )
}

function VaultSwitcherMenu({
  onClose,
  onUnlock,
  onAddVault,
  onNetworkVaults,
  onLockApp,
  onLockAll
}: {
  onClose: () => void
  onUnlock: (session: VaultSession) => void
  onAddVault: () => void
  onNetworkVaults: () => void
  onLockApp: () => void
  onLockAll: () => void
}): React.JSX.Element {
  const { sessions, activeSessionId, switchVault, closeVault } = useOpenVaults()
  const platform = usePlatform()
  const labelId = useId()
  const unlockedIds = sessions.filter((session) => !session.locked).map(({ id }) => id)

  const select = (session: VaultSession): void => {
    if (session.locked) {
      onUnlock(session)
      return
    }
    onClose()
    if (session.id === activeSessionId) return
    switchVault(session.id).catch(showError)
  }

  return (
    <div className="flex flex-col">
      <p
        id={labelId}
        className="px-2 pt-1.5 pb-1 text-[10px] font-medium uppercase tracking-wide text-muted-foreground"
      >
        Open vaults
      </p>
      <ul aria-labelledby={labelId} className="flex flex-col gap-0.5">
        {sessions.map((session) => {
          const slot = unlockedIds.indexOf(session.id)
          return (
            <VaultRow
              key={session.id}
              session={session}
              active={session.id === activeSessionId}
              shortcut={
                slot >= 0 && slot < SHORTCUT_SLOTS
                  ? modifierShortcutHint(String(slot + 1), platform)
                  : null
              }
              onSelect={() => select(session)}
              onClose={() => closeVault(session.id).catch(showError)}
            />
          )
        })}
      </ul>
      <hr className="-mx-1 my-1 h-px border-0 bg-sidebar-border" />
      <MenuAction icon={PlusIcon} label="Open or create vault…" onSelect={onAddVault} />
      <MenuAction icon={NetworkIcon} label="Network vaults…" onSelect={onNetworkVaults} />
      <MenuAction icon={LockKeyholeIcon} label="Lock app…" onSelect={onLockApp} />
      <MenuAction icon={LockIcon} label="Lock all" onSelect={onLockAll} destructive />
    </div>
  )
}

function VaultRow({
  session,
  active,
  shortcut,
  onSelect,
  onClose
}: {
  session: VaultSession
  active: boolean
  shortcut: string | null
  onSelect: () => void
  onClose: () => void
}): React.JSX.Element {
  const label = vaultLabel(session)
  const locked = Boolean(session.locked)
  const ActionIcon = locked ? XIcon : LockIcon

  return (
    <li className="group/vault relative">
      <button
        type="button"
        data-switcher-item
        aria-current={active ? 'true' : undefined}
        onClick={onSelect}
        className={cn(
          'flex w-full min-w-0 items-center gap-2 rounded-md px-1.5 py-1.5 text-left outline-hidden transition-[background-color] duration-150 ease-soft hover:bg-sidebar-accent focus-visible:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring',
          active && 'bg-sidebar-accent/60'
        )}
      >
        <VaultTile session={session} className="size-7" />
        <span className="min-w-0 flex-1">
          <span className="block max-w-full truncate text-xs font-medium" title={label}>
            {label}
          </span>
          <span className="flex min-w-0 items-center text-[10px] text-muted-foreground">
            {locked ? (
              <span className="truncate">Locked · Hosted</span>
            ) : (
              <span className="block max-w-full truncate" title={vaultSubtitle(session)}>
                {vaultSubtitle(session)}
              </span>
            )}
          </span>
        </span>
        {active && <CheckIcon aria-hidden className="size-3.5 shrink-0 text-secondary" />}
        {/* Room for the row action, which takes this spot on hover and focus. */}
        <span
          aria-hidden
          className="flex h-6 min-w-6 shrink-0 items-center justify-end font-mono text-[10px] text-muted-foreground transition-opacity duration-150 ease-soft group-hover/vault:opacity-0 group-focus-within/vault:opacity-0"
        >
          {shortcut}
        </span>
      </button>
      <button
        type="button"
        aria-label={locked ? `Close ${label}` : `Lock ${label}`}
        title={locked ? 'Close this vault' : 'Lock this vault'}
        onClick={(event) => {
          // The row behind switches vaults; this only locks (or closes) this one.
          event.stopPropagation()
          onClose()
        }}
        className="absolute top-1/2 right-1.5 flex size-6 -translate-y-1/2 items-center justify-center rounded-md text-muted-foreground opacity-0 outline-hidden transition-[opacity,background-color,color] duration-150 ease-soft group-hover/vault:opacity-100 group-focus-within/vault:opacity-100 hover:bg-sidebar hover:text-sidebar-foreground focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-sidebar-ring"
      >
        <ActionIcon aria-hidden className="size-3.5" />
      </button>
    </li>
  )
}

function MenuAction({
  icon: Icon,
  label,
  onSelect,
  destructive = false
}: {
  icon: LucideIcon
  label: string
  onSelect: () => void
  destructive?: boolean
}): React.JSX.Element {
  return (
    <button
      type="button"
      data-switcher-item
      onClick={onSelect}
      className={cn(
        'flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-xs outline-hidden transition-[background-color,color] duration-150 ease-soft hover:bg-sidebar-accent focus-visible:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-sidebar-ring [&_svg]:size-3.5 [&_svg]:shrink-0',
        destructive
          ? 'text-destructive hover:bg-destructive/15 focus-visible:bg-destructive/15'
          : 'text-sidebar-foreground/85 hover:text-sidebar-foreground'
      )}
    >
      <Icon aria-hidden />
      {label}
    </button>
  )
}

/** The status line under the vault name: `Unlocked · Local` or `Connected · Desk-PC · Read-only`. */
function VaultStatusLine({ session }: { session: VaultSession }): React.JSX.Element {
  const remote = session.source === 'remote'
  const computerName = session.remoteComputerName?.trim()
  return (
    <p className="flex min-w-0 items-center gap-1 text-[10px] text-muted-foreground">
      <span
        aria-hidden
        className="size-1.5 shrink-0 rounded-full bg-secondary shadow-[0_0_0_2px_color-mix(in_srgb,var(--secondary)_22%,transparent)]"
      />
      <span className="min-w-0 truncate">
        {remote ? 'Connected' : 'Unlocked'} · {remote ? computerName || 'Remote' : 'Local'}
        {remote && session.remoteAccess === 'read' && ' · Read-only'}
      </span>
    </p>
  )
}

interface TileStyle extends CSSProperties {
  '--tile-accent': string
}

/** A vault's icon tile, tinted with its accent so each open vault is recognisable at a glance. */
export function VaultTile({
  session,
  className
}: {
  session: VaultSession
  className?: string
}): React.JSX.Element {
  const Icon = session.locked ? LockIcon : session.source === 'remote' ? ServerIcon : ArchiveIcon
  const style: TileStyle = {
    '--tile-accent': vaultAccent(session)
  }
  return (
    <span
      aria-hidden
      style={style}
      className={cn(
        'flex shrink-0 items-center justify-center rounded-item bg-[color-mix(in_srgb,var(--tile-accent)_14%,var(--sidebar))] text-(--tile-accent) shadow-[inset_0_0_0_1px_color-mix(in_srgb,var(--tile-accent)_22%,transparent)]',
        session.locked && 'opacity-70',
        className
      )}
    >
      <Icon className="size-3.5" />
    </span>
  )
}

/**
 * Up/Down (and Home/End) move between the vault rows and actions, like a menu; Tab also
 * reaches each row's lock button.
 */
function moveFocusWithArrows(event: KeyboardEvent<HTMLDivElement>): void {
  const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End']
  if (!keys.includes(event.key)) return
  const items = Array.from(
    event.currentTarget.querySelectorAll<HTMLElement>('[data-switcher-item]')
  ).filter((item) => !item.hasAttribute('disabled'))
  if (items.length === 0) return
  event.preventDefault()
  const current = items.findIndex((item) => item === document.activeElement)
  const last = items.length - 1
  const next =
    event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? last
        : event.key === 'ArrowDown'
          ? current < 0 || current === last
            ? 0
            : current + 1
          : current <= 0
            ? last
            : current - 1
  items[next]?.focus()
}

function showError(caught: CaughtError): void {
  toast.error(errorMessage(caught))
}
