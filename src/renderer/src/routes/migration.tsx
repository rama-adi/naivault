import { AlertTriangleIcon, ArrowLeftIcon, Loader2Icon } from 'lucide-react'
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

type MigrationPhase = 'idle' | 'migrating' | 'cache_cleanup' | 'cache_refill' | 'done' | 'error'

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
    })
  }, [session])

  const progress = useMemo(() => {
    if (phase === 'cache_cleanup') return 100
    if (phase === 'cache_refill') return 100
    return progressEvent?.progress ?? (phase === 'done' ? 100 : 0)
  }, [phase, progressEvent])

  const progressDetail = useMemo(() => {
    if (phase === 'migrating') return progressEvent?.detail ?? null
    return null
  }, [phase, progressEvent])

  if (!session) return <Navigate to="/" replace />
  if (!session.needsMigration && phase === 'idle') return <Navigate to="/items" replace />

  const migrating = phase === 'migrating' || phase === 'cache_cleanup' || phase === 'cache_refill'
  const hasV1Data = !upgradeTarget && vaultHasV1Data(session)

  const startMigration = async (): Promise<void> => {
    setConfirmOpen(false)
    setError(null)
    setProgressEvent(null)
    setPhase('migrating')
    clearGalleryCache(session.id)

    try {
      await migrateVaultSchema(hasV1Data && keepV1Backcompat ? 1 : null)
      setPhase('cache_cleanup')
      clearGalleryCache(session.id)
      setPhase('cache_refill')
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
          <h1 className="truncate text-sm font-semibold">Upgrade Vault</h1>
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
                  Copies this <code>.naivl</code> vault into{' '}
                  <strong>{vaultName(upgradeTarget)}</strong> and verifies it. The original{' '}
                  <code>.naivl</code> file is left untouched.
                </p>
              ) : (
                <p className="text-sm text-muted-foreground">
                  Updates this vault to the current storage format.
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
                    ? 'If interrupted, the upgrade resumes next time you open this vault.'
                    : 'Closing now can corrupt the vault.'}
                </AlertDescription>
              </Alert>
            )}

            {error && (
              <Alert variant="destructive">
                <AlertTriangleIcon />
                <AlertTitle>Upgrade failed</AlertTitle>
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}

            <section
              className="flex flex-col gap-3 rounded-lg border bg-card p-4"
              role="status"
              aria-live="polite"
            >
              <div className="flex items-center justify-between gap-4 text-sm">
                <span className="flex items-center gap-2 font-medium">
                  {migrating && (
                    <Loader2Icon
                      aria-hidden
                      className="size-4 shrink-0 animate-spin text-muted-foreground"
                    />
                  )}
                  {phaseTitle(phase, progressEvent)}
                </span>
                <span className="tabular-nums text-muted-foreground">{Math.round(progress)}%</span>
              </div>
              <Progress
                value={progress}
                aria-label="Upgrade progress"
                className={cn(migrating && progress === 0 && 'animate-pulse')}
              />
              {progressDetail && <p className="text-xs text-muted-foreground">{progressDetail}</p>}
            </section>

            <div className="flex flex-wrap gap-2">
              <Button disabled={migrating || phase === 'done'} onClick={() => setConfirmOpen(true)}>
                {migrating && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
                {phase === 'done' ? 'Upgrade complete' : migrating ? 'Upgrading…' : 'Upgrade vault'}
              </Button>
              {phase === 'done' && (
                <Button variant="outline" onClick={() => navigate('/items')}>
                  Return to gallery
                </Button>
              )}
            </div>
          </div>
        </div>

        <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Upgrade vault?</AlertDialogTitle>
              <AlertDialogDescription>
                {upgradeTarget
                  ? `Creates ${vaultName(upgradeTarget)} in the same folder. Make sure you have enough disk space for a copy.`
                  : 'Gallery access pauses until the upgrade finishes.'}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction onClick={() => void startMigration()}>Upgrade</AlertDialogAction>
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
              Keep legacy v1 metadata for older NaiVault versions. Uncheck for a smaller vault.
            </FieldDescription>
          </FieldContent>
        </Field>
      </FieldGroup>
    </section>
  )
}

function phaseTitle(phase: MigrationPhase, event: MigrationProgressEvent | null): string {
  switch (phase) {
    case 'migrating':
      return event?.label ?? 'Upgrading…'
    case 'cache_cleanup':
    case 'cache_refill':
      return 'Finishing…'
    case 'done':
      return 'Upgrade complete'
    case 'error':
      return 'Stopped'
    default:
      return 'Ready'
  }
}
