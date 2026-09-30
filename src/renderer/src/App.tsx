import { HashRouter, Navigate, Route, Routes } from 'react-router-dom'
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
import { SessionProvider } from './routes/session'
import { SettingsPage } from './routes/settings'
import { UnlockedRoute, VaultShell } from './routes/shell'
import { TagsPage } from './routes/tags'

function App(): React.JSX.Element {
  return (
    <TooltipProvider>
      <ShortcutsHelpProvider>
        <SessionProvider>
          <HashRouter>
            <Routes>
              <Route path="/" element={<LockedRoute />}>
                <Route index element={<LockedSplash />} />
              </Route>
              <Route path="/" element={<UnlockedRoute />}>
                <Route path="migration" element={<MigrationPage />} />
                <Route element={<VaultShell />}>
                  <Route path="items" element={<AllItemsPage />} />
                  <Route path="bulk-ingest" element={<BulkIngestPage />} />
                  <Route path="tags" element={<TagsPage />} />
                  <Route path="categories" element={<ManageCategoriesPage />} />
                  <Route path="categories/:categoryId" element={<CategoryGalleryPage />} />
                  <Route path="uncategorized" element={<UncategorizedGalleryPage />} />
                  <Route path="settings" element={<SettingsPage />} />
                  <Route path="novelai" element={<NovelAiPage />} />
                </Route>
              </Route>
              <Route path="*" element={<Navigate to="/" replace />} />
            </Routes>
          </HashRouter>
        </SessionProvider>
      </ShortcutsHelpProvider>
      <Toaster richColors closeButton position="bottom-right" />
    </TooltipProvider>
  )
}

export default App
