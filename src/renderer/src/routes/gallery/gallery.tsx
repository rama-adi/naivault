import { useMemo } from 'react'
import { useParams } from 'react-router-dom'
import { GalleryView } from './gallery-view'
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { FolderOpenIcon } from 'lucide-react'
import { useVaultSession } from '../session'

export function AllItemsPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()

  if (!session) return <MissingSession />

  return (
    <GalleryView
      title="All Items"
      sessionId={session.id}
      categories={categories}
      onCategoriesChanged={reloadCategories}
    />
  )
}

export function CategoryGalleryPage(): React.JSX.Element {
  const { categoryId } = useParams()
  const { session, categories, reloadCategories } = useVaultSession()
  const category = useMemo(
    () => categories.find((candidate) => candidate.id === categoryId),
    [categories, categoryId]
  )

  if (!session) return <MissingSession />

  return (
    <GalleryView
      // A different category is a different gallery: fresh scroll, mode and selection.
      key={categoryId}
      title={category?.title ?? 'Category'}
      sessionId={session.id}
      categoryId={categoryId}
      categories={categories}
      onCategoriesChanged={reloadCategories}
    />
  )
}

export function UncategorizedGalleryPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()

  if (!session) return <MissingSession />

  return (
    <GalleryView
      title="Uncategorized"
      sessionId={session.id}
      categories={categories}
      onCategoriesChanged={reloadCategories}
      initialFilters={{ categoryMode: 'uncategorized' }}
    />
  )
}

function MissingSession(): React.JSX.Element {
  return (
    <Empty className="min-h-full border">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <FolderOpenIcon />
        </EmptyMedia>
        <EmptyTitle>No active vault session</EmptyTitle>
        <EmptyDescription>Unlock a vault before browsing gallery content.</EmptyDescription>
      </EmptyHeader>
    </Empty>
  )
}
