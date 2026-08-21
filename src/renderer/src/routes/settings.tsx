import {
  AlertTriangleIcon,
  CheckCircle2Icon,
  Loader2Icon,
  LockIcon,
  RefreshCwIcon,
  SettingsIcon
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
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
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card'
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldGroup,
  FieldLabel
} from '../components/ui/field'
import { Progress } from '../components/ui/progress'
import {
  errorMessage,
  type CaughtError,
  formatDate,
  lockModeLabel,
  vaultName
} from '../lib/session-utils'
import { refreshGalleryCache } from '../stores/gallery-cache'
import { ensureTagsCache, invalidateTagsCache } from '../stores/tags-cache'
import { useVaultSession } from './session'
import { VaultCompressionCard } from './vault-compression-card'
import { ServerAccessCard } from '../components/server-access-card'

type TagRebuildPhase = 'idle' | 'rebuilding' | 'resyncing' | 'done' | 'error'

export function SettingsPage(): React.JSX.Element {
  const { session, reloadCategories, lockServer } = useVaultSession()
  const [confirmOpen, setConfirmOpen] = useState(false)
  const [phase, setPhase] = useState<TagRebuildPhase>('idle')
  const [progress, setProgress] = useState({ current: 0, total: 0, detail: '' })
  const [error, setError] = useState<string | null>(null)
  const [rebuiltTagCount, setRebuiltTagCount] = useState<number | null>(null)
  const [compressionBusy, setCompressionBusy] = useState(false)
  const canRebuildTags = Boolean(session)
  const tagBusy = phase === 'rebuilding' || phase === 'resyncing'
  const busy = tagBusy || compressionBusy
  const isRemoteSession = session?.source === 'remote'

  useEffect(() => {
    if (!session) return undefined
    return window.naivault.onTagRebuildProgress((event) => {
      if (event.sessionId !== session.id) return
      setPhase('rebuilding')
      setProgress({
        current: event.current,
        total: event.total,
        detail: event.message ?? event.phase
      })
    })
  }, [session])

  const progressPercent = useMemo(() => {
    if (phase === 'done' || phase === 'resyncing') return 100
    if (progress.total <= 0) return 0
    return Math.min(100, (progress.current / progress.total) * 100)
  }, [phase, progress])

  const rebuildTags = async (): Promise<void> => {
    if (!session || busy) return
    setConfirmOpen(false)
    setPhase('rebuilding')
    setProgress({ current: 0, total: 0, detail: 'Preparing tag rebuild' })
    setError(null)
    setRebuiltTagCount(null)

    try {
      const result = await window.naivault.rebuildTags({ sessionId: session.id })
      setPhase('resyncing')
      setProgress((current) => ({ ...current, detail: 'Refreshing vault views' }))
      invalidateTagsCache()
      await Promise.all([
        ensureTagsCache(session.id, true),
        reloadCategories(),
        refreshGalleryCache(session.id)
      ])
      setRebuiltTagCount(result.rebuiltCount)
      setPhase('done')
      setProgress((current) => ({ ...current, detail: 'Tags and vault views are up to date' }))
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
      setPhase('error')
    }
  }

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-col gap-4">
      <div className="flex items-center gap-3">
        <span
          aria-hidden
          className="flex size-10 items-center justify-center rounded-lg bg-primary/10 text-primary"
        >
          <SettingsIcon className="size-6" />
        </span>
        <div className="flex flex-col gap-1">
          <h1 className="text-2xl font-semibold tracking-tight">Vault Settings</h1>
          <p className="text-sm text-muted-foreground">
            Session and lock state for the active vault.
          </p>
        </div>
      </div>
      <div className="grid gap-4 lg:grid-cols-[1fr_18rem]">
        <Card>
          <CardHeader>
            <CardTitle>Vault</CardTitle>
            <CardDescription>Active vault session details.</CardDescription>
          </CardHeader>
          <CardContent>
            <FieldGroup>
              <Field orientation="horizontal">
                <FieldLabel>Name</FieldLabel>
                <FieldContent>
                  <p className="select-text truncate text-sm font-medium">
                    {vaultName(session?.vaultPath)}
                  </p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Location</FieldLabel>
                <FieldContent>
                  <p className="select-text break-all font-mono text-xs">
                    {session?.vaultPath ?? 'No active vault'}
                  </p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Status</FieldLabel>
                <FieldContent>
                  <span className="inline-flex items-center gap-1.5 text-sm font-medium">
                    <span
                      aria-hidden
                      className="size-2 rounded-full bg-secondary shadow-[0_0_0_3px_color-mix(in_srgb,var(--secondary)_22%,transparent)]"
                    />
                    Unlocked
                  </span>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Lock mode</FieldLabel>
                <FieldContent>
                  <p className="text-sm">{lockModeLabel(session?.lockMode)}</p>
                </FieldContent>
              </Field>
              <Field orientation="horizontal">
                <FieldLabel>Opened</FieldLabel>
                <FieldContent>
                  <p className="text-sm">{formatDate(session?.openedAt)}</p>
                </FieldContent>
              </Field>
            </FieldGroup>
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Lock Vault</CardTitle>
            <CardDescription>
              Locks the vault and returns to the splash screen. All loaded images and categories
              will be cleared.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            <LockConfirmDialog
              trigger={
                <Button variant="destructive" disabled={busy}>
                  <LockIcon data-icon="inline-start" />
                  Lock Vault
                </Button>
              }
            />
            <FieldDescription>You can also lock from the sidebar at any time.</FieldDescription>
          </CardContent>
        </Card>
      </div>
      {!isRemoteSession && <ServerAccessCard session={session} onLock={lockServer} />}
      {!isRemoteSession && (
        <VaultCompressionCard
          session={session}
          disabled={tagBusy}
          onBusyChange={setCompressionBusy}
        />
      )}
      {!isRemoteSession && (
        <Card>
          <CardHeader>
            <CardTitle>Tag index</CardTitle>
            <CardDescription>
              Rebuild tag summaries from every image in this vault. Images and their metadata are
              not changed.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            {error && (
              <Alert variant="destructive">
                <AlertTriangleIcon />
                <AlertTitle>Tag rebuild failed</AlertTitle>
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            {phase === 'done' && (
              <Alert>
                <CheckCircle2Icon />
                <AlertTitle>Tag rebuild complete</AlertTitle>
                <AlertDescription>
                  {rebuiltTagCount === null
                    ? 'The tag index, categories, and gallery are refreshed.'
                    : `${rebuiltTagCount} tag${rebuiltTagCount === 1 ? '' : 's'} rebuilt and all views are refreshed.`}
                </AlertDescription>
              </Alert>
            )}
            {tagBusy && (
              <section
                className="flex flex-col gap-2"
                aria-labelledby="tag-rebuild-progress-title"
                aria-live="polite"
                role="status"
              >
                <div className="flex items-center justify-between gap-3 text-sm">
                  <span id="tag-rebuild-progress-title" className="font-medium">
                    {phase === 'resyncing' ? 'Refreshing views' : 'Rebuilding tags'}
                  </span>
                  {progress.total > 0 && (
                    <span className="tabular-nums text-muted-foreground">
                      {progress.current} of {progress.total}
                    </span>
                  )}
                </div>
                <Progress value={progressPercent} aria-label="Tag rebuild progress" />
                <p className="text-xs text-muted-foreground" aria-live="polite">
                  {progress.detail || 'Working…'}
                </p>
              </section>
            )}
            <div className="flex flex-wrap items-center gap-3">
              <Button
                onClick={() => setConfirmOpen(true)}
                disabled={!canRebuildTags || busy}
                aria-describedby="tag-rebuild-help"
              >
                {tagBusy ? (
                  <Loader2Icon className="animate-spin" data-icon="inline-start" />
                ) : (
                  <RefreshCwIcon data-icon="inline-start" />
                )}
                {tagBusy ? 'Rebuilding tags' : 'Rebuild tags from scratch'}
              </Button>
              <FieldDescription id="tag-rebuild-help">
                This can take a while for large vaults. Do not navigate away or close NaiVault until
                it completes.
              </FieldDescription>
            </div>
          </CardContent>
        </Card>
      )}

      <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Rebuild the tag index from scratch?</AlertDialogTitle>
            <AlertDialogDescription>
              NaiVault will scan every image in this vault and replace its tag summaries. Images,
              categories, and their stored metadata will not be changed.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              disabled={!canRebuildTags || busy}
              onClick={() => void rebuildTags()}
            >
              Rebuild tags
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}
