import { Columns2Icon } from 'lucide-react'
import {
  Activity,
  Fragment,
  memo,
  useLayoutEffect,
  useMemo,
  useRef,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent
} from 'react'
import { TabScopeContext } from '../../components/tab-scope'
import { UiSlotOutlet } from '../../components/ui-slots'
import { cn } from '../../lib/utils'
import { useTabMemory, vaultStateKey } from '../../stores/tab-state'
import {
  activateTab,
  currentEntry,
  setSplitRatio,
  useActiveSplit,
  useActiveTabId,
  useTabs,
  type ShellTab,
  type SplitPair
} from '../../stores/tabs'
import { TabSidebarFrame } from '../detail-sidebar'
import { useActiveSessionId } from '../session'
import { useTabDrag } from './tab-drag'
import { tabButtonId, tabPanelId } from './tab-ids'
import { paneStyle, placementOf, SPLIT_GUTTER_PX, type PanePlacement } from './tab-layout'
import { TabRouter } from './tab-router'
import { TabRoutes } from './tab-routes'

/** The panel of a hidden tab: out of the way, its page frozen inside. */
const HIDDEN_PANEL_STYLE: CSSProperties = {
  inset: 0,
  visibility: 'hidden',
  contentVisibility: 'hidden'
}

/** Every open tab, stacked; the active one shows, or the split pair it belongs to. */
export const TabPanels = memo(function TabPanels(): React.JSX.Element {
  const tabs = useTabs()
  const activeTabId = useActiveTabId()
  const split = useActiveSplit()
  return (
    <>
      {tabs.map((tab) => {
        const placement = placementOf(tab.id, activeTabId, split)
        return (
          <TabPanel
            key={tab.id}
            tab={tab}
            placement={placement}
            focused={tab.id === activeTabId}
            ratio={split?.ratio ?? 0.5}
          />
        )
      })}
      {split && <SplitGutter split={split} />}
      <SnapZones />
    </>
  )
})

const TabPanel = memo(function TabPanel({
  tab,
  placement,
  focused,
  ratio
}: {
  tab: ShellTab
  placement: PanePlacement
  focused: boolean
  ratio: number
}): React.JSX.Element {
  const activeSessionId = useActiveSessionId()
  const active = placement !== 'hidden'
  const split = placement === 'left' || placement === 'right'
  const scope = useMemo(
    () => ({ tabId: tab.id, active, focused, split }),
    [tab.id, active, focused, split]
  )
  return (
    <TabScopeContext.Provider value={scope}>
      <div
        role="tabpanel"
        id={tabPanelId(tab.id)}
        aria-labelledby={tabButtonId(tab.id)}
        aria-hidden={active ? undefined : true}
        inert={!active}
        data-tab-id={tab.id}
        data-placement={placement}
        // Working in either pane of a split makes it the focused tab.
        onPointerDownCapture={split && !focused ? () => activateTab(tab.id) : undefined}
        onFocusCapture={split && !focused ? () => activateTab(tab.id) : undefined}
        className="absolute flex min-h-0 min-w-0 overflow-hidden"
        style={active ? paneStyle(placement, ratio) : HIDDEN_PANEL_STYLE}
      >
        {split && <PaneFocusMarker focused={focused} />}
        {/* A hidden tab is frozen: React keeps its state but runs none of its effects, and its
            page is not laid out. What the page needs back when it shows (sidebar, gallery
            mode, selection, scroll) is tab state; see stores/tab-state. */}
        <Activity mode={active ? 'visible' : 'hidden'}>
          <TabRouter tab={tab}>
            {/* Vault-scoped pages remount when the active vault changes, so no page carries one
                vault's local state into another; their tab state is keyed by vault. */}
            <Fragment key={activeSessionId ?? 'none'}>
              <TabSidebarFrame tabId={tab.id} focused={focused}>
                <PageContent
                  sessionId={activeSessionId}
                  location={`${currentEntry(tab).pathname}${currentEntry(tab).search}`}
                >
                  <RouteTransition pathname={currentEntry(tab).pathname}>
                    <TabRoutes />
                  </RouteTransition>
                </PageContent>
                <UiSlotOutlet name="inspector" scope={tab.id} className="flex shrink-0" />
              </TabSidebarFrame>
            </Fragment>
          </TabRouter>
        </Activity>
      </div>
    </TabScopeContext.Provider>
  )
})

/**
 * The page's scroll area. Its offset is remembered per page of the tab, and restored when the
 * page mounts or the tab shows again.
 */
function PageContent({
  sessionId,
  location,
  children
}: {
  sessionId: string | null
  location: string
  children: React.ReactNode
}): React.JSX.Element {
  const mainRef = useRef<HTMLElement | null>(null)
  const scrollMemory = useTabMemory<number>(vaultStateKey(sessionId ?? '', 'page-scroll', location))
  useLayoutEffect(() => {
    const element = mainRef.current
    if (element) element.scrollTop = scrollMemory.recall() ?? 0
  }, [scrollMemory])
  return (
    <main
      ref={mainRef}
      data-slot="shell-content"
      onScroll={(event) => {
        // A frozen tab has no box; its offset then is not where the user left it.
        if (event.currentTarget.clientHeight > 0)
          scrollMemory.remember(event.currentTarget.scrollTop)
      }}
      className="min-h-0 min-w-0 flex-1 overflow-auto bg-background p-4 sm:p-5 xl:p-6"
    >
      {children}
    </main>
  )
}

/** A thin accent along the top of the focused pane, so it is clear which one the sidebar drives. */
function PaneFocusMarker({ focused }: { focused: boolean }): React.JSX.Element {
  return (
    <span
      aria-hidden
      className={cn(
        'pointer-events-none absolute inset-x-0 top-0 z-30 h-0.5 transition-opacity duration-200 ease-soft',
        focused ? 'bg-secondary/80 opacity-100' : 'opacity-0'
      )}
    />
  )
}

/** The gap between snapped panes: drag to resize, double-click to even them out. */
function SplitGutter({ split }: { split: SplitPair }): React.JSX.Element {
  const gutterRef = useRef<HTMLDivElement | null>(null)

  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>): void => {
    if (event.button !== 0) return
    const area = gutterRef.current?.parentElement
    if (!area) return
    event.preventDefault()
    const gutter = event.currentTarget
    gutter.setPointerCapture(event.pointerId)
    const rect = area.getBoundingClientRect()
    const onMove = (move: PointerEvent): void => {
      if (rect.width > 0) setSplitRatio(split.left, (move.clientX - rect.left) / rect.width)
    }
    const onUp = (): void => {
      gutter.removeEventListener('pointermove', onMove)
      gutter.removeEventListener('pointerup', onUp)
      gutter.removeEventListener('pointercancel', onUp)
    }
    gutter.addEventListener('pointermove', onMove)
    gutter.addEventListener('pointerup', onUp)
    gutter.addEventListener('pointercancel', onUp)
  }

  return (
    <div
      ref={gutterRef}
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize split"
      aria-valuemin={20}
      aria-valuemax={80}
      aria-valuenow={Math.round(split.ratio * 100)}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onDoubleClick={() => setSplitRatio(split.left, 0.5)}
      onKeyDown={(event) => {
        const step = event.key === 'ArrowLeft' ? -0.05 : event.key === 'ArrowRight' ? 0.05 : 0
        if (!step) return
        event.preventDefault()
        setSplitRatio(split.left, split.ratio + step)
      }}
      className="group/gutter absolute inset-y-0 z-20 flex cursor-col-resize touch-none justify-center bg-sidebar outline-hidden focus-visible:bg-sidebar-accent"
      style={{
        left: `calc(${split.ratio * 100}% - ${SPLIT_GUTTER_PX / 2}px)`,
        width: SPLIT_GUTTER_PX
      }}
    >
      <span
        aria-hidden
        className="my-auto h-10 w-0.5 rounded-full bg-sidebar-border transition-colors duration-150 group-hover/gutter:bg-secondary/70 group-active/gutter:bg-secondary"
      />
    </div>
  )
}

/** While a tab is dragged onto the page, the half it would snap to lights up. */
function SnapZones(): React.JSX.Element | null {
  const { tabId, zone } = useTabDrag()
  if (!tabId) return null
  return (
    <div aria-hidden className="pointer-events-none absolute inset-0 z-40 flex gap-1.5 p-2">
      {(['left', 'right'] as const).map((side) => (
        <div
          key={side}
          className={cn(
            'flex flex-1 items-center justify-center rounded-panel border-2 border-dashed transition-[background-color,border-color,opacity] duration-150 ease-soft',
            zone === side
              ? 'border-secondary/80 bg-secondary/12 opacity-100'
              : 'border-sidebar-border/70 bg-background/40 opacity-70'
          )}
        >
          <span
            className={cn(
              'flex items-center gap-2 rounded-item bg-sidebar/90 px-3 py-1.5 text-sm font-semibold shadow-lg transition-opacity duration-150',
              zone === side ? 'text-secondary opacity-100' : 'text-sidebar-foreground/70 opacity-0'
            )}
          >
            <Columns2Icon className="size-4" />
            Snap {side}
          </span>
        </div>
      ))}
    </div>
  )
}

/** Each page eases in when its tab's route changes; params-only changes animate too. */
function RouteTransition({
  pathname,
  children
}: {
  pathname: string
  children: React.ReactNode
}): React.JSX.Element {
  return (
    <div
      key={pathname}
      className="mx-auto h-full min-h-full w-full max-w-screen-2xl animate-in fade-in-0 slide-in-from-bottom-1 duration-300 ease-soft"
    >
      {children}
    </div>
  )
}
