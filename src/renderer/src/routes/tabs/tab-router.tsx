import { useMemo, type ReactNode } from 'react'
import {
  NavigationType,
  Router,
  UNSAFE_LocationContext as LocationContext,
  UNSAFE_RouteContext as RouteContext
} from 'react-router-dom'
import {
  createTabNavigator,
  currentEntry,
  type ShellTab,
  type TabNavigationType
} from '../../stores/tabs'

const NAVIGATION_TYPES: Record<TabNavigationType, NavigationType> = {
  POP: NavigationType.Pop,
  PUSH: NavigationType.Push,
  REPLACE: NavigationType.Replace
}

/** What a router at the root of the tree sees: no parent route. */
const ROOT_ROUTE_CONTEXT = { outlet: null, matches: [], isDataRoute: false }

/**
 * Gives one tab its own router, so `useLocation`, `useParams`, links and `navigate()` inside
 * it read and move that tab only. The window's hash router stays above as the active tab's
 * address bar; its contexts are reset here because React Router refuses to nest routers.
 */
export function TabRouter({
  tab,
  children
}: {
  tab: ShellTab
  children: ReactNode
}): React.JSX.Element {
  const navigator = useMemo(() => createTabNavigator(tab.id), [tab.id])
  return (
    // SAFETY: `null` is the context's default outside any router, which <Router> requires.
    <LocationContext.Provider value={null as never}>
      <RouteContext.Provider value={ROOT_ROUTE_CONTEXT}>
        <Router
          location={currentEntry(tab)}
          navigator={navigator}
          navigationType={NAVIGATION_TYPES[tab.action]}
        >
          {children}
        </Router>
      </RouteContext.Provider>
    </LocationContext.Provider>
  )
}
