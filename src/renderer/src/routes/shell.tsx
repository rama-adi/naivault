import {
  ArrowUpCircleIcon,
  BoxesIcon,
  LibraryIcon,
  LockIcon,
  ScanSearchIcon,
  SettingsIcon,
  TagsIcon,
  UploadIcon,
  WandSparklesIcon,
  type LucideIcon
} from 'lucide-react'
import { forwardRef, type ComponentProps } from 'react'
import { Link, Navigate, Outlet, useLocation, useMatch, useNavigate } from 'react-router-dom'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
import { UiSlotsProvider } from '../components/ui-slots'
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { useVaultSwitchShortcuts } from '../hooks/use-vault-switch-shortcuts'
import { cn } from '../lib/utils'
import { useActiveTab } from '../stores/tabs'
import { BootScreen } from './locked'
import { NovelAiHost } from './novelai/novelai-host'
import { useVaultSession } from './session'
import { useShellCommands } from './tabs/shell-commands'
import { TabBar } from './tabs/tab-bar'
import { TabPanels } from './tabs/tab-panels'
import { TabRouter } from './tabs/tab-router'
import { useActiveTabHashSync } from './tabs/use-active-tab-hash-sync'
import { useOpenInNewTab } from './tabs/use-open-in-new-tab'

export function UnlockedRoute(): React.JSX.Element {
  const { status } = useVaultSession()
  const location = useLocation()

  if (status === 'checking') {
    return <BootScreen />
  }

  if (status !== 'unlocked') {
    return <Navigate to="/" replace state={{ from: location.pathname }} />
  }

  return <Outlet />
}

/**
 * The window is a tab bar over two-level navigation: an icon rail for the app's sections,
 * driving the active tab, and in each tab a collapsible detail sidebar that carries the page
 * title and the vault library. The tabs' pages share one rounded panel inset from the window
 * frame.
 */
export function VaultShell(): React.JSX.Element {
  const navigateWindow = useNavigate()
  const { session } = useVaultSession()
  useVaultSwitchShortcuts()
  useActiveTabHashSync()
  useShellCommands()

  // A legacy .naivl holds nothing the app can read until it is upgraded.
  if (session?.needsMigration && session.upgradeTargetPath) {
    return <Navigate to="/migration" replace />
  }

  return (
    <UiSlotsProvider>
      <div className="flex h-svh min-h-0 w-full min-w-0 flex-col overflow-hidden bg-sidebar text-sidebar-foreground">
        <TabBar />
        <div className="flex min-h-0 min-w-0 flex-1">
          <ActiveTabRouter>
            <IconRail onUpgrade={() => void navigateWindow('/migration')} />
          </ActiveTabRouter>
          {/* isolate: hidden tabs and the warm NovelAI webviews stack behind the showing page. */}
          <div
            data-tab-content-area
            className="relative isolate mr-2 mb-2 flex min-h-0 min-w-0 flex-1 overflow-hidden rounded-panel border border-sidebar-border/80 bg-background text-foreground shadow-[0_1px_0_color-mix(in_srgb,#ffffff_4%,transparent)_inset,0_12px_32px_-16px_rgb(0_0_0/0.6)]"
          >
            <TabPanels />
            <NovelAiHost />
          </div>
        </div>
      </div>
    </UiSlotsProvider>
  )
}

/** Gives the rail the active tab's router, so its links move that tab. */
function ActiveTabRouter({ children }: { children: React.ReactNode }): React.JSX.Element {
  const tab = useActiveTab()
  // Before the first tab opens (one layout pass) they follow the window's router.
  if (!tab) return <>{children}</>
  return <TabRouter tab={tab}>{children}</TabRouter>
}

function IconRail({ onUpgrade }: { onUpgrade: () => void }): React.JSX.Element {
  const { session } = useVaultSession()
  const libraryMatch = useLibraryRouteMatch()

  return (
    <nav
      aria-label="Sections"
      className="flex w-14 shrink-0 select-none flex-col items-center gap-1 pt-1 pb-2"
    >
      <RailLink to="/items" label="Library" icon={LibraryIcon} active={libraryMatch} />
      <RailLink to="/tags" label="All Tags" icon={TagsIcon} />
      <RailLink to="/categories" label="Manage Categories" icon={BoxesIcon} />
      <RailLink to="/bulk-ingest" label="Bulk Ingest" icon={UploadIcon} />
      <RailLink to="/novelai" label="NovelAI" icon={WandSparklesIcon} />
      <RailLink to="/inspect" label="Inspect" icon={ScanSearchIcon} />
      <div className="mt-auto flex flex-col items-center gap-1">
        {session?.needsMigration && (
          <Tooltip>
            <TooltipTrigger asChild>
              {/* Migration replaces the whole shell, so it moves the window, not a tab. */}
              <a
                href="#/migration"
                aria-label="Upgrade vault"
                onClick={(event) => {
                  event.preventDefault()
                  onUpgrade()
                }}
                className={railItemClassName}
              >
                <ArrowUpCircleIcon aria-hidden />
              </a>
            </TooltipTrigger>
            <TooltipContent side="right">Upgrade vault</TooltipContent>
          </Tooltip>
        )}
        <RailLink to="/settings" label="Vault Settings" icon={SettingsIcon} />
        <LockConfirmDialog
          trigger={<RailButton label="Lock vault" icon={LockIcon} />}
          triggerAriaLabel="Lock vault"
        />
      </div>
    </nav>
  )
}

const railItemClassName =
  'app-no-drag flex size-9 items-center justify-center rounded-item text-sidebar-foreground/65 outline-hidden transition-[background-color,color,transform] duration-200 ease-soft hover:bg-sidebar-accent hover:text-sidebar-foreground focus-visible:ring-2 focus-visible:ring-sidebar-ring active:scale-95 [&_svg]:size-[1.125rem] [&_svg]:transition-transform [&_svg]:duration-200 hover:[&_svg]:scale-110'

function RailLink({
  to,
  label,
  icon: Icon,
  active
}: {
  to: string
  label: string
  icon: LucideIcon
  active?: boolean
}): React.JSX.Element {
  const match = useMatch(to)
  const isActive = active ?? Boolean(match)
  const openInNewTab = useOpenInNewTab(to)
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Link
          to={to}
          aria-label={label}
          aria-current={isActive ? 'page' : undefined}
          {...openInNewTab}
          className={cn(
            railItemClassName,
            isActive && 'bg-sidebar-accent text-sidebar-accent-foreground'
          )}
        >
          <Icon aria-hidden />
        </Link>
      </TooltipTrigger>
      <TooltipContent side="right">{label}</TooltipContent>
    </Tooltip>
  )
}

const RailButton = forwardRef<
  HTMLButtonElement,
  ComponentProps<'button'> & { label: string; icon: LucideIcon }
>(function RailButton({ label, icon: Icon, className, ...props }, ref) {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          ref={ref}
          type="button"
          aria-label={label}
          className={cn(railItemClassName, className)}
          {...props}
        >
          <Icon aria-hidden />
        </button>
      </TooltipTrigger>
      <TooltipContent side="right">{label}</TooltipContent>
    </Tooltip>
  )
})

/** The Library rail item covers every gallery view listed in the detail sidebar. */
function useLibraryRouteMatch(): boolean {
  const items = useMatch('/items')
  const uncategorized = useMatch('/uncategorized')
  const category = useMatch('/categories/:categoryId')
  return Boolean(items || uncategorized || category)
}
