import {
  AlertTriangleIcon,
  ArrowLeftIcon,
  CheckCircle2Icon,
  CircleIcon,
  LoaderCircleIcon
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { Navigate, useNavigate } from 'react-router-dom'
import type { MigrationProgressEvent } from '../../../shared'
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
import { Button } from '../components/ui/button'
import { Checkbox } from '../components/ui/checkbox'
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldGroup,
  FieldLabel
} from '../components/ui/field'
import { Progress } from '../components/ui/progress'
import { Separator } from '../components/ui/separator'
import { errorMessage, vaultName } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { clearGalleryCache, ensureGalleryCache, useGalleryCache } from '../stores/gallery-cache'
import { useVaultSession } from './session'

type LocalWorkId = MigrationProgressEvent['workId'] | 'cache_cleanup' | 'cache_refill'

type MigrationPhase = 'idle' | 'migrating' | 'cache_cleanup' | 'cache_refill' | 'done' | 'error'

interface WorkItem {
  id: LocalWorkId
  label: string
}

const WORK_ITEMS: WorkItem[] = [
  { id: 'prepare', label: 'Pause gallery work and close the active vault handle' },
  { id: 'open_worker', label: 'Open the vault in a background migration worker' },
  { id: 'backfill_metadata', label: 'Migrate image metadata into v2 storage' },
  { id: 'compatibility', label: 'Apply the selected v1 compatibility policy' },
  { id: 'reopen_vault', label: 'Reopen the migrated vault in the app' },
  { id: 'cache_cleanup', label: 'Clear stale thumbnail and image caches' },
  { id: 'cache_refill', label: 'Refill the gallery thumbnail cache' }
]

export function MigrationPage(): React.JSX.Element {
  const { session, migrateVaultSchema, reloadCategories } = useVaultSession()
  const galleryCache = useGalleryCache(session?.id ?? '')
  const navigate = useNavigate()
  const [keepV1Backcompat, setKeepV1Backcompat] = useState(false)
  const [confirmOpen, setConfirmOpen] = useState(false)
  const [phase, setPhase] = useState<MigrationPhase>('idle')
  const [progressEvent, setProgressEvent] = useState<MigrationProgressEvent | null>(null)
  const [completedWorkIds, setCompletedWorkIds] = useState<Set<LocalWorkId>>(new Set())
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    if (!session) return undefined
    return window.naivault.onMigrationProgress((event) => {
      if (event.sessionId !== session.id) return
      setProgressEvent(event)
      setPhase('migrating')
      setCompletedWorkIds((current) => new Set([...current, ...event.completedWorkIds]))
    })
  }, [session])

  const progress = useMemo(() => {
    if (phase === 'cache_cleanup') return 100
    if (phase === 'cache_refill') {
      if (galleryCache.complete) return 100
      if (!galleryCache.total || galleryCache.total <= 0) return 0
      return Math.min(100, Math.round((galleryCache.items.length / galleryCache.total) * 100))
    }
    return progressEvent?.progress ?? (phase === 'done' ? 100 : 0)
  }, [galleryCache.complete, galleryCache.items.length, galleryCache.total, phase, progressEvent])

  const progressLabel = useMemo(() => {
    if (phase === 'cache_refill') {
      const total = galleryCache.total
      if (typeof total === 'number') {
        return `${galleryCache.items.length.toLocaleString()} of ${total.toLocaleString()} thumbnails cached`
      }
      return `${galleryCache.items.length.toLocaleString()} thumbnails cached`
    }
    if (phase === 'cache_cleanup') return 'Stale caches cleared'
    if (phase === 'done' && typeof galleryCache.total === 'number') {
      return `${galleryCache.items.length.toLocaleString()} of ${galleryCache.total.toLocaleString()} thumbnails cached`
    }
    if (phase === 'done') return 'Migration finished'
    return progressEvent?.detail ?? 'Ready to migrate'
  }, [galleryCache.items.length, galleryCache.total, phase, progressEvent])

  if (!session) return <Navigate to="/" replace />
  if (!session.needsMigration && phase === 'idle') return <Navigate to="/items" replace />

  const migrating = phase === 'migrating' || phase === 'cache_cleanup' || phase === 'cache_refill'
  const activeWorkId = resolveActiveWorkId(phase, progressEvent)

  const startMigration = async (): Promise<void> => {
    setConfirmOpen(false)
    setError(null)
    setProgressEvent(null)
    setCompletedWorkIds(new Set())
    setPhase('migrating')
    clearGalleryCache(session.id)

    try {
      await migrateVaultSchema(keepV1Backcompat ? 1 : null)
      setPhase('cache_cleanup')
      setCompletedWorkIds((current) => new Set([...current, 'cache_cleanup']))
      clearGalleryCache(session.id)
      await reloadCategories()
      setPhase('cache_refill')
      await ensureGalleryCache(session.id, { force: true })
      setCompletedWorkIds((current) => new Set([...current, 'cache_refill']))
      setPhase('done')
    } catch (caught) {
      setPhase('error')
      setError(errorMessage(caught))
    }
  }

  return (
    <div className="flex h-svh min-w-0 flex-col overflow-hidden bg-background">
      <header
        aria-hidden
        className="app-drag-region h-12 shrink-0 border-b border-sidebar-border bg-[oklch(0.96_0_0)] dark:bg-[oklch(0.12_0_0)]"
      />
      <main className="min-h-0 flex-1 overflow-y-auto p-4 sm:p-6">
        <div className="flex min-h-full justify-center py-4 sm:items-center sm:py-6">
          <div className="flex w-full max-w-2xl flex-col gap-4">
            <div className="flex items-start gap-3">
              <Button
                type="button"
                variant="ghost"
                size="icon"
                aria-label="Back"
                disabled={migrating}
                onClick={() => navigate('/items')}
              >
                <ArrowLeftIcon />
              </Button>
              <div className="min-w-0">
                <h1 className="text-xl font-semibold tracking-normal">Upgrade Metadata Storage</h1>
                <p className="text-sm text-muted-foreground">
                  Migrate {vaultName(session.vaultPath)} to the v2 metadata schema. The gallery
                  stays offline during migration, then its cache is rebuilt from the upgraded vault.
                </p>
              </div>
            </div>

            <FieldGroup>
              <Field orientation="horizontal" data-disabled={migrating}>
                <Checkbox
                  id="keep-v1-backcompat-page"
                  checked={keepV1Backcompat}
                  disabled={migrating}
                  onCheckedChange={(checked) => setKeepV1Backcompat(checked === true)}
                />
                <FieldContent>
                  <FieldLabel htmlFor="keep-v1-backcompat-page">Keep v1 compatibility</FieldLabel>
                  <FieldDescription>
                    Keep duplicate v1 caption metadata for older NaiVault builds. Leave unchecked
                    for the smaller v2-only vault that discards legacy v1 metadata after backfill.
                  </FieldDescription>
                </FieldContent>
              </Field>
            </FieldGroup>

            {migrating && (
              <Alert variant="destructive">
                <AlertTriangleIcon />
                <AlertTitle>Do not close NaiVault</AlertTitle>
                <AlertDescription>
                  The vault file is being rewritten and compacted. Closing the app before migration
                  finishes can corrupt the vault.
                </AlertDescription>
              </Alert>
            )}

            {error && (
              <Alert variant="destructive">
                <AlertTriangleIcon />
                <AlertTitle>Migration failed</AlertTitle>
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            <div className="flex flex-col gap-3">
              <div className="flex items-center justify-between gap-4 text-sm">
                <span className="font-medium">{phaseTitle(phase, progressEvent)}</span>
                <span className="text-muted-foreground">{Math.round(progress)}%</span>
              </div>
              <Progress value={progress} aria-label="Migration progress" />
              <p className="text-sm text-muted-foreground">{progressLabel}</p>
            </div>

            <div className="flex flex-wrap gap-2">
              <Button disabled={migrating || phase === 'done'} onClick={() => setConfirmOpen(true)}>
                {phase === 'done' ? 'Migration complete' : 'Migrate to v2'}
              </Button>
              {phase === 'done' && (
                <Button variant="outline" onClick={() => navigate('/items')}>
                  Return to gallery
                </Button>
              )}
            </div>

            <Separator />

            <div className="rounded-lg border bg-card">
              <div className="border-b px-4 py-2.5">
                <h2 className="text-sm font-medium">Migration work</h2>
              </div>
              <ul className="divide-y">
                {WORK_ITEMS.map((item) => {
                  const complete = completedWorkIds.has(item.id)
                  const active = item.id === activeWorkId && migrating
                  return (
                    <li key={item.id} className="flex items-center gap-3 px-4 py-2.5 text-sm">
                      <WorkIcon complete={complete} active={active} />
                      <span
                        className={cn(
                          'min-w-0 flex-1',
                          complete && 'text-foreground',
                          !complete && !active && 'text-muted-foreground'
                        )}
                      >
                        {item.label}
                      </span>
                    </li>
                  )
                })}
              </ul>
            </div>
          </div>
        </div>

        <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Start vault migration?</AlertDialogTitle>
              <AlertDialogDescription>
                NaiVault will move metadata migration to a background worker, temporarily pause
                gallery access, and rebuild the thumbnail cache after the schema update finishes.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction onClick={() => void startMigration()}>
                Start migration
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </main>
    </div>
  )
}

function resolveActiveWorkId(
  phase: MigrationPhase,
  event: MigrationProgressEvent | null
): LocalWorkId | null {
  if (phase === 'cache_cleanup') return 'cache_cleanup'
  if (phase === 'cache_refill') return 'cache_refill'
  if (phase === 'migrating') return event?.workId ?? 'prepare'
  return null
}

function phaseTitle(phase: MigrationPhase, event: MigrationProgressEvent | null): string {
  switch (phase) {
    case 'migrating':
      return event?.label ?? 'Migrating metadata'
    case 'cache_cleanup':
      return 'Cleaning caches'
    case 'cache_refill':
      return 'Refilling gallery cache'
    case 'done':
      return 'Finished'
    case 'error':
      return 'Stopped'
    default:
      return 'Ready'
  }
}

function WorkIcon({ complete, active }: { complete: boolean; active: boolean }): React.JSX.Element {
  if (complete) return <CheckCircle2Icon className="text-primary" />
  if (active) return <LoaderCircleIcon className="animate-spin text-foreground" />
  return <CircleIcon className="text-muted-foreground" />
}
