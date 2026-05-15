import {
  ArchiveIcon,
  BoxesIcon,
  FolderIcon,
  ImageIcon,
  LockIcon,
  SettingsIcon,
  TagsIcon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { Navigate, NavLink, Outlet, useLocation, useMatch } from 'react-router-dom'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import { Separator } from '../components/ui/separator'
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarProvider,
  SidebarRail,
  SidebarSeparator,
  SidebarTrigger
} from '../components/ui/sidebar'
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { vaultName } from '../lib/session-utils'
import { BootScreen } from './locked'
import { useVaultSession } from './session'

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

  return (
    <SidebarProvider>
      <Sidebar collapsible="icon">
        <SidebarHeader>
          <SidebarMenu>
            <SidebarMenuItem>
              <SidebarMenuButton size="lg" asChild tooltip={activeVaultName}>
                <NavLink to="/items" end>
                  <ArchiveIcon />
                  <div className="flex min-w-0 flex-col leading-tight">
                    <span className="truncate font-semibold">NaiVault</span>
                    <span className="truncate text-[11px] text-muted-foreground">
                      {activeVaultName}
                    </span>
                  </div>
                </NavLink>
              </SidebarMenuButton>
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarHeader>
        <SidebarContent>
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
          <SidebarGroup>
            <SidebarGroupLabel>Categories</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu>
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
                    icon={FolderIcon}
                    badge={category.imageCount}
                  />
                ))}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
          <SidebarSeparator />
          <SidebarGroup>
            <SidebarGroupContent>
              <SidebarMenu>
                <ShellNavItem to="/settings" label="Vault Settings" icon={SettingsIcon} />
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        </SidebarContent>
        <SidebarFooter>
          <SidebarSeparator />
          <SidebarMenu>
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
          <div className="truncate px-2 text-xs text-muted-foreground">{activeVaultName}</div>
        </SidebarFooter>
        <SidebarRail />
      </Sidebar>
      <SidebarInset>
        <header className="app-drag-region flex h-12 shrink-0 items-center gap-2 border-b px-4 pl-20 sm:pl-4">
          <Tooltip>
            <TooltipTrigger asChild>
              <SidebarTrigger aria-label="Toggle sidebar" className="app-no-drag" />
            </TooltipTrigger>
            <TooltipContent>Toggle sidebar (⌘B)</TooltipContent>
          </Tooltip>
          <Separator orientation="vertical" className="h-5" />
          <div className="flex min-w-0 items-center gap-2 text-sm">
            <Badge variant="outline">Unlocked</Badge>
            <Tooltip>
              <TooltipTrigger asChild>
                <span className="app-no-drag max-w-[40ch] truncate text-muted-foreground">
                  {activeVaultName}
                </span>
              </TooltipTrigger>
              <TooltipContent className="max-w-md break-all">{session?.vaultPath}</TooltipContent>
            </Tooltip>
          </div>
          <div className="ml-auto flex items-center gap-1">
            <LockConfirmDialog
              trigger={
                <Button
                  variant="ghost"
                  size="icon"
                  className="app-no-drag"
                  aria-label="Lock vault now"
                >
                  <LockIcon />
                </Button>
              }
              triggerAriaLabel="Lock vault now"
            />
          </div>
        </header>
        <main className="min-h-0 flex-1 overflow-auto p-4">
          <Outlet />
        </main>
      </SidebarInset>
    </SidebarProvider>
  )
}

function ShellNavItem({
  to,
  label,
  icon: Icon,
  badge,
  end = true
}: {
  to: string
  label: string
  icon: LucideIcon
  badge?: number
  end?: boolean
}): React.JSX.Element {
  const match = useMatch(end ? to : `${to}/*`)
  const isActive = Boolean(match)

  return (
    <SidebarMenuItem>
      <SidebarMenuButton asChild isActive={isActive} tooltip={label}>
        <NavLink to={to} end={end}>
          <Icon />
          <span>{label}</span>
        </NavLink>
      </SidebarMenuButton>
      {typeof badge === 'number' && <SidebarMenuBadge>{badge}</SidebarMenuBadge>}
    </SidebarMenuItem>
  )
}
