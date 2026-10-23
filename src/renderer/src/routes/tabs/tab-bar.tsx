import { PlusIcon, XIcon } from 'lucide-react'
import {
  useEffect,
  useRef,
  useState,
  type DragEvent,
  type KeyboardEvent,
  type MouseEvent,
  type WheelEvent
} from 'react'
import { PrivacyText } from '../../components/privacy-text'
import {
  ContextMenu,
  ContextMenuContent,
  ContextMenuItem,
  ContextMenuSeparator,
  ContextMenuShortcut,
  ContextMenuTrigger
} from '../../components/ui/context-menu'
import { Tooltip, TooltipContent, TooltipTrigger } from '../../components/ui/tooltip'
import { UiSlotOutlet } from '../../components/ui-slots'
import { useIsFullscreen } from '../../hooks/use-fullscreen'
import { usePlatform, type Platform } from '../../hooks/use-platform'
import { modifierShortcutHint } from '../../lib/keyboard-shortcuts'
import { cn } from '../../lib/utils'
import { usePrivacyMode } from '../../stores/privacy-mode'
import {
  activateTab,
  canReopenClosedTab,
  closeOtherTabs,
  closeTab,
  closeTabsToTheRight,
  currentEntry,
  duplicateTab,
  moveTab,
  openTab,
  reopenClosedTab,
  useActiveTabId,
  useTabs,
  type ShellTab
} from '../../stores/tabs'
import { useVaultSession } from '../session'
import { tabButtonId, tabPanelId } from './tab-ids'
import { describePage } from './tab-pages'

const TAB_DRAG_TYPE = 'application/x-naivault-tab'

interface DropTarget {
  tabId: string
  side: 'before' | 'after'
}

/**
 * The window's top bar is a strip of tabs, like a browser's: each tab is a page with its own
 * history and state. The active tab joins the content panel below it; the empty space after
 * the tabs drags the window, and the active page's actions sit at the right end.
 */
export function TabBar(): React.JSX.Element {
  const platform = usePlatform()
  const isFullscreen = useIsFullscreen()
  const macTrafficLightInset = platform === 'darwin' && !isFullscreen
  const tabs = useTabs()
  const activeTabId = useActiveTabId()
  const [dropTarget, setDropTarget] = useState<DropTarget | null>(null)
  const stripRef = useRef<HTMLDivElement | null>(null)

  // Keep the active tab in view when the strip overflows.
  useEffect(() => {
    if (!activeTabId) return
    // The whole tab, close button included.
    document.getElementById(tabButtonId(activeTabId))?.parentElement?.scrollIntoView?.({
      block: 'nearest',
      inline: 'nearest'
    })
  }, [activeTabId])

  const focusTab = (tab: ShellTab | undefined): void => {
    if (!tab) return
    activateTab(tab.id)
    document.getElementById(tabButtonId(tab.id))?.focus()
  }

  const onStripKeyDown = (event: KeyboardEvent<HTMLDivElement>): void => {
    const index = tabs.findIndex((tab) => tab.id === activeTabId)
    if (event.key === 'ArrowRight') focusTab(tabs[(index + 1) % tabs.length])
    else if (event.key === 'ArrowLeft') focusTab(tabs[(index - 1 + tabs.length) % tabs.length])
    else if (event.key === 'Home') focusTab(tabs[0])
    else if (event.key === 'End') focusTab(tabs[tabs.length - 1])
    else if (event.key === 'Delete' && activeTabId) closeTab(activeTabId)
    else return
    event.preventDefault()
  }

  // A vertical wheel scrolls an overflowing strip sideways.
  const onStripWheel = (event: WheelEvent<HTMLDivElement>): void => {
    const strip = stripRef.current
    if (!strip || event.deltaX !== 0 || strip.scrollWidth <= strip.clientWidth) return
    strip.scrollLeft += event.deltaY
  }

  const onDrop = (event: DragEvent, target: DropTarget): void => {
    const draggedId = event.dataTransfer.getData(TAB_DRAG_TYPE)
    setDropTarget(null)
    if (!draggedId || draggedId === target.tabId) return
    event.preventDefault()
    const rest = tabs.filter((tab) => tab.id !== draggedId)
    const index = rest.findIndex((tab) => tab.id === target.tabId)
    if (index < 0) return
    moveTab(draggedId, target.side === 'after' ? index + 1 : index)
  }

  const activeIndex = tabs.findIndex((tab) => tab.id === activeTabId)
  return (
    <header className="app-drag-region flex h-[38px] shrink-0 select-none items-end">
      {/* Room for the traffic lights on macOS, else for the rail below. */}
      <div aria-hidden className={cn('h-full shrink-0', macTrafficLightInset ? 'w-22' : 'w-14')} />
      <div
        ref={stripRef}
        role="tablist"
        aria-label="Open tabs"
        aria-orientation="horizontal"
        onKeyDown={onStripKeyDown}
        onWheel={onStripWheel}
        onDragLeave={(event) => {
          if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDropTarget(null)
        }}
        // Overlaps the panel's top border by a pixel, so the active tab joins the panel.
        className="app-no-drag no-scrollbar relative z-10 -mb-px flex h-8 min-w-0 items-stretch overflow-x-auto overflow-y-hidden"
      >
        {tabs.map((tab, index) => (
          <TabItem
            key={tab.id}
            tab={tab}
            active={tab.id === activeTabId}
            closable={tabs.length > 1}
            // Inactive neighbours are divided; the active tab's own edges are enough.
            divider={index !== activeIndex && index + 1 !== activeIndex && index < tabs.length - 1}
            hasTabsToTheRight={index < tabs.length - 1}
            dropSide={dropTarget?.tabId === tab.id ? dropTarget.side : null}
            onDragTarget={setDropTarget}
            onDrop={onDrop}
            platform={platform}
          />
        ))}
      </div>
      <NewTabButton platform={platform} />
      <div className="h-full min-w-6 flex-1" />
      <UiSlotOutlet
        name="tabActions"
        scope={activeTabId}
        className="app-no-drag mb-0.5 flex h-8 shrink-0 items-center gap-0.5 [&_[data-slot=button]]:size-7"
      />
      <div
        aria-hidden
        className={cn('h-full shrink-0', platform === 'win32' ? 'w-[9rem]' : 'w-2')}
      />
    </header>
  )
}

function TabItem({
  tab,
  active,
  closable,
  divider,
  hasTabsToTheRight,
  dropSide,
  onDragTarget,
  onDrop,
  platform
}: {
  tab: ShellTab
  active: boolean
  closable: boolean
  divider: boolean
  hasTabsToTheRight: boolean
  dropSide: DropTarget['side'] | null
  onDragTarget: (target: DropTarget | null) => void
  onDrop: (event: DragEvent, target: DropTarget) => void
  platform: Platform
}): React.JSX.Element {
  const { categories } = useVaultSession()
  const [privacyMode] = usePrivacyMode()
  const page = describePage(currentEntry(tab).pathname, categories)
  const hideLabel = privacyMode && Boolean(page.private)
  const Icon = page.icon

  const dropSideFor = (event: DragEvent<HTMLElement>): DropTarget['side'] => {
    const rect = event.currentTarget.getBoundingClientRect()
    return event.clientX < rect.left + rect.width / 2 ? 'before' : 'after'
  }

  // Middle-click closes, as in a browser; swallow its autoscroll.
  const onMouseDown = (event: MouseEvent): void => {
    if (event.button === 1) event.preventDefault()
  }
  const onAuxClick = (event: MouseEvent): void => {
    if (event.button !== 1 || !closable) return
    event.preventDefault()
    closeTab(tab.id)
  }

  return (
    <ContextMenu>
      <ContextMenuTrigger asChild>
        <div
          draggable
          onDragStart={(event) => {
            event.dataTransfer.setData(TAB_DRAG_TYPE, tab.id)
            event.dataTransfer.effectAllowed = 'move'
          }}
          onDragOver={(event) => {
            if (!event.dataTransfer.types.includes(TAB_DRAG_TYPE)) return
            event.preventDefault()
            event.dataTransfer.dropEffect = 'move'
            onDragTarget({ tabId: tab.id, side: dropSideFor(event) })
          }}
          onDrop={(event) => onDrop(event, { tabId: tab.id, side: dropSideFor(event) })}
          onDragEnd={() => onDragTarget(null)}
          onMouseDown={onMouseDown}
          onAuxClick={onAuxClick}
          data-active={active ? 'true' : undefined}
          className={cn(
            'group/tab relative flex h-full min-w-24 max-w-60 shrink-0 items-center rounded-t-[10px] border border-b-0 transition-[background-color,color] duration-150 ease-soft',
            active
              ? 'border-sidebar-border/80 bg-background text-foreground'
              : 'border-transparent text-sidebar-foreground/60 hover:bg-sidebar-accent/50 hover:text-sidebar-foreground'
          )}
        >
          <button
            type="button"
            role="tab"
            id={tabButtonId(tab.id)}
            aria-selected={active}
            aria-controls={tabPanelId(tab.id)}
            tabIndex={active ? 0 : -1}
            onClick={() => activateTab(tab.id)}
            title={hideLabel ? undefined : page.label}
            className="flex h-full min-w-0 flex-1 items-center gap-2 rounded-t-[9px] pr-1 pl-3 text-left text-[13px] outline-hidden focus-visible:ring-2 focus-visible:ring-sidebar-ring focus-visible:ring-inset"
          >
            <Icon
              aria-hidden
              className={cn('size-3.5 shrink-0', active ? 'text-secondary' : 'opacity-80')}
            />
            {/* Keyed so a new page title eases in rather than swapping abruptly. */}
            <span
              key={page.label}
              className="min-w-0 flex-1 truncate animate-in fade-in-0 duration-200 ease-soft"
            >
              <PrivacyText hidden={hideLabel}>{page.label}</PrivacyText>
            </span>
          </button>
          {closable && (
            <button
              type="button"
              aria-label={hideLabel ? 'Close tab' : `Close ${page.label}`}
              tabIndex={-1}
              onClick={() => closeTab(tab.id)}
              className={cn(
                'mr-1.5 flex size-5 shrink-0 items-center justify-center rounded-[5px] text-current opacity-0 outline-hidden transition-[opacity,background-color] duration-150 ease-soft hover:bg-sidebar-accent group-hover/tab:opacity-70 hover:opacity-100! focus-visible:opacity-100',
                active && 'opacity-60'
              )}
            >
              <XIcon aria-hidden className="size-3.5" />
            </button>
          )}
          {divider && (
            <span
              aria-hidden
              className="pointer-events-none absolute top-1/2 right-0 h-4 w-px -translate-y-1/2 bg-sidebar-border transition-opacity group-hover/tab:opacity-0"
            />
          )}
          {dropSide && (
            <span
              aria-hidden
              className={cn(
                'pointer-events-none absolute inset-y-1 w-0.5 rounded-full bg-secondary',
                dropSide === 'before' ? '-left-px' : '-right-px'
              )}
            />
          )}
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuItem onSelect={() => openTab()}>
          New Tab
          <ContextMenuShortcut>{modifierShortcutHint('T', platform)}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => duplicateTab(tab.id)}>Duplicate Tab</ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem disabled={!closable} onSelect={() => closeTab(tab.id)}>
          Close Tab
          <ContextMenuShortcut>{modifierShortcutHint('W', platform)}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuItem disabled={!closable} onSelect={() => closeOtherTabs(tab.id)}>
          Close Other Tabs
        </ContextMenuItem>
        <ContextMenuItem disabled={!hasTabsToTheRight} onSelect={() => closeTabsToTheRight(tab.id)}>
          Close Tabs to the Right
        </ContextMenuItem>
        <ContextMenuSeparator />
        <ContextMenuItem disabled={!canReopenClosedTab()} onSelect={reopenClosedTab}>
          Reopen Closed Tab
          <ContextMenuShortcut>
            {platform === 'darwin' ? '⇧⌘T' : 'Ctrl+Shift+T'}
          </ContextMenuShortcut>
        </ContextMenuItem>
      </ContextMenuContent>
    </ContextMenu>
  )
}

function NewTabButton({ platform }: { platform: Platform }): React.JSX.Element {
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          aria-label="New tab"
          onClick={() => openTab()}
          className="app-no-drag mb-[3px] ml-1 flex size-7 shrink-0 items-center justify-center rounded-item text-sidebar-foreground/60 outline-hidden transition-[background-color,color] duration-150 ease-soft hover:bg-sidebar-accent hover:text-sidebar-foreground focus-visible:ring-2 focus-visible:ring-sidebar-ring [&_svg]:size-4"
        >
          <PlusIcon aria-hidden />
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom">New tab ({modifierShortcutHint('T', platform)})</TooltipContent>
    </Tooltip>
  )
}
