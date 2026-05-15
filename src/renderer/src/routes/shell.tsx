import {
  ArchiveIcon,
  BoxesIcon,
  FolderIcon,
  ImageIcon,
  SettingsIcon,
  TagsIcon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { Navigate, NavLink, Outlet, useLocation } from 'react-router-dom'
import { Badge } from '../components/ui/badge'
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

  return (
    <SidebarProvider>
      <Sidebar collapsible="icon">
        <SidebarHeader>
          <SidebarMenu>
            <SidebarMenuItem>
              <SidebarMenuButton size="lg" asChild tooltip="NaiVault">
                <NavLink to="/items">
                  <ArchiveIcon />
                  <span>NaiVault</span>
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
                <ShellNavItem to="/categories" label="Manage Categories" icon={BoxesIcon} />
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
          <SidebarSeparator />
          <SidebarGroup>
            <SidebarGroupLabel>Categories</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu>
                {categoriesStatus === 'loading' && (
                  <>
                    <SidebarMenuSkeleton aria-label="Loading categories" showIcon />
                    <SidebarMenuSkeleton aria-label="Loading categories" showIcon />
                  </>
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
        </SidebarContent>
        <SidebarFooter>
          <SidebarSeparator />
          <SidebarMenu>
            <ShellNavItem to="/settings" label="Vault Settings" icon={SettingsIcon} />
          </SidebarMenu>
          <div className="truncate px-2 text-xs text-muted-foreground">
            {vaultName(session?.vaultPath)}
          </div>
        </SidebarFooter>
        <SidebarRail />
      </Sidebar>
      <SidebarInset>
        <header className="flex h-12 shrink-0 items-center gap-2 border-b px-4">
          <SidebarTrigger />
          <Separator orientation="vertical" className="h-5" />
          <div className="flex min-w-0 items-center gap-2 text-sm">
            <Badge variant="outline">Unlocked</Badge>
            <span className="truncate text-muted-foreground">{session?.vaultPath}</span>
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
  badge
}: {
  to: string
  label: string
  icon: LucideIcon
  badge?: number
}): React.JSX.Element {
  const location = useLocation()
  const isActive = location.pathname === to

  return (
    <SidebarMenuItem>
      <SidebarMenuButton asChild isActive={isActive} tooltip={label}>
        <NavLink to={to}>
          <Icon />
          <span>{label}</span>
        </NavLink>
      </SidebarMenuButton>
      {typeof badge === 'number' && <SidebarMenuBadge>{badge}</SidebarMenuBadge>}
    </SidebarMenuItem>
  )
}
