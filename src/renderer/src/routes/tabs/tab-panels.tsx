import { Fragment, memo, useMemo, type CSSProperties } from 'react'
import { TabScopeContext } from '../../components/tab-scope'
import { UiSlotOutlet } from '../../components/ui-slots'
import { currentEntry, useActiveTabId, useTabs, type ShellTab } from '../../stores/tabs'
import { useActiveSessionId } from '../session'
import { tabButtonId, tabPanelId } from './tab-ids'
import { TabRouter } from './tab-router'
import { TabRoutes } from './tab-routes'

/**
 * A hidden tab keeps its layout and state (scroll offsets included) but is skipped when
 * painting; `visibility` also keeps it out of the accessibility tree.
 */
const HIDDEN_PANEL_STYLE: CSSProperties = { visibility: 'hidden', contentVisibility: 'hidden' }

/** Every open tab, stacked; only the active one shows. */
export const TabPanels = memo(function TabPanels(): React.JSX.Element {
  const tabs = useTabs()
  const activeTabId = useActiveTabId()
  return (
    <>
      {tabs.map((tab) => (
        <TabPanel key={tab.id} tab={tab} active={tab.id === activeTabId} />
      ))}
    </>
  )
})

const TabPanel = memo(function TabPanel({
  tab,
  active
}: {
  tab: ShellTab
  active: boolean
}): React.JSX.Element {
  const activeSessionId = useActiveSessionId()
  const scope = useMemo(() => ({ tabId: tab.id, active }), [tab.id, active])
  return (
    <TabScopeContext.Provider value={scope}>
      <div
        role="tabpanel"
        id={tabPanelId(tab.id)}
        aria-labelledby={tabButtonId(tab.id)}
        aria-hidden={active ? undefined : true}
        inert={!active}
        data-tab-id={tab.id}
        className="absolute inset-0 flex min-h-0 min-w-0"
        style={active ? undefined : HIDDEN_PANEL_STYLE}
      >
        <TabRouter tab={tab}>
          {/* Vault-scoped pages remount when the active vault changes, so no page carries one
              vault's local state into another. */}
          <Fragment key={activeSessionId ?? 'none'}>
            <main
              data-slot="shell-content"
              className="min-h-0 min-w-0 flex-1 overflow-auto bg-background p-4 sm:p-5 xl:p-6"
            >
              <RouteTransition pathname={currentEntry(tab).pathname}>
                <TabRoutes />
              </RouteTransition>
            </main>
            <UiSlotOutlet name="inspector" scope={tab.id} className="flex shrink-0" />
          </Fragment>
        </TabRouter>
      </div>
    </TabScopeContext.Provider>
  )
})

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
