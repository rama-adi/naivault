import { HashRouter, Navigate, Route, Routes } from 'react-router-dom'
import { AppLockBoundary } from './components/app-lock'
import { NetworkVaultsDialogHost } from './components/network-vaults-dialog'
import { ShortcutsHelpProvider } from './components/shortcuts-help'
import { Toaster } from './components/ui/sonner'
import { TooltipProvider } from './components/ui/tooltip'
import { LockedRoute, LockedSplash } from './routes/locked'
import { MigrationPage } from './routes/migration'
import { SessionProvider, VaultScopedOutlet } from './routes/session'
import { UnlockedRoute, VaultShell } from './routes/shell'
import { SHELL_ROUTE_PATHS } from './routes/tabs/tab-pages'

function App(): React.JSX.Element {
  return (
    <TooltipProvider>
      <ShortcutsHelpProvider>
        <SessionProvider>
          <AppLockBoundary>
            {/* Plain (non-transition) route updates, so a vault switch can move the route and
              the active vault in one synchronous render. */}
            <HashRouter useTransitions={false}>
              <Routes>
                <Route path="/" element={<LockedRoute />}>
                  <Route index element={<LockedSplash />} />
                </Route>
                <Route path="/" element={<UnlockedRoute />}>
                  <Route element={<VaultScopedOutlet />}>
                    <Route path="migration" element={<MigrationPage />} />
                  </Route>
                  {/* The window's hash is the active tab's address. The shell stays mounted
                    across tabs and vault switches and routes each tab itself. */}
                  <Route element={<VaultShell />}>
                    {SHELL_ROUTE_PATHS.map((path) => (
                      <Route key={path} path={path} element={null} />
                    ))}
                  </Route>
                </Route>
                <Route path="*" element={<Navigate to="/" replace />} />
              </Routes>
              {/* Outside the routes: opening the first network vault from the splash enters the
                shell, and the dialog stays up to finish the others. */}
              <NetworkVaultsDialogHost />
            </HashRouter>
          </AppLockBoundary>
        </SessionProvider>
      </ShortcutsHelpProvider>
      <Toaster richColors closeButton position="bottom-right" />
    </TooltipProvider>
  )
}

export default App
