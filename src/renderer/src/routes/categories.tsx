import { AlertCircleIcon, BoxesIcon, CheckCircle2Icon, Loader2Icon, Trash2Icon } from 'lucide-react'
import { FormEvent, useEffect, useRef, useState } from 'react'
import { Category } from '../../../shared'
import { SidebarToggleButton } from '../components/sidebar-toggle'
import { Alert, AlertDescription, AlertTitle } from '../components/ui/alert'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle
} from '../components/ui/alert-dialog'
import { Badge } from '../components/ui/badge'
import { Button } from '../components/ui/button'
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../components/ui/empty'
import { Field, FieldDescription, FieldGroup, FieldLabel } from '../components/ui/field'
import { Input } from '../components/ui/input'
import { Skeleton } from '../components/ui/skeleton'
import { errorMessage, type CaughtError } from '../lib/session-utils'
import { refreshGalleryCache } from '../stores/gallery-cache'
import { useVaultSession } from './session'

interface StatusFeedback {
  kind: 'success' | 'error'
  message: string
}

export function ManageCategoriesPage(): React.JSX.Element {
  const { session, categories, categoriesStatus, categoriesError, reloadCategories } =
    useVaultSession()
  const [title, setTitle] = useState('')
  const [feedback, setFeedback] = useState<StatusFeedback | null>(null)
  const [addBusy, setAddBusy] = useState(false)
  const [pendingDeleteId, setPendingDeleteId] = useState<string | null>(null)
  const [categoryToDelete, setCategoryToDelete] = useState<Category | null>(null)
  const inputRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    if (!feedback) return
    if (feedback.kind === 'error') return
    const timeoutId = window.setTimeout(() => setFeedback(null), 3000)
    return () => window.clearTimeout(timeoutId)
  }, [feedback])

  if (!session) {
    return (
      <Empty className="min-h-full border">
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

  const busy = addBusy || pendingDeleteId !== null

  const submitCategory = async (event: FormEvent): Promise<void> => {
    event.preventDefault()
    const trimmedTitle = title.trim()
    if (!trimmedTitle || addBusy) return
    setAddBusy(true)
    try {
      await window.naivault.addCategory({ sessionId: session.id, title: trimmedTitle })
      setTitle('')
      setFeedback({ kind: 'success', message: `Added ${trimmedTitle}` })
      await reloadCategories()
      inputRef.current?.focus()
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setFeedback({ kind: 'error', message: errorMessage(error as CaughtError) })
    } finally {
      setAddBusy(false)
    }
  }

  const deleteCategory = async (): Promise<void> => {
    if (!categoryToDelete) return
    const target = categoryToDelete
    setPendingDeleteId(target.id)
    try {
      await window.naivault.deleteCategory({
        sessionId: session.id,
        categoryId: target.id
      })
      setFeedback({ kind: 'success', message: `Deleted ${target.title}` })
      setCategoryToDelete(null)
      await refreshGalleryCache(session.id)
      await reloadCategories()
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setFeedback({ kind: 'error', message: errorMessage(error as CaughtError) })
    } finally {
      setPendingDeleteId(null)
    }
  }

  return (
    <section className="flex min-h-full flex-col gap-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <SidebarToggleButton className="-ml-1" />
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
                ref={inputRef}
                id="category-title"
                value={title}
                onChange={(event) => setTitle(event.target.value)}
                placeholder="Favorites"
                disabled={addBusy}
              />
              <Button type="submit" disabled={!title.trim() || addBusy}>
                {addBusy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
                {addBusy ? 'Saving...' : 'Add'}
              </Button>
            </div>
            <FieldDescription>Press Enter to add quickly.</FieldDescription>
          </Field>
        </FieldGroup>
      </form>

      <div role="status" aria-live="polite" className="empty:hidden">
        {feedback?.kind === 'error' && (
          <Alert variant="destructive">
            <AlertCircleIcon />
            <AlertTitle>Error</AlertTitle>
            <AlertDescription>{feedback.message}</AlertDescription>
          </Alert>
        )}
        {feedback?.kind === 'success' && (
          <Alert>
            <CheckCircle2Icon />
            <AlertTitle>{feedback.message}</AlertTitle>
          </Alert>
        )}
      </div>

      {categoriesStatus === 'error' && (
        <Alert variant="destructive">
          <AlertCircleIcon />
          <AlertTitle>Unable to load categories</AlertTitle>
          <AlertDescription>{categoriesError ?? 'Unknown error.'}</AlertDescription>
        </Alert>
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
          {categories.map((category) => {
            const rowBusy = pendingDeleteId === category.id
            return (
              <div
                key={category.id}
                data-testid={`category-row-${category.id}`}
                className="group flex items-center justify-between gap-3 border-b p-3 last:border-b-0"
              >
                <div className="min-w-0">
                  <p className="select-text truncate text-sm font-medium">{category.title}</p>
                  <p className="select-text truncate text-xs text-muted-foreground">
                    {category.id}
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  {category.imageCount === undefined ? (
                    <Skeleton className="h-5 w-16 rounded-md" />
                  ) : category.imageCount === 0 ? (
                    <Badge variant="outline">0 images</Badge>
                  ) : (
                    <Badge variant="secondary">{category.imageCount} images</Badge>
                  )}
                  <Button
                    variant="ghost"
                    size="icon"
                    disabled={busy}
                    aria-label="Delete"
                    onClick={() => setCategoryToDelete(category)}
                    className="text-muted-foreground transition-colors hover:text-destructive group-hover:text-destructive"
                  >
                    {rowBusy ? <Loader2Icon className="animate-spin" /> : <Trash2Icon />}
                  </Button>
                </div>
              </div>
            )
          })}
        </div>
      )}

      <AlertDialog
        open={Boolean(categoryToDelete)}
        onOpenChange={(open) => !open && setCategoryToDelete(null)}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete &ldquo;{categoryToDelete?.title}&rdquo;?</AlertDialogTitle>
            <AlertDialogDescription>
              This removes category assignments for {categoryToDelete?.title}. Images are not
              deleted. This action cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={pendingDeleteId !== null}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={pendingDeleteId !== null}
              onClick={(event) => {
                event.preventDefault()
                void deleteCategory()
              }}
            >
              {pendingDeleteId !== null && (
                <Loader2Icon className="animate-spin" data-icon="inline-start" />
              )}
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}
