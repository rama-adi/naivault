import {
  ArrowUpCircleIcon,
  BoxesIcon,
  ChevronLeftIcon,
  ChevronRightIcon,
  FolderIcon,
  FolderOpenIcon,
  ImageIcon,
  LibraryIcon,
  LockIcon,
  PanelLeftCloseIcon,
  PanelLeftOpenIcon,
  RefreshCwIcon,
  ScanSearchIcon,
  SettingsIcon,
  TagsIcon,
  UploadIcon,
  WandSparklesIcon,
  type LucideIcon
} from 'lucide-react'
import { forwardRef, useCallback, useEffect, useMemo, useState, type ComponentProps } from 'react'
import { Link, Navigate, NavLink, Outlet, useLocation, useMatch } from 'react-router-dom'
import type { Category } from '../../../shared'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
import { useDetailSidebarHiddenByPage } from '../components/shell-layout'
import { UiSlotOutlet, UiSlotsProvider } from '../components/ui-slots'
import {
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarProvider,
  useSidebar
} from '../components/ui/sidebar'
import { PrivacyText } from '../components/privacy-text'
import { VaultSwitcher } from '../components/vault-switcher'
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { useIsFullscreen } from '../hooks/use-fullscreen'
import { useHistoryNavigation } from '../hooks/use-history-navigation'
import { usePlatform } from '../hooks/use-platform'
import { useVaultSwitchShortcuts } from '../hooks/use-vault-switch-shortcuts'
import { cn } from '../lib/utils'
import { useGalleryItems } from '../stores/gallery-cache'
import { usePrivacyMode } from '../stores/privacy-mode'
import { BootScreen } from './locked'
import { NovelAiHost } from './novelai/novelai-host'
import { useVaultSession } from './session'

const DETAIL_SIDEBAR_STORAGE_KEY = 'naivault.shell.detail-sidebar-open'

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
 * Two-level navigation: an icon rail for the app's sections and a collapsible detail
 * sidebar that carries the current page title and the vault library. The detail sidebar
 * and the page share one rounded panel inset from the window frame.
 */
export function VaultShell(): React.JSX.Element {
  const [detailOpen, setDetailOpen] = useState(readDetailSidebarOpen)
  const handleDetailOpenChange = useCallback((open: boolean) => {
    setDetailOpen(open)
    writeDetailSidebarOpen(open)
  }, [])
  const hiddenByPage = useDetailSidebarHiddenByPage()
  const showDetail = detailOpen && !hiddenByPage
  useVaultSwitchShortcuts()

  return (
    <UiSlotsProvider>
      <SidebarProvider
        open={detailOpen}
        onOpenChange={handleDetailOpenChange}
        className="h-svh min-h-0 min-w-0 flex-col overflow-hidden bg-sidebar text-sidebar-foreground"
      >
        <ShellHeader />
        <div className="flex min-h-0 min-w-0 flex-1">
          <IconRail />
          <div className="mr-2 mb-2 flex min-h-0 min-w-0 flex-1 overflow-hidden rounded-panel border border-sidebar-border/80 shadow-[0_1px_0_color-mix(in_srgb,#ffffff_4%,transparent)_inset,0_12px_32px_-16px_rgb(0_0_0/0.6)]">
            {/* Stays mounted so collapsing animates its width instead of popping. */}
            <div
              className={cn(
                'flex shrink-0 overflow-hidden transition-[width,opacity] duration-300 ease-soft',
                showDetail ? 'w-60 opacity-100' : 'w-0 opacity-0'
              )}
              aria-hidden={!showDetail}
              inert={!showDetail}
            >
              <DetailSidebar />
            </div>
            {/* isolate: the warm NovelAI webview parks at a negative z-index behind the
                opaque page when another route is showing. */}
            <div className="relative isolate flex min-h-0 min-w-0 flex-1 overflow-hidden bg-background text-foreground">
              <main
                data-slot="shell-content"
                className="min-h-0 min-w-0 flex-1 overflow-auto bg-background p-4 sm:p-5 xl:p-6"
              >
                <RouteTransition>
                  <Outlet />
                </RouteTransition>
              </main>
              <UiSlotOutlet name="inspector" className="flex shrink-0" />
              <NovelAiHost />
            </div>
          </div>
        </div>
      </SidebarProvider>
    </UiSlotsProvider>
  )
}

/** Each page eases in when the route changes; params-only changes animate too. */
function RouteTransition({ children }: { children: React.ReactNode }): React.JSX.Element {
  const { pathname } = useLocation()
  return (
    <div
      key={pathname}
      className="mx-auto h-full min-h-full w-full max-w-screen-2xl animate-in fade-in-0 slide-in-from-bottom-1 duration-300 ease-soft"
    >
      {children}
    </div>
  )
}

function ShellHeader(): React.JSX.Element {
  const platform = usePlatform()
  const isFullscreen = useIsFullscreen()
  const macTrafficLightInset = platform === 'darwin' && !isFullscreen
  const { open, toggleSidebar } = useSidebar()
  // Full-width pages hide the detail sidebar themselves; the toggle would do nothing there.
  const hiddenByPage = useDetailSidebarHiddenByPage()
  const ToggleIcon = open ? PanelLeftCloseIcon : PanelLeftOpenIcon

  return (
    <header className="app-drag-region flex h-12 shrink-0 select-none items-center gap-2">
      <div className={cn('flex shrink-0 items-center', macTrafficLightInset ? 'pl-22' : 'pl-2.5')}>
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              type="button"
              onClick={toggleSidebar}
              aria-label={open ? 'Hide sidebar' : 'Show sidebar'}
              aria-expanded={open}
              disabled={hiddenByPage}
              className={cn(
                'app-no-drag flex size-8 items-center justify-center overflow-hidden rounded-item text-sidebar-foreground/70 transition-[background-color,color,opacity,width] duration-200 ease-soft hover:bg-sidebar-accent hover:text-sidebar-foreground',
                // Collapsed too, so a page's own top-bar switch sits where the toggle was.
                hiddenByPage && 'pointer-events-none w-0 opacity-0'
              )}
            >
              <ToggleIcon className="size-4" />
            </button>
          </TooltipTrigger>
          <TooltipContent side="bottom">
            {open ? 'Hide sidebar' : 'Show sidebar'} (⌘B)
          </TooltipContent>
        </Tooltip>
        <HistoryButtons />
      </div>
      <UiSlotOutlet
        name="navigationToolbarStart"
        className="app-no-drag flex h-12 shrink-0 items-center gap-2"
      />
      <div className="min-w-0 flex-1" />
      <UiSlotOutlet
        name="navigationToolbar"
        className={cn(
          'app-no-drag ml-auto flex h-12 shrink-0 items-center gap-2',
          platform === 'win32' ? 'pr-[9rem]' : 'pr-2'
        )}
      />
    </header>
  )
}

function HistoryButtons(): React.JSX.Element {
  const { canGoBack, canGoForward, goBack, goForward } = useHistoryNavigation()
  return (
    <div className="flex items-center">
      <HeaderIconButton
        label="Back"
        icon={ChevronLeftIcon}
        disabled={!canGoBack}
        onClick={goBack}
      />
      <HeaderIconButton
        label="Forward"
        icon={ChevronRightIcon}
        disabled={!canGoForward}
        onClick={goForward}
      />
    </div>
  )
}

function HeaderIconButton({
  label,
  icon: Icon,
  disabled,
  onClick
}: {
  label: string
  icon: LucideIcon
  disabled: boolean
  onClick: () => void
}): React.JSX.Element {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          aria-label={label}
          disabled={disabled}
          onClick={onClick}
          className="app-no-drag flex size-8 items-center justify-center rounded-item text-sidebar-foreground/70 transition-[background-color,color,opacity] duration-200 ease-soft hover:bg-sidebar-accent hover:text-sidebar-foreground disabled:pointer-events-none disabled:opacity-35 [&_svg]:size-4"
        >
          <Icon aria-hidden />
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom">{label}</TooltipContent>
    </Tooltip>
  )
}

function IconRail(): React.JSX.Element {
  const { session } = useVaultSession()
  const libraryMatch = useLibraryRouteMatch()

  return (
    <nav
      aria-label="Sections"
      className="flex w-14 shrink-0 select-none flex-col items-center gap-1 pb-2"
    >
      {/* Always visible, unlike the sidebar card: NovelAI hides the sidebar, and its captures
          land in whichever vault is active. */}
      <VaultSwitcher placement="rail" />
      <RailLink to="/items" label="Library" icon={LibraryIcon} active={libraryMatch} />
      <RailLink to="/tags" label="All Tags" icon={TagsIcon} />
      <RailLink to="/categories" label="Manage Categories" icon={BoxesIcon} />
      <RailLink to="/bulk-ingest" label="Bulk Ingest" icon={UploadIcon} />
      <RailLink to="/novelai" label="NovelAI" icon={WandSparklesIcon} />
      <RailLink to="/inspect" label="Inspect" icon={ScanSearchIcon} />
      <div className="mt-auto flex flex-col items-center gap-1">
        {session?.needsMigration && (
          <RailLink to="/migration" label="Upgrade vault" icon={ArrowUpCircleIcon} />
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
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Link
          to={to}
          aria-label={label}
          aria-current={isActive ? 'page' : undefined}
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

function DetailSidebar(): React.JSX.Element {
  return (
    <aside
      aria-label="Page navigation"
      data-slot="detail-sidebar"
      className="flex w-60 shrink-0 select-none flex-col border-r border-sidebar-border/70 bg-[color-mix(in_srgb,var(--sidebar)_55%,var(--background))] [&_[data-slot=sidebar-menu-button]]:rounded-item [&_[data-slot=sidebar-menu-button]]:transition-[background-color,color] [&_[data-slot=sidebar-menu-button]]:duration-150"
    >
      <div className="flex h-14 shrink-0 items-center px-4">
        <PageTitle className="text-lg" />
      </div>
      {/* Pages register their own navigation here (tag list, settings sections); gallery
          routes and pages without one show the vault library. */}
      <UiSlotOutlet
        name="detailSidebar"
        empty={<LibraryNav />}
        className="flex min-h-0 flex-1 flex-col"
      />
      <div className="shrink-0 p-2">
        <VaultSwitcher />
      </div>
    </aside>
  )
}

function LibraryNav(): React.JSX.Element {
  const { session, categories, categoriesError, categoriesStatus, reloadCategories } =
    useVaultSession()
  const [privacyMode] = usePrivacyMode()
  const { pathname } = useLocation()

  // A transient load failure should not stick for the whole session: retry whenever the
  // user navigates, and offer an explicit retry in the list.
  useEffect(() => {
    if (categoriesStatus === 'error') void reloadCategories()
    // eslint-disable-next-line react-hooks/exhaustive-deps -- retry on navigation only
  }, [pathname])
  const galleryItems = useGalleryItems(session?.id ?? '')
  const needsLocalCategoryCounts = categories.some((category) => category.imageCount === undefined)
  const { uncategorizedCount, categoryCounts } = useMemo(() => {
    let uncategorized = 0
    const counts = new Map<string, number>()
    for (const item of galleryItems) {
      if (item.categories.length === 0) uncategorized += 1
      if (!needsLocalCategoryCounts) continue
      for (const category of item.categories) {
        counts.set(category.id, (counts.get(category.id) ?? 0) + 1)
      }
    }
    return { uncategorizedCount: uncategorized, categoryCounts: counts }
  }, [galleryItems, needsLocalCategoryCounts])

  return (
    <div className="no-scrollbar flex min-h-0 flex-1 flex-col overflow-y-auto">
      <SidebarGroup className="pt-0">
        <SidebarGroupContent>
          <SidebarMenu>
            <DetailNavItem to="/items" label="All Items" icon={ImageIcon} />
            <DetailNavItem
              to="/uncategorized"
              label="Uncategorized"
              icon={FolderOpenIcon}
              badge={uncategorizedCount}
            />
          </SidebarMenu>
        </SidebarGroupContent>
      </SidebarGroup>
      <SidebarGroup className="flex min-h-0 flex-1 flex-col">
        <SidebarGroupLabel>Categories</SidebarGroupLabel>
        <SidebarGroupContent>
          <SidebarMenu>
            {categoriesStatus === 'loading' && categories.length === 0 && (
              <div role="status" aria-label="Loading categories">
                <SidebarMenuSkeleton showIcon />
                <SidebarMenuSkeleton showIcon />
              </div>
            )}
            {categoriesStatus === 'error' && categories.length === 0 && (
              <SidebarMenuItem>
                <SidebarMenuButton
                  onClick={() => void reloadCategories()}
                  title={categoriesError ?? undefined}
                  className="text-sidebar-foreground/70"
                >
                  <RefreshCwIcon />
                  <span>Couldn&apos;t load categories. Retry</span>
                </SidebarMenuButton>
              </SidebarMenuItem>
            )}
            {categoriesStatus === 'ready' && categories.length === 0 && (
              <SidebarMenuItem>
                <SidebarMenuButton asChild className="text-sidebar-foreground/60">
                  <NavLink to="/categories">
                    <FolderIcon />
                    <span>Create a category</span>
                  </NavLink>
                </SidebarMenuButton>
              </SidebarMenuItem>
            )}
            {categories.map((category) => (
              <DetailNavItem
                key={category.id}
                to={`/categories/${category.id}`}
                label={category.title}
                privacyMode={privacyMode}
                icon={FolderIcon}
                badge={category.imageCount ?? categoryCounts.get(category.id) ?? 0}
              />
            ))}
          </SidebarMenu>
        </SidebarGroupContent>
      </SidebarGroup>
    </div>
  )
}

function DetailNavItem({
  to,
  label,
  icon: Icon,
  badge,
  privacyMode = false
}: {
  to: string
  label: string
  icon: LucideIcon
  badge?: number
  privacyMode?: boolean
}): React.JSX.Element {
  const isActive = Boolean(useMatch(to))

  return (
    <SidebarMenuItem>
      <SidebarMenuButton asChild isActive={isActive}>
        <NavLink to={to} end>
          <Icon />
          <PrivacyText hidden={privacyMode}>{label}</PrivacyText>
        </NavLink>
      </SidebarMenuButton>
      {badge !== undefined && <SidebarMenuBadge>{badge}</SidebarMenuBadge>}
    </SidebarMenuItem>
  )
}

interface PageTitleInfo {
  label: string
  private?: boolean
}

function resolvePageTitle(pathname: string, categories: Category[]): PageTitleInfo {
  const [root, sub] = pathname.split('/').filter(Boolean)
  switch (root) {
    case undefined:
    case 'items':
      return { label: 'All Items' }
    case 'bulk-ingest':
      return { label: 'Bulk Ingest' }
    case 'tags':
      return { label: 'All Tags' }
    case 'uncategorized':
      return { label: 'Uncategorized' }
    case 'settings':
      return { label: 'Vault Settings' }
    case 'novelai':
      return { label: 'NovelAI' }
    case 'inspect':
      return { label: 'Inspect' }
    case 'categories': {
      if (!sub) return { label: 'Manage Categories' }
      const category = categories.find((entry) => entry.id === sub)
      return { label: category?.title ?? 'Category', private: true }
    }
    default:
      return { label: 'NaiVault' }
  }
}

function PageTitle({ className }: { className?: string }): React.JSX.Element {
  const { pathname } = useLocation()
  const { categories } = useVaultSession()
  const [privacyMode] = usePrivacyMode()
  const title = resolvePageTitle(pathname, categories)

  return (
    <h1
      data-testid="page-title"
      className={cn('min-w-0 truncate font-serif font-bold text-sidebar-foreground', className)}
    >
      {/* Keyed so a new title eases in rather than swapping abruptly. */}
      <span
        key={title.label}
        className="block animate-in fade-in-0 slide-in-from-left-1 duration-300 ease-soft"
      >
        <PrivacyText hidden={privacyMode && Boolean(title.private)}>{title.label}</PrivacyText>
      </span>
    </h1>
  )
}

/** The Library rail item covers every gallery view listed in the detail sidebar. */
function useLibraryRouteMatch(): boolean {
  const items = useMatch('/items')
  const uncategorized = useMatch('/uncategorized')
  const category = useMatch('/categories/:categoryId')
  return Boolean(items || uncategorized || category)
}

function readDetailSidebarOpen(): boolean {
  try {
    return window.localStorage.getItem(DETAIL_SIDEBAR_STORAGE_KEY) !== 'false'
  } catch {
    return true
  }
}

function writeDetailSidebarOpen(open: boolean): void {
  try {
    window.localStorage.setItem(DETAIL_SIDEBAR_STORAGE_KEY, String(open))
  } catch {
    // Persistence is a convenience; the toggle still works for this session.
  }
}
