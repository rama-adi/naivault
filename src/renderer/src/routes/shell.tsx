import {
  ArchiveIcon,
  ArrowUpCircleIcon,
  BoxesIcon,
  ChevronRightIcon,
  FolderIcon,
  FolderOpenIcon,
  ImageIcon,
  LockIcon,
  SettingsIcon,
  TagsIcon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { useMemo } from 'react'
import { Navigate, NavLink, Outlet, useLocation, useMatch } from 'react-router-dom'
import type { Category } from '../../../shared'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
import { UiSlotOutlet, UiSlotsProvider } from '../components/ui-slots'
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarInset,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarProvider,
  SidebarSeparator
} from '../components/ui/sidebar'
import { PrivacyText } from '../components/privacy-text'
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { useIsFullscreen } from '../hooks/use-fullscreen'
import { usePlatform } from '../hooks/use-platform'
import { cn } from '../lib/utils'
import { vaultName } from '../lib/session-utils'
import { useGalleryCache } from '../stores/gallery-cache'
import { usePrivacyMode } from '../stores/privacy-mode'
import { BootScreen } from './locked'
import { useVaultSession } from './session'

const SIDEBAR_WIDTH_REM = 16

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

export function VaultShell(): React.JSX.Element {
  const { session, categories, categoriesError, categoriesStatus } = useVaultSession()
  const activeVaultName = vaultName(session?.vaultPath)
  const [privacyMode] = usePrivacyMode()
  const platform = usePlatform()
  const isMac = platform === 'darwin'
  const isWindows = platform === 'win32'
  const isFullscreen = useIsFullscreen()
  const macTrafficLightInset = isMac && !isFullscreen
  const galleryCache = useGalleryCache(session?.id ?? '')
  const uncategorizedCount = useMemo(
    () =>
      galleryCache.items.reduce(
        (count, item) => (item.categories.length === 0 ? count + 1 : count),
        0
      ),
    [galleryCache.items]
  )
  const categoryCounts = useMemo(() => {
    const counts = new Map<string, number>()
    for (const item of galleryCache.items) {
      for (const category of item.categories) {
        counts.set(category.id, (counts.get(category.id) ?? 0) + 1)
      }
    }
    return counts
  }, [galleryCache.items])
  const canUpgradeMetadata = Boolean(session?.needsMigration)

  return (
    <UiSlotsProvider>
      <div className="flex h-svh min-w-0 flex-col overflow-hidden bg-sidebar">
        <header
          className={cn(
            'app-drag-region flex h-12 shrink-0 select-none items-center border-b border-sidebar-border bg-sidebar text-sidebar-foreground'
          )}
        >
          <div
            className={cn(
              'flex shrink-0 items-center gap-2',
              macTrafficLightInset ? 'pl-[6.25rem] pr-3' : 'px-4'
            )}
            style={{ width: `${SIDEBAR_WIDTH_REM}rem` }}
          >
            <NavLink
              to="/items"
              end
              className="app-no-drag flex min-w-0 items-center gap-2 rounded-md px-1 py-1 text-sm hover:bg-sidebar-accent/80"
            >
              <span
                aria-hidden
                className="flex size-6 shrink-0 items-center justify-center rounded-md border border-sidebar-border bg-sidebar-accent text-secondary"
              >
                <ArchiveIcon className="size-3.5" />
              </span>
              <span className="truncate font-serif text-base font-bold">NaiVault</span>
            </NavLink>
          </div>
          <div
            aria-hidden
            role="separator"
            className="my-auto h-6 w-px shrink-0 bg-sidebar-border"
          />
          <div className="flex min-w-0 flex-1 items-center gap-2 px-4">
            <HeaderBreadcrumb categories={categories} privacyMode={privacyMode} />
          </div>
          <UiSlotOutlet
            name="navigationToolbar"
            className={cn(
              'app-no-drag ml-auto flex h-12 shrink-0 items-center gap-2',
              isWindows ? 'pr-[9rem]' : 'pr-3'
            )}
          />
        </header>
        <SidebarProvider className="min-h-0 min-w-0 flex-1 overflow-hidden">
          <Sidebar collapsible="none" className="border-r border-sidebar-border">
            <SidebarContent className="select-none overflow-hidden">
              <SidebarGroup>
                <SidebarGroupLabel>Vault</SidebarGroupLabel>
                <SidebarGroupContent>
                  <SidebarMenu>
                    <ShellNavItem to="/items" label="All Items" icon={ImageIcon} />
                    <ShellNavItem to="/bulk-ingest" label="Bulk Ingest" icon={UploadIcon} />
                    <ShellNavItem to="/tags" label="All Tags" icon={TagsIcon} />
                    <ShellNavItem
                      to="/categories"
                      label="Manage Categories"
                      icon={BoxesIcon}
                      end={false}
                    />
                  </SidebarMenu>
                </SidebarGroupContent>
              </SidebarGroup>
              <SidebarSeparator />
              <SidebarGroup className="flex min-h-0 flex-1 flex-col">
                <SidebarGroupLabel>Categories</SidebarGroupLabel>
                <SidebarGroupContent className="no-scrollbar min-h-0 flex-1 overflow-y-auto">
                  <SidebarMenu>
                    <ShellNavItem
                      to="/uncategorized"
                      label="Uncategorized"
                      icon={FolderOpenIcon}
                      badge={uncategorizedCount}
                    />
                    {categoriesStatus === 'loading' && (
                      <div role="status" aria-label="Loading categories">
                        <SidebarMenuSkeleton showIcon />
                        <SidebarMenuSkeleton showIcon />
                      </div>
                    )}
                    {categoriesStatus === 'error' && (
                      <SidebarMenuItem>
                        <SidebarMenuButton
                          disabled
                          tooltip={categoriesError ?? 'Unable to load categories'}
                        >
                          <FolderIcon />
                          <span>Unavailable</span>
                        </SidebarMenuButton>
                      </SidebarMenuItem>
                    )}
                    {categoriesStatus === 'ready' && categories.length === 0 && (
                      <SidebarMenuItem>
                        <SidebarMenuButton disabled tooltip="No categories yet">
                          <FolderIcon />
                          <span>No Categories</span>
                        </SidebarMenuButton>
                      </SidebarMenuItem>
                    )}
                    {categories.map((category) => (
                      <ShellNavItem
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
            </SidebarContent>
            <SidebarFooter className="select-none gap-2">
              <SidebarSeparator />
              <Tooltip>
                <TooltipTrigger asChild>
                  <div className="flex min-w-0 items-center gap-2 rounded-md bg-sidebar-accent/40 px-2 py-1.5">
                    <span
                      aria-hidden
                      className="flex size-7 shrink-0 items-center justify-center rounded-md bg-sidebar text-sidebar-foreground"
                    >
                      <ArchiveIcon className="size-3.5" />
                    </span>
                    <div className="min-w-0 flex-1">
                      <PrivacyText
                        hidden={privacyMode}
                        className="select-text truncate text-xs font-medium"
                      >
                        {activeVaultName}
                      </PrivacyText>
                      <p className="flex items-center gap-1 text-[10px] text-muted-foreground">
                        <span
                          aria-hidden
                          className="size-1.5 rounded-full bg-secondary shadow-[0_0_0_2px_color-mix(in_srgb,var(--secondary)_22%,transparent)]"
                        />
                        Unlocked
                      </p>
                    </div>
                  </div>
                </TooltipTrigger>
                <TooltipContent side="top" className="max-w-md break-all">
                  {session?.vaultPath}
                </TooltipContent>
              </Tooltip>
              <SidebarMenu>
                {canUpgradeMetadata && (
                  <SidebarMenuItem>
                    <SidebarMenuButton asChild variant="outline" tooltip="Upgrade metadata storage">
                      <NavLink to="/migration">
                        <ArrowUpCircleIcon />
                        <span>Upgrade metadata</span>
                      </NavLink>
                    </SidebarMenuButton>
                    <SidebarMenuBadge>v2</SidebarMenuBadge>
                  </SidebarMenuItem>
                )}
                <ShellNavItem to="/settings" label="Vault Settings" icon={SettingsIcon} />
                <SidebarMenuItem>
                  <LockConfirmDialog
                    trigger={
                      <SidebarMenuButton tooltip="Lock vault">
                        <LockIcon />
                        <span>Lock vault</span>
                      </SidebarMenuButton>
                    }
                    triggerAriaLabel="Lock vault"
                  />
                </SidebarMenuItem>
              </SidebarMenu>
            </SidebarFooter>
          </Sidebar>
          <SidebarInset>
            <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
              <main className="min-h-0 min-w-0 flex-1 overflow-auto bg-background p-4 sm:p-5 xl:p-6">
                <div className="mx-auto h-full min-h-full w-full max-w-screen-2xl">
                  <Outlet />
                </div>
              </main>
              <UiSlotOutlet name="inspector" className="flex shrink-0" />
            </div>
          </SidebarInset>
        </SidebarProvider>
      </div>
    </UiSlotsProvider>
  )
}

interface Crumb {
  label: string
  icon?: LucideIcon
  private?: boolean
}

function resolveCrumbs(pathname: string, categories: Category[]): Crumb[] {
  const segments = pathname.split('/').filter(Boolean)
  const [root, sub] = segments
  switch (root) {
    case undefined:
    case 'items':
      return [{ label: 'All Items', icon: ImageIcon }]
    case 'bulk-ingest':
      return [{ label: 'Bulk Ingest', icon: UploadIcon }]
    case 'tags':
      return [{ label: 'All Tags', icon: TagsIcon }]
    case 'uncategorized':
      return [{ label: 'Uncategorized', icon: FolderOpenIcon }]
    case 'settings':
      return [{ label: 'Vault Settings', icon: SettingsIcon }]
    case 'categories': {
      const base: Crumb = { label: 'Categories', icon: BoxesIcon }
      if (!sub) return [base]
      const category = categories.find((entry) => entry.id === sub)
      return [base, { label: category?.title ?? sub, icon: FolderIcon, private: true }]
    }
    default:
      return [{ label: 'NaiVault', icon: ArchiveIcon }]
  }
}

function HeaderBreadcrumb({
  categories,
  privacyMode
}: {
  categories: Category[]
  privacyMode: boolean
}): React.JSX.Element {
  const { pathname } = useLocation()
  const crumbs = resolveCrumbs(pathname, categories)

  return (
    <nav aria-label="Breadcrumb" className="app-no-drag flex min-w-0 items-center gap-1.5 text-sm">
      {crumbs.map((crumb, index) => {
        const Icon = crumb.icon
        const isLast = index === crumbs.length - 1
        return (
          <span key={`${crumb.label}-${index}`} className="flex min-w-0 items-center gap-1.5">
            {index > 0 && (
              <ChevronRightIcon
                aria-hidden
                className="size-3.5 shrink-0 text-muted-foreground/60"
              />
            )}
            {Icon && (
              <Icon
                aria-hidden
                className={cn(
                  'size-3.5 shrink-0',
                  isLast ? 'text-foreground' : 'text-muted-foreground'
                )}
              />
            )}
            <PrivacyText
              hidden={privacyMode && Boolean(crumb.private)}
              className={cn(
                'truncate',
                isLast ? 'font-medium text-foreground' : 'text-muted-foreground'
              )}
            >
              {crumb.label}
            </PrivacyText>
          </span>
        )
      })}
    </nav>
  )
}

function ShellNavItem({
  to,
  label,
  icon: Icon,
  badge,
  privacyMode = false,
  end = true
}: {
  to: string
  label: string
  icon: LucideIcon
  badge?: number
  privacyMode?: boolean
  end?: boolean
}): React.JSX.Element {
  const match = useMatch(end ? to : `${to}/*`)
  const isActive = Boolean(match)

  return (
    <SidebarMenuItem>
      <SidebarMenuButton
        asChild
        isActive={isActive}
        tooltip={privacyMode ? 'Hidden category' : label}
      >
        <NavLink to={to} end={end}>
          <Icon />
          <PrivacyText hidden={privacyMode}>{label}</PrivacyText>
        </NavLink>
      </SidebarMenuButton>
      {typeof badge === 'number' && <SidebarMenuBadge>{badge}</SidebarMenuBadge>}
    </SidebarMenuItem>
  )
}
