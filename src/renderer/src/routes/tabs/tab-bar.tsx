import { ChevronLeftIcon, ChevronRightIcon, PlusIcon, XIcon, type LucideIcon } from 'lucide-react'
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
  type MouseEvent,
  type PointerEvent as ReactPointerEvent,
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
import { useHistoryNavigation } from '../../hooks/use-history-navigation'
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
  snapTab,
  splitActiveTab,
  splitOf,
  swapSplit,
  unsplitTab,
  useActiveSplit,
  useActiveTabId,
  useSplits,
  useTabs,
  type ShellTab,
  type SplitSide
} from '../../stores/tabs'
import { useVaultSession } from '../session'
import { setTabDrag, TAB_CONTENT_AREA_ATTRIBUTE } from './tab-drag'
import { tabButtonId, tabPanelId } from './tab-ids'
import { describePage } from './tab-pages'
import { reorderIndex, reorderShift, type TabSlot } from './tab-reorder'

/** How far the pointer moves before a press on a tab becomes a drag. */
const DRAG_THRESHOLD_PX = 5
/** How far below the strip a dragged tab has to go before the page's snap zones take over. */
const SNAP_PULL_PX = 24
const SETTLE_MS = 180

interface TabDrag {
  tabId: string
  from: number
  dx: number
  target: number
  width: number
  snap: SplitSide | null
}

/**
 * The window's top bar is a strip of tabs, like a browser's: each tab is a page with its own
 * history and state. The active tab joins the content panel below it; the empty space after
 * the tabs drags the window, and the active page's actions sit at the right end. Dragging a
 * tab slides the others aside; pulling it down onto the page snaps it to one half.
 */
export function TabBar(): React.JSX.Element {
  const platform = usePlatform()
  const isFullscreen = useIsFullscreen()
  const macTrafficLightInset = platform === 'darwin' && !isFullscreen
  const tabs = useTabs()
  const splits = useSplits()
  const activeTabId = useActiveTabId()
  const activeSplit = useActiveSplit()
  const [drag, setDrag] = useState<TabDrag | null>(null)
  // One frame without transitions after a drop, so tabs that slid aside do not slide again
  // when their new order lands.
  const [settling, setSettling] = useState(false)
  const settleRef = useRef<{ tabId: string; fromLeft: number } | null>(null)
  const suppressClickRef = useRef(false)
  const stripRef = useRef<HTMLDivElement | null>(null)

  // Keep the active tab in view when the strip overflows.
  useEffect(() => {
    if (!activeTabId) return
    tabElement(activeTabId)?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' })
  }, [activeTabId])

  // The dropped tab glides from where it was let go into its new slot.
  useLayoutEffect(() => {
    const settle = settleRef.current
    if (!settle) return
    settleRef.current = null
    const element = tabElement(settle.tabId)
    if (!element) return
    const delta = settle.fromLeft - element.getBoundingClientRect().left
    if (delta === 0) return
    element.animate?.([{ transform: `translateX(${delta}px)` }, { transform: 'translateX(0)' }], {
      duration: SETTLE_MS,
      easing: 'cubic-bezier(0.2, 0, 0, 1)'
    })
  }, [tabs])

  useEffect(() => {
    if (!settling) return undefined
    const frame = requestAnimationFrame(() => setSettling(false))
    return () => cancelAnimationFrame(frame)
  }, [settling])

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

  const onTabPointerDown = (event: ReactPointerEvent<HTMLElement>, tabId: string): void => {
    if (event.button !== 0 || event.pointerType === 'touch') return
    // The close button is not a drag handle.
    if ((event.target as Element).closest('[data-tab-close]')) return
    const element = event.currentTarget
    const pointerId = event.pointerId
    const startX = event.clientX
    const startY = event.clientY
    const from = tabs.findIndex((tab) => tab.id === tabId)
    const slots: TabSlot[] = tabs.map((tab) => {
      const rect = tabElement(tab.id)?.getBoundingClientRect()
      return { left: rect?.left ?? 0, width: rect?.width ?? 0 }
    })
    const stripBottom = stripRef.current?.getBoundingClientRect().bottom ?? 0
    let current: TabDrag | null = null

    const onMove = (move: PointerEvent): void => {
      const dx = move.clientX - startX
      const dy = move.clientY - startY
      if (!current && Math.hypot(dx, dy) < DRAG_THRESHOLD_PX) return
      if (!current) element.setPointerCapture?.(pointerId)
      const snap = snapZoneAt(move.clientX, move.clientY, stripBottom)
      current = {
        tabId,
        from,
        dx: snap ? 0 : dx,
        target: snap ? from : reorderIndex(slots, from, dx),
        width: slots[from]?.width ?? 0,
        snap
      }
      setDrag(current)
      setTabDrag({ tabId: snap ? tabId : null, zone: snap })
    }

    const onUp = (): void => {
      window.removeEventListener('pointermove', onMove)
      window.removeEventListener('pointerup', onUp)
      window.removeEventListener('pointercancel', onCancel)
      const done = current
      current = null
      setTabDrag({ tabId: null, zone: null })
      if (!done) return
      // The press ended a drag, not a click on the tab.
      suppressClickRef.current = true
      if (done.snap) {
        setDrag(null)
        snapTab(done.tabId, done.snap)
        return
      }
      if (done.target !== done.from) {
        settleRef.current = { tabId: done.tabId, fromLeft: (slots[done.from]?.left ?? 0) + done.dx }
        setSettling(true)
        moveTab(done.tabId, done.target)
      } else if (done.dx !== 0) {
        // Let go in its own slot: glide back.
        tabElement(done.tabId)?.animate?.(
          [{ transform: `translateX(${done.dx}px)` }, { transform: 'translateX(0)' }],
          { duration: SETTLE_MS, easing: 'cubic-bezier(0.2, 0, 0, 1)' }
        )
      }
      setDrag(null)
      activateTab(done.tabId)
    }

    const onCancel = (): void => {
      current = null
      onUp()
    }

    window.addEventListener('pointermove', onMove)
    window.addEventListener('pointerup', onUp)
    window.addEventListener('pointercancel', onCancel)
  }

  const onTabClick = (tabId: string): void => {
    if (suppressClickRef.current) {
      suppressClickRef.current = false
      return
    }
    activateTab(tabId)
  }

  const visible = new Set(activeSplit ? [activeSplit.left, activeSplit.right] : [activeTabId])
  const shiftOf = (index: number, tabId: string): number => {
    if (!drag) return 0
    if (drag.tabId === tabId) return drag.dx
    return drag.snap ? 0 : reorderShift(index, drag.from, drag.target, drag.width)
  }
  return (
    <header className="app-drag-region flex h-[38px] shrink-0 select-none items-end">
      {/* After the traffic lights on macOS, else over the rail below. */}
      <HistoryButtons
        platform={platform}
        className={macTrafficLightInset ? 'pr-1.5 pl-20' : 'w-14 justify-center'}
      />
      <div
        ref={stripRef}
        role="tablist"
        aria-label="Open tabs"
        aria-orientation="horizontal"
        onKeyDown={onStripKeyDown}
        onWheel={onStripWheel}
        // Overlaps the panel's top border by a pixel, so the active tab joins the panel.
        className="app-no-drag no-scrollbar relative z-10 -mb-px flex h-8 min-w-0 items-stretch overflow-x-auto overflow-y-hidden"
      >
        {tabs.map((tab, index) => {
          const pair = splitOf(splits, tab.id)
          // A pair is one tab with two halves, [ left | right ], drawn at its left tab.
          if (pair?.right === tab.id && tabs[index - 1]?.id === pair.left) return null
          const grouped = pair?.left === tab.id && tabs[index + 1]?.id === pair.right
          const members = grouped ? [tab, tabs[index + 1]] : [tab]
          const last = members[members.length - 1]
          const next = tabs[index + members.length]
          const showing = members.some((member) => visible.has(member.id))
          const items = members.map((member, offset) => {
            const dragging = drag?.tabId === member.id
            return (
              <TabItem
                key={member.id}
                tab={member}
                active={member.id === activeTabId}
                // The other half of the showing split.
                partner={member.id !== activeTabId && visible.has(member.id)}
                half={grouped ? (offset === 0 ? 'left' : 'right') : null}
                paired={Boolean(splitOf(splits, member.id))}
                closable={tabs.length > 1}
                hasTabsToTheRight={tabs.indexOf(member) < tabs.length - 1}
                // A dragged half lifts out of its pair; the pair moves with it on drop.
                shift={grouped && !dragging ? 0 : shiftOf(index + offset, member.id)}
                dragging={dragging}
                lifted={dragging && Boolean(drag?.snap)}
                animate={!settling && !dragging && Boolean(drag)}
                onPointerDown={onTabPointerDown}
                onClick={onTabClick}
                platform={platform}
              />
            )
          })
          // Hidden neighbours are divided; showing tabs and pairs have their own edges.
          const divider = Boolean(next) && !showing && !visible.has(next.id)
          if (!grouped) {
            return (
              <TabSlot key={tab.id} divider={divider}>
                {items}
              </TabSlot>
            )
          }
          const groupDragging = members.some((member) => drag?.tabId === member.id)
          const groupShift = groupDragging ? 0 : shiftOf(index, tab.id)
          return (
            <TabSlot
              key={`${tab.id}+${last.id}`}
              divider={divider}
              group
              showing={showing}
              shift={groupShift}
              animate={!settling && !groupDragging && Boolean(drag)}
            >
              {items[0]}
              <span aria-hidden className="h-4 w-px shrink-0 self-center bg-sidebar-border/90" />
              {items[1]}
            </TabSlot>
          )
        })}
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

/** A tab's outer element (the one that moves), found by its tab button. */
function tabElement(tabId: string): HTMLElement | null {
  return document.getElementById(tabButtonId(tabId))?.parentElement ?? null
}

/** The page half under the pointer, once a dragged tab is pulled down out of the strip. */
function snapZoneAt(x: number, y: number, stripBottom: number): SplitSide | null {
  if (y < stripBottom + SNAP_PULL_PX) return null
  const area = document.querySelector(`[${TAB_CONTENT_AREA_ATTRIBUTE}]`)
  const rect = area?.getBoundingClientRect()
  if (!rect || x < rect.left || x > rect.right || y > rect.bottom) return null
  return x < rect.left + rect.width / 2 ? 'left' : 'right'
}

/**
 * Where a tab sits in the strip: on its own, or a split pair's two halves in one frame. Draws
 * the divider to the next tab.
 */
function TabSlot({
  group = false,
  showing = false,
  divider,
  shift = 0,
  animate = false,
  children
}: {
  group?: boolean
  /** The pair is the page on screen. */
  showing?: boolean
  divider: boolean
  shift?: number
  animate?: boolean
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <div
      data-split-pair={group ? 'true' : undefined}
      style={shift ? { transform: `translateX(${shift}px)` } : undefined}
      className={cn(
        'group/slot relative flex h-full shrink-0',
        group &&
          'rounded-t-[10px] border border-b-0 transition-[background-color,border-color] duration-150 ease-soft',
        group &&
          (showing
            ? 'border-sidebar-border/80 bg-background'
            : 'border-sidebar-border/45 hover:bg-sidebar-accent/40'),
        animate && 'transition-[transform,background-color,border-color] duration-200'
      )}
    >
      {children}
      {divider && (
        <span
          aria-hidden
          className="pointer-events-none absolute top-1/2 -right-px h-4 w-px -translate-y-1/2 bg-sidebar-border transition-opacity group-hover/slot:opacity-0"
        />
      )}
    </div>
  )
}

function TabItem({
  tab,
  active,
  partner,
  half,
  paired,
  closable,
  hasTabsToTheRight,
  shift,
  dragging,
  lifted,
  animate,
  onPointerDown,
  onClick,
  platform
}: {
  tab: ShellTab
  active: boolean
  partner: boolean
  /** One half of a split pair's tab; the pair's frame draws the edges. */
  half: SplitSide | null
  /** In a split pair, for the menu. */
  paired: boolean
  closable: boolean
  hasTabsToTheRight: boolean
  shift: number
  dragging: boolean
  lifted: boolean
  animate: boolean
  onPointerDown: (event: ReactPointerEvent<HTMLElement>, tabId: string) => void
  onClick: (tabId: string) => void
  platform: Platform
}): React.JSX.Element {
  const { categories } = useVaultSession()
  const [privacyMode] = usePrivacyMode()
  const page = describePage(currentEntry(tab).pathname, categories)
  const hideLabel = privacyMode && Boolean(page.private)
  const Icon = page.icon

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
          onPointerDown={(event) => onPointerDown(event, tab.id)}
          onMouseDown={onMouseDown}
          onAuxClick={onAuxClick}
          data-active={active ? 'true' : undefined}
          data-split={half ?? undefined}
          style={shift ? { transform: `translateX(${shift}px)` } : undefined}
          className={cn(
            'group/tab relative flex h-full min-w-24 max-w-60 shrink-0 items-center rounded-t-[10px] border border-b-0 transition-[background-color,color,opacity] duration-150 ease-soft',
            half
              ? // Inside the pair's frame: no edges of its own, only the text says which half
                // is focused.
                cn(
                  'border-transparent',
                  half === 'left' ? 'rounded-tr-none' : 'rounded-tl-none',
                  active
                    ? 'text-foreground'
                    : partner
                      ? 'text-sidebar-foreground/70 hover:text-sidebar-foreground'
                      : 'text-sidebar-foreground/60 hover:text-sidebar-foreground'
                )
              : active
                ? 'border-sidebar-border/80 bg-background text-foreground'
                : 'border-transparent text-sidebar-foreground/60 hover:bg-sidebar-accent/50 hover:text-sidebar-foreground',
            animate && 'transition-[transform,background-color,color] duration-200',
            // Lifted over its neighbours, so it needs a solid face.
            dragging &&
              'z-20 cursor-grabbing border-sidebar-border/80 bg-sidebar-accent text-sidebar-foreground shadow-[0_6px_18px_-8px_rgb(0_0_0/0.7)]',
            lifted && 'opacity-50'
          )}
        >
          <button
            type="button"
            role="tab"
            id={tabButtonId(tab.id)}
            aria-selected={active}
            aria-controls={tabPanelId(tab.id)}
            tabIndex={active ? 0 : -1}
            onClick={() => onClick(tab.id)}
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
              data-tab-close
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
        </div>
      </ContextMenuTrigger>
      <ContextMenuContent className="w-56">
        <ContextMenuItem onSelect={() => openTab()}>
          New Tab
          <ContextMenuShortcut>{modifierShortcutHint('T', platform)}</ContextMenuShortcut>
        </ContextMenuItem>
        <ContextMenuItem onSelect={() => duplicateTab(tab.id)}>Duplicate Tab</ContextMenuItem>
        <ContextMenuSeparator />
        {paired ? (
          <>
            <ContextMenuItem onSelect={() => swapSplit(tab.id)}>Swap Sides</ContextMenuItem>
            <ContextMenuItem onSelect={() => unsplitTab(tab.id)}>
              Separate Split View
              <ContextMenuShortcut>{modifierShortcutHint('\\', platform)}</ContextMenuShortcut>
            </ContextMenuItem>
          </>
        ) : (
          <>
            {/* The active tab stays put and splits; another tab opens on that side. */}
            <ContextMenuItem
              onSelect={() => (active ? splitActiveTab('left') : snapTab(tab.id, 'left'))}
            >
              Split Left
            </ContextMenuItem>
            <ContextMenuItem
              onSelect={() => (active ? splitActiveTab('right') : snapTab(tab.id, 'right'))}
            >
              Split Right
              {active && (
                <ContextMenuShortcut>{modifierShortcutHint('\\', platform)}</ContextMenuShortcut>
              )}
            </ContextMenuItem>
          </>
        )}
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

/** Back and forward through the active tab's history, left of the tabs as in a browser. */
function HistoryButtons({
  platform,
  className
}: {
  platform: Platform
  className?: string
}): React.JSX.Element {
  const { canGoBack, canGoForward, goBack, goForward } = useHistoryNavigation()
  const mac = platform === 'darwin'
  return (
    <div
      role="group"
      aria-label="History"
      className={cn('flex h-full shrink-0 items-end gap-px pb-[3px]', className)}
    >
      <HistoryButton
        label="Back"
        hint={mac ? '⌘[' : 'Alt+←'}
        icon={ChevronLeftIcon}
        disabled={!canGoBack}
        onClick={goBack}
      />
      <HistoryButton
        label="Forward"
        hint={mac ? '⌘]' : 'Alt+→'}
        icon={ChevronRightIcon}
        disabled={!canGoForward}
        onClick={goForward}
      />
    </div>
  )
}

function HistoryButton({
  label,
  hint,
  icon: Icon,
  disabled,
  onClick
}: {
  label: string
  hint: string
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
          className="app-no-drag flex size-6 items-center justify-center rounded-[6px] text-sidebar-foreground/60 outline-hidden transition-[background-color,color,opacity] duration-150 ease-soft hover:bg-sidebar-accent hover:text-sidebar-foreground focus-visible:ring-2 focus-visible:ring-sidebar-ring disabled:pointer-events-none disabled:opacity-30 [&_svg]:size-4"
        >
          <Icon aria-hidden />
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom">
        {label} ({hint})
      </TooltipContent>
    </Tooltip>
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
