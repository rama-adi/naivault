import { HashRouter, Navigate, Route, Routes } from 'react-router-dom'
import { AppLockBoundary } from './components/app-lock'
import { NetworkVaultsDialogHost } from './components/network-vaults-dialog'
import { ShortcutsHelpProvider } from './components/shortcuts-help'
import { Toaster } from './components/ui/sonner'
import { TooltipProvider } from './components/ui/tooltip'
import { BulkIngestPage } from './routes/bulk-ingest/bulk-ingest'
import { ManageCategoriesPage } from './routes/categories'
import {
  AllItemsPage,
  CategoryGalleryPage,
  UncategorizedGalleryPage
} from './routes/gallery/gallery'
import { LockedRoute, LockedSplash } from './routes/locked'
import { MigrationPage } from './routes/migration'
import { NovelAiPage } from './routes/novelai/novelai-page'
import { SessionProvider, VaultRouteSync, VaultScopedOutlet } from './routes/session'
import { SettingsPage } from './routes/settings'
import { UnlockedRoute, VaultShell } from './routes/shell'
import { TagsPage } from './routes/tags'

function App(): React.JSX.Element {
  return (
    <TooltipProvider>
      <ShortcutsHelpProvider>
        <SessionProvider>
          <AppLockBoundary>
            {/* Plain (non-transition) route updates, so a vault switch can move the route and
              the active vault in one synchronous render. */}
            <HashRouter useTransitions={false}>
              <VaultRouteSync />
              <Routes>
                <Route path="/" element={<LockedRoute />}>
                  <Route index element={<LockedSplash />} />
                </Route>
                <Route path="/" element={<UnlockedRoute />}>
                  <Route element={<VaultScopedOutlet />}>
                    <Route path="migration" element={<MigrationPage />} />
                  </Route>
                  {/* The shell stays mounted across vault switches; only its pages remount. */}
                  <Route element={<VaultShell />}>
                    <Route element={<VaultScopedOutlet />}>
                      <Route path="items" element={<AllItemsPage />} />
                      <Route path="bulk-ingest" element={<BulkIngestPage />} />
                      <Route path="tags" element={<TagsPage />} />
                      <Route path="categories" element={<ManageCategoriesPage />} />
                      <Route path="categories/:categoryId" element={<CategoryGalleryPage />} />
                      <Route path="uncategorized" element={<UncategorizedGalleryPage />} />
                      <Route path="settings" element={<SettingsPage />} />
                      <Route path="novelai" element={<NovelAiPage page="image" />} />
                      <Route path="inspect" element={<NovelAiPage page="inspect" />} />
                    </Route>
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
