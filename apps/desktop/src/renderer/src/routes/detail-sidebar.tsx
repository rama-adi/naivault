import { FolderIcon, FolderOpenIcon, ImageIcon, RefreshCwIcon, type LucideIcon } from 'lucide-react'
import { useCallback, useEffect, useMemo } from 'react'
import { NavLink, useLocation, useMatch } from 'react-router-dom'
import { PrivacyText } from '../components/privacy-text'
import { useDetailSidebarHiddenByPage } from '../components/shell-layout'
import { UiSlotOutlet } from '../components/ui-slots'
import {
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarProvider
} from '../components/ui/sidebar'
import { VaultSwitcher } from '../components/vault-switcher'
import { cn } from '../lib/utils'
import { useGalleryItems } from '../stores/gallery-cache'
import { usePrivacyMode } from '../stores/privacy-mode'
import { useTabState } from '../stores/tab-state'
import { useVaultSession } from './session'
import { describePage } from './tabs/tab-pages'
import { useOpenInNewTab } from './tabs/use-open-in-new-tab'

/** The last choice, which a new tab starts with. Each tab then keeps its own. */
const DETAIL_SIDEBAR_STORAGE_KEY = 'naivault.shell.detail-sidebar-open'

/**
 * One tab's page with its collapsible detail sidebar (the page title and the vault library)
 * beside it. Each tab shows or hides its own sidebar, so the two panes of a split each have
 * one. Only the focused tab answers ⌘B.
 */
export function TabSidebarFrame({
  tabId,
  focused,
  children
}: {
  tabId: string
  focused: boolean
  children: React.ReactNode
}): React.JSX.Element {
  const [open, setOpen] = useTabState('shell.detailSidebarOpen', readDetailSidebarOpen)
  const hiddenByPage = useDetailSidebarHiddenByPage(tabId)
  const show = open && !hiddenByPage
  const onOpenChange = useCallback(
    (next: boolean) => {
      setOpen(next)
      writeDetailSidebarOpen(next)
    },
    [setOpen]
  )
  return (
    <SidebarProvider
      open={open}
      onOpenChange={onOpenChange}
      keyboardShortcut={focused}
      className="min-h-0 min-w-0 flex-1"
    >
      {/* Stays mounted so collapsing animates its width instead of popping. */}
      <div
        className={cn(
          'flex shrink-0 overflow-hidden transition-[width,opacity] duration-300 ease-soft',
          show ? 'w-60 opacity-100' : 'w-0 opacity-0'
        )}
        aria-hidden={!show}
        inert={!show}
      >
        <DetailSidebar tabId={tabId} />
      </div>
      {children}
    </SidebarProvider>
  )
}

function DetailSidebar({ tabId }: { tabId: string }): React.JSX.Element {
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
        scope={tabId}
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
  const openInNewTab = useOpenInNewTab(to)

  return (
    <SidebarMenuItem>
      <SidebarMenuButton asChild isActive={isActive}>
        <NavLink to={to} end {...openInNewTab}>
          <Icon />
          <PrivacyText hidden={privacyMode}>{label}</PrivacyText>
        </NavLink>
      </SidebarMenuButton>
      {badge !== undefined && <SidebarMenuBadge>{badge}</SidebarMenuBadge>}
    </SidebarMenuItem>
  )
}

function PageTitle({ className }: { className?: string }): React.JSX.Element {
  const { pathname } = useLocation()
  const { categories } = useVaultSession()
  const [privacyMode] = usePrivacyMode()
  const title = describePage(pathname, categories)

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
