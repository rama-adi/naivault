import { Navigate, Route, Routes } from 'react-router-dom'
import { BulkIngestPage } from '../bulk-ingest/bulk-ingest'
import { ManageCategoriesPage } from '../categories'
import { AllItemsPage, CategoryGalleryPage, UncategorizedGalleryPage } from '../gallery/gallery'
import { NovelAiPage } from '../novelai/novelai-page'
import { SettingsPage } from '../settings'
import { TagsPage } from '../tags'

/** The pages inside one tab, routed by that tab's own location. */
export function TabRoutes(): React.JSX.Element {
  return (
    <Routes>
      <Route path="items" element={<AllItemsPage />} />
      <Route path="bulk-ingest" element={<BulkIngestPage />} />
      <Route path="tags" element={<TagsPage />} />
      <Route path="categories" element={<ManageCategoriesPage />} />
      <Route path="categories/:categoryId" element={<CategoryGalleryPage />} />
      <Route path="uncategorized" element={<UncategorizedGalleryPage />} />
      <Route path="settings" element={<SettingsPage />} />
      <Route path="novelai" element={<NovelAiPage page="image" />} />
      <Route path="inspect" element={<NovelAiPage page="inspect" />} />
      <Route path="*" element={<Navigate to="/items" replace />} />
    </Routes>
  )
}
