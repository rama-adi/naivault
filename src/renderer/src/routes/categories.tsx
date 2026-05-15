import { FormEvent, useState } from 'react'
import { BoxesIcon, Trash2Icon } from 'lucide-react'
import { Category } from '../../../shared'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '../components/ui/dialog'
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../components/ui/empty'
import { Field, FieldDescription, FieldGroup, FieldLabel } from '../components/ui/field'
import { Input } from '../components/ui/input'
import { errorMessage } from '../lib/session-utils'
import { useVaultSession } from './session'

export function ManageCategoriesPage(): React.JSX.Element {
  const { session, categories, categoriesStatus, categoriesError, reloadCategories } =
    useVaultSession()
  const [title, setTitle] = useState('')
  const [statusMessage, setStatusMessage] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [categoryToDelete, setCategoryToDelete] = useState<Category | null>(null)

  if (!session) {
    return (
      <Empty className="min-h-[calc(100svh-6rem)] border">
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <BoxesIcon />
          </EmptyMedia>
          <EmptyTitle>No active vault session</EmptyTitle>
          <EmptyDescription>Unlock a vault before managing categories.</EmptyDescription>
        </EmptyHeader>
      </Empty>
    )
  }

  const submitCategory = async (event: FormEvent): Promise<void> => {
    event.preventDefault()
    const trimmedTitle = title.trim()
    if (!trimmedTitle || busy) return
    setBusy(true)
    setStatusMessage(null)
    try {
      await window.naivault.addCategory({ sessionId: session.id, title: trimmedTitle })
      setTitle('')
      setStatusMessage(`Added ${trimmedTitle}`)
      await reloadCategories()
    } catch (error) {
      setStatusMessage(errorMessage(error))
    } finally {
      setBusy(false)
    }
  }

  const deleteCategory = async (): Promise<void> => {
    if (!categoryToDelete || busy) return
    setBusy(true)
    setStatusMessage(null)
    try {
      await window.naivault.deleteCategory({
        sessionId: session.id,
        categoryId: categoryToDelete.id
      })
      setStatusMessage(`Deleted ${categoryToDelete.title}`)
      setCategoryToDelete(null)
      await reloadCategories()
    } catch (error) {
      setStatusMessage(errorMessage(error))
    } finally {
      setBusy(false)
    }
  }

  return (
    <section className="flex min-h-[calc(100svh-6rem)] flex-col gap-5">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h1 className="text-xl font-semibold">Manage Categories</h1>
          <p className="text-sm text-muted-foreground">
            Deleting a category removes assignments only. Images remain in the vault.
          </p>
        </div>
        <Badge variant="secondary">{categories.length} categories</Badge>
      </div>

      <form onSubmit={(event) => void submitCategory(event)} className="max-w-xl">
        <FieldGroup>
          <Field>
            <FieldLabel htmlFor="category-title">Category title</FieldLabel>
            <div className="flex gap-2">
              <Input
                id="category-title"
                value={title}
                onChange={(event) => setTitle(event.target.value)}
                placeholder="Favorites"
                disabled={busy}
              />
              <Button type="submit" disabled={!title.trim() || busy}>
                {busy ? 'Saving...' : 'Add'}
              </Button>
            </div>
            <FieldDescription>Titles are trimmed before saving.</FieldDescription>
          </Field>
        </FieldGroup>
      </form>

      {statusMessage && <Badge variant="outline">{statusMessage}</Badge>}
      {categoriesStatus === 'error' && (
        <Badge variant="destructive">{categoriesError ?? 'Unable to load categories'}</Badge>
      )}

      {categoriesStatus === 'ready' && categories.length === 0 && (
        <Empty className="min-h-64 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <BoxesIcon />
            </EmptyMedia>
            <EmptyTitle>No categories yet</EmptyTitle>
            <EmptyDescription>Add a category to make it available in galleries.</EmptyDescription>
          </EmptyHeader>
        </Empty>
      )}

      {categories.length > 0 && (
        <div className="overflow-hidden rounded-lg border">
          {categories.map((category) => (
            <div
              key={category.id}
              data-testid={`category-row-${category.id}`}
              className="flex items-center justify-between gap-3 border-b p-3 last:border-b-0"
            >
              <div className="min-w-0">
                <p className="truncate text-sm font-medium">{category.title}</p>
                <p className="truncate text-xs text-muted-foreground">{category.id}</p>
              </div>
              <div className="flex items-center gap-2">
                {typeof category.imageCount === 'number' && (
                  <Badge variant="secondary">{category.imageCount} images</Badge>
                )}
                <Button
                  variant="destructive"
                  size="sm"
                  disabled={busy}
                  onClick={() => setCategoryToDelete(category)}
                >
                  <Trash2Icon data-icon="inline-start" />
                  Delete
                </Button>
              </div>
            </div>
          ))}
        </div>
      )}

      <Dialog open={Boolean(categoryToDelete)} onOpenChange={() => setCategoryToDelete(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Delete category?</DialogTitle>
            <DialogDescription>
              This removes category assignments for {categoryToDelete?.title}. Images are not
              deleted.
            </DialogDescription>
          </DialogHeader>
          <DialogFooter>
            <Button variant="outline" onClick={() => setCategoryToDelete(null)} disabled={busy}>
              Cancel
            </Button>
            <Button variant="destructive" onClick={() => void deleteCategory()} disabled={busy}>
              {busy ? 'Deleting...' : 'Delete'}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  )
}
