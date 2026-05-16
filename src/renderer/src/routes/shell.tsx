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
import { useMemo, useState } from 'react'
import { Navigate, NavLink, Outlet, useLocation, useMatch } from 'react-router-dom'
import type { Category } from '../../../shared'
import { InspectorSlot, InspectorSlotProvider } from '../components/inspector-slot'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle
} from '../components/ui/alert-dialog'
import { Button } from '../components/ui/button'
import { Checkbox } from '../components/ui/checkbox'
import { Label } from '../components/ui/label'
import { Progress } from '../components/ui/progress'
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
  const { session, categories, categoriesError, categoriesStatus, migrateVaultSchema } =
    useVaultSession()
  const activeVaultName = vaultName(session?.vaultPath)
  const [privacyMode] = usePrivacyMode()
  const platform = usePlatform()
  const isMac = platform === 'darwin'
  const isWindows = platform === 'win32'
  const galleryCache = useGalleryCache(session?.id ?? '')
  const uncategorizedCount = useMemo(
    () =>
      galleryCache.items.reduce(
        (count, item) => (item.categories.length === 0 ? count + 1 : count),
        0
      ),
    [galleryCache.items]
  )
  const [migrationBusy, setMigrationBusy] = useState(false)
  const [migrationDialogOpen, setMigrationDialogOpen] = useState(false)
  const [migrationProgress, setMigrationProgress] = useState(0)
  const [keepV1Backcompat, setKeepV1Backcompat] = useState(false)
  const canUpgradeMetadata = Boolean(session?.needsMigration)

  const handleUpgradeClick = (): void => {
    setMigrationProgress(0)
    setKeepV1Backcompat(false)
    setMigrationDialogOpen(true)
  }

  const handleMigrationUpgrade = async (): Promise<void> => {
    if (!session) return
    setMigrationBusy(true)
    setMigrationProgress(35)
    try {
      await migrateVaultSchema(keepV1Backcompat ? 1 : null)
      setMigrationProgress(100)
      setMigrationDialogOpen(false)
    } finally {
      setMigrationBusy(false)
    }
  }

  return (
    <div className="flex h-svh min-w-0 flex-col overflow-hidden bg-sidebar">
      <header
        className={cn(
          'app-drag-region flex h-12 shrink-0 select-none items-center border-b border-sidebar-border bg-[oklch(0.96_0_0)] text-sidebar-foreground dark:bg-[oklch(0.12_0_0)]'
        )}
      >
        <div
          className={cn('flex shrink-0 items-center gap-2', isMac ? 'pl-[6.25rem] pr-3' : 'px-4')}
          style={{ width: `${SIDEBAR_WIDTH_REM}rem` }}
        >
          <NavLink
            to="/items"
            end
            className="app-no-drag flex min-w-0 items-center gap-2 rounded-md px-1 py-1 text-sm hover:bg-sidebar-accent/60"
          >
            <span
              aria-hidden
              className="flex size-6 shrink-0 items-center justify-center rounded-md bg-sidebar-accent text-sidebar-accent-foreground"
            >
              <ArchiveIcon className="size-3.5" />
            </span>
            <span className="truncate font-semibold">NaiVault</span>
          </NavLink>
        </div>
        <div aria-hidden role="separator" className="my-auto h-6 w-px shrink-0 bg-sidebar-border" />
        <div className="flex min-w-0 flex-1 items-center gap-2 px-4">
          <HeaderBreadcrumb categories={categories} privacyMode={privacyMode} />
        </div>
        <div
          id="naivault-header-right-slot"
          className={cn(
            'app-no-drag ml-auto flex shrink-0 items-center gap-2',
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
                      badge={category.imageCount}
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
                    <p className="select-text truncate text-xs font-medium">{activeVaultName}</p>
                    <p className="flex items-center gap-1 text-[10px] text-muted-foreground">
                      <span
                        aria-hidden
                        className="size-1.5 rounded-full bg-emerald-500 shadow-[0_0_0_2px_rgba(16,185,129,0.18)]"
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
                  <SidebarMenuButton
                    variant="outline"
                    tooltip="Upgrade metadata storage"
                    onClick={handleUpgradeClick}
                  >
                    <ArrowUpCircleIcon />
                    <span>Upgrade metadata</span>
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
          <InspectorSlotProvider>
            <div className="flex min-h-0 min-w-0 flex-1 overflow-hidden">
              <main className="min-h-0 min-w-0 flex-1 overflow-auto bg-background p-4">
                <Outlet />
              </main>
              <InspectorSlot />
            </div>
          </InspectorSlotProvider>
        </SidebarInset>
      </SidebarProvider>
      <AlertDialog
        open={migrationDialogOpen}
        onOpenChange={(open) => {
          if (!migrationBusy) setMigrationDialogOpen(open)
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Upgrade vault metadata storage?</AlertDialogTitle>
            <AlertDialogDescription>
              This v1 vault can stay open as-is. Upgrading writes schema_version 2 and stores
              compact encrypted v2 metadata records so future imports preserve per-character tags
              and undesired content.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <div className="flex items-start gap-3 rounded-md border border-border p-3">
            <Checkbox
              id="keep-v1-backcompat"
              checked={keepV1Backcompat}
              disabled={migrationBusy}
              onCheckedChange={(checked) => setKeepV1Backcompat(checked === true)}
            />
            <div className="grid gap-1.5">
              <Label htmlFor="keep-v1-backcompat" className="leading-none">
                Keep v1 compatibility
              </Label>
              <p className="text-sm text-muted-foreground">
                Also maintain v1 caption metadata for older NaiVault builds. Leave this off for the
                smaller v2-only layout.
              </p>
            </div>
          </div>
          {migrationBusy && (
            <div className="grid gap-2" role="status" aria-label="Upgrading vault metadata">
              <Progress value={migrationProgress} />
              <p className="text-xs text-muted-foreground">
                Writing compact metadata records. Keep NaiVault open until this finishes.
              </p>
            </div>
          )}
          <AlertDialogFooter>
            <AlertDialogCancel
              disabled={migrationBusy}
              onClick={() => setMigrationDialogOpen(false)}
            >
              Cancel
            </AlertDialogCancel>
            <Button disabled={migrationBusy} onClick={() => void handleMigrationUpgrade()}>
              {migrationBusy ? 'Upgrading...' : 'Upgrade to v2'}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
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
