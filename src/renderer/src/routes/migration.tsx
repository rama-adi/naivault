import {
  AlertTriangleIcon,
  ArrowLeftIcon,
  CheckCircle2Icon,
  CircleIcon,
  LoaderCircleIcon
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { Navigate, useNavigate } from 'react-router-dom'
import type { MigrationProgressEvent, VaultSession } from '../../../shared'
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
import { usePlatform } from '../hooks/use-platform'
import { errorMessage, type CaughtError, vaultName } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { clearGalleryCache } from '../stores/gallery-cache'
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
  { id: 'backfill_metadata', label: 'Upgrade every image to the current storage format' },
  { id: 'compatibility', label: 'Finalize the upgrade and compact the vault' },
  { id: 'reopen_vault', label: 'Reopen the migrated vault in the app' },
  { id: 'cache_cleanup', label: 'Clear stale thumbnail and image caches' },
  { id: 'cache_refill', label: 'Prepare gallery pages for fresh loading' }
]

/** Work for a legacy `.naivl`: it is copied into a new `.nvlhd` next to it. */
const UPGRADE_WORK_ITEMS: WorkItem[] = [
  { id: 'prepare', label: 'Check the vault and its password' },
  { id: 'open_worker', label: 'Open the vault in a background upgrade worker' },
  { id: 'backfill_metadata', label: 'Bring older vault data up to date' },
  { id: 'convert_vault', label: 'Copy every image into the new vault file' },
  { id: 'verify_vault', label: 'Verify the copy against the original' },
  { id: 'reopen_vault', label: 'Open the upgraded vault in the app' },
  { id: 'cache_cleanup', label: 'Clear stale thumbnail and image caches' },
  { id: 'cache_refill', label: 'Prepare gallery pages for fresh loading' }
]

export function MigrationPage(): React.JSX.Element {
  const { session, migrateVaultSchema, lockVault } = useVaultSession()
  const navigate = useNavigate()
  const platform = usePlatform()
  const isMac = platform === 'darwin'
  const isWindows = platform === 'win32'
  const [keepV1Backcompat, setKeepV1Backcompat] = useState(session?.backcompatTarget === 1)
  const [confirmOpen, setConfirmOpen] = useState(false)
  const [phase, setPhase] = useState<MigrationPhase>('idle')
  const [progressEvent, setProgressEvent] = useState<MigrationProgressEvent | null>(null)
  const [completedWorkIds, setCompletedWorkIds] = useState<Set<LocalWorkId>>(new Set())
  const [error, setError] = useState<string | null>(null)
  // A legacy .naivl is copied into a new .nvlhd rather than migrated in place.
  // The session moves to the .nvlhd when that finishes; the page keeps
  // describing the upgrade it ran.
  const [upgradeTarget] = useState(() => session?.upgradeTargetPath)
  const [title] = useState(() => vaultName(session?.vaultPath))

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
    if (phase === 'cache_refill') return 100
    return progressEvent?.progress ?? (phase === 'done' ? 100 : 0)
  }, [phase, progressEvent])

  const progressLabel = useMemo(() => {
    if (phase === 'cache_refill') {
      return 'Gallery thumbnails will load on demand'
    }
    if (phase === 'cache_cleanup') return 'Stale caches cleared'
    if (phase === 'done') return 'Migration finished'
    return progressEvent?.detail ?? 'Ready to migrate'
  }, [phase, progressEvent])

  if (!session) return <Navigate to="/" replace />
  if (!session.needsMigration && phase === 'idle') return <Navigate to="/items" replace />

  const migrating = phase === 'migrating' || phase === 'cache_cleanup' || phase === 'cache_refill'
  const workItems = upgradeTarget ? UPGRADE_WORK_ITEMS : WORK_ITEMS
  const hasV1Data = !upgradeTarget && vaultHasV1Data(session)
  const activeWorkId = resolveActiveWorkId(phase, progressEvent)

  const startMigration = async (): Promise<void> => {
    setConfirmOpen(false)
    setError(null)
    setProgressEvent(null)
    setCompletedWorkIds(new Set())
    setPhase('migrating')
    clearGalleryCache(session.id)

    try {
      await migrateVaultSchema(hasV1Data && keepV1Backcompat ? 1 : null)
      setPhase('cache_cleanup')
      setCompletedWorkIds((current) => new Set([...current, 'cache_cleanup']))
      clearGalleryCache(session.id)
      setPhase('cache_refill')
      setCompletedWorkIds((current) => new Set([...current, 'cache_refill']))
      setPhase('done')
    } catch (caught) {
      setPhase('error')
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
    }
  }

  return (
    <div className="flex h-svh min-w-0 flex-col overflow-hidden bg-background">
      <header className="app-drag-region flex h-12 shrink-0 select-none items-center gap-3 border-b border-sidebar-border bg-sidebar text-sidebar-foreground">
        <div
          className={cn(
            'app-no-drag flex shrink-0 items-center',
            isMac ? 'pl-[6.25rem] pr-1' : 'pl-3 pr-1'
          )}
        >
          <Button
            type="button"
            variant="outline"
            size="sm"
            aria-label={upgradeTarget && phase !== 'done' ? 'Close vault' : 'Back to gallery'}
            disabled={migrating}
            onClick={() =>
              // Nothing of a legacy vault opens until it is upgraded.
              upgradeTarget && phase !== 'done' ? void lockVault() : navigate('/items')
            }
            className="h-7 gap-1.5 px-2"
          >
            <ArrowLeftIcon className="size-3.5" />
            <span>{upgradeTarget && phase !== 'done' ? 'Close' : 'Back'}</span>
          </Button>
        </div>
        <div className="flex min-w-0 flex-1 items-center">
          <h1 className="truncate text-sm font-semibold">Upgrade Vault Storage</h1>
        </div>
        <div aria-hidden className={cn('shrink-0', isWindows ? 'w-[9rem]' : 'w-3')} />
      </header>
      <main className="min-h-0 flex-1 overflow-y-auto">
        <div className="flex min-h-full justify-center px-4 py-6 sm:items-center sm:px-6 sm:py-8">
          <div className="flex w-full max-w-2xl flex-col gap-6">
            <section className="flex flex-col gap-1.5">
              <h2 className="text-lg font-semibold tracking-tight">Upgrade {title}</h2>
              {upgradeTarget ? (
                <p className="text-sm text-muted-foreground">
                  This vault uses the older <code>.naivl</code> format. NaiVault copies it into a
                  new single-file vault, <strong>{vaultName(upgradeTarget)}</strong>, in the same
                  folder, checks the copy, and opens it. The <code>.naivl</code> file stays where it
                  is until you remove it; older NaiVault versions can still open it.
                </p>
              ) : (
                <p className="text-sm text-muted-foreground">
                  This vault uses an older storage format. The gallery stays offline during the
                  upgrade, then thumbnails load from the upgraded vault when you return.
                </p>
              )}
            </section>

            {hasV1Data && (
              <V1CompatibilityOption
                checked={keepV1Backcompat}
                disabled={migrating}
                onCheckedChange={setKeepV1Backcompat}
              />
            )}

            {migrating && (
              <Alert variant="destructive">
                <AlertTriangleIcon />
                <AlertTitle>Do not close NaiVault</AlertTitle>
                <AlertDescription>
                  {upgradeTarget
                    ? 'The vault is being copied into its new file. If NaiVault closes before the upgrade finishes, the upgrade picks up where it stopped the next time you open this vault.'
                    : 'The vault file is being rewritten and compacted. Closing the app before migration finishes can corrupt the vault.'}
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

            <section
              className="flex flex-col gap-3 rounded-lg border bg-card p-4"
              role="status"
              aria-live="polite"
            >
              <div className="flex items-center justify-between gap-4 text-sm">
                <span className="font-medium">{phaseTitle(phase, progressEvent)}</span>
                <span className="tabular-nums text-muted-foreground">{Math.round(progress)}%</span>
              </div>
              <Progress value={progress} aria-label="Migration progress" />
              <p className="text-xs text-muted-foreground">{progressLabel}</p>
            </section>

            <div className="flex flex-wrap gap-2">
              <Button disabled={migrating || phase === 'done'} onClick={() => setConfirmOpen(true)}>
                {phase === 'done' ? 'Migration complete' : 'Upgrade vault'}
              </Button>
              {phase === 'done' && (
                <Button variant="outline" onClick={() => navigate('/items')}>
                  Return to gallery
                </Button>
              )}
            </div>

            <section className="overflow-hidden rounded-lg border bg-card">
              <div className="border-b bg-muted/40 px-4 py-2.5">
                <h2 className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
                  Migration work
                </h2>
              </div>
              <ul className="divide-y">
                {workItems.map((item) => {
                  const complete = completedWorkIds.has(item.id)
                  const active = item.id === activeWorkId && migrating
                  return (
                    <li key={item.id} className="flex items-center gap-3 px-4 py-2.5 text-sm">
                      <WorkIcon complete={complete} active={active} />
                      <span
                        className={cn(
                          'min-w-0 flex-1',
                          complete && 'text-foreground',
                          active && 'font-medium text-foreground',
                          !complete && !active && 'text-muted-foreground'
                        )}
                      >
                        {workItemLabel(item, hasV1Data)}
                      </span>
                    </li>
                  )
                })}
              </ul>
            </section>
          </div>
        </div>

        <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Start vault migration?</AlertDialogTitle>
              <AlertDialogDescription>
                {upgradeTarget
                  ? `NaiVault will copy this vault into ${vaultName(upgradeTarget)} in a background worker and open it when the copy checks out. Make sure the folder has room for a second copy of the vault.`
                  : 'NaiVault will upgrade the vault in a background worker, temporarily pause gallery access, and rebuild the thumbnail cache after the upgrade finishes.'}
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

/**
 * Same rule as the engine: v1 caption data exists in a schema 1 vault, or in a
 * later one that kept v1 compatibility. An unknown version may be schema 1.
 */
function vaultHasV1Data(
  session: Pick<VaultSession, 'schemaVersion' | 'backcompatTarget'>
): boolean {
  return (session.schemaVersion ?? 1) < 2 || session.backcompatTarget === 1
}

function workItemLabel(item: WorkItem, hasV1Data: boolean): string {
  return item.id === 'compatibility' && hasV1Data
    ? 'Apply the selected v1 compatibility policy'
    : item.label
}

function V1CompatibilityOption({
  checked,
  disabled,
  onCheckedChange
}: {
  checked: boolean
  disabled: boolean
  onCheckedChange: (checked: boolean) => void
}): React.JSX.Element {
  return (
    <section className="rounded-lg border bg-card p-4">
      <FieldGroup>
        <Field orientation="horizontal" data-disabled={disabled}>
          <Checkbox
            id="keep-v1-backcompat-page"
            checked={checked}
            disabled={disabled}
            onCheckedChange={(value) => onCheckedChange(value === true)}
          />
          <FieldContent>
            <FieldLabel htmlFor="keep-v1-backcompat-page">Keep v1 compatibility</FieldLabel>
            <FieldDescription>
              Keep duplicate v1 caption metadata for older NaiVault builds. Leave unchecked for a
              smaller vault that discards the legacy v1 metadata after the upgrade.
            </FieldDescription>
          </FieldContent>
        </Field>
      </FieldGroup>
    </section>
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
      return event?.label ?? 'Upgrading vault storage'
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
