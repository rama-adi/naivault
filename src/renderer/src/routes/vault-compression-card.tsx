import { AlertTriangleIcon, ArchiveIcon, CheckCircle2Icon, Loader2Icon } from 'lucide-react'
import { useEffect, useState } from 'react'
import type {
  CompressionAlgorithm,
  CompressionProgressEvent,
  CompressVaultResponse,
  VaultCompressionConfig
} from '../../../shared/types/compression'
import type { VaultSession } from '../../../shared/types/vault'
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
import { Field, FieldDescription, FieldGroup, FieldLabel } from '../components/ui/field'
import { Progress } from '../components/ui/progress'
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue
} from '../components/ui/select'
import { errorMessage, type CaughtError } from '../lib/session-utils'

type CompressionPhase = 'loading' | 'idle' | 'running' | 'done' | 'error'

interface CompressionState {
  config: VaultCompressionConfig | null
  sessionId: string | null
  algorithm: CompressionAlgorithm
  phase: CompressionPhase
  progress: CompressionProgressEvent | CompressVaultResponse | null
  error: string | null
  confirmOpen: boolean
}

const initialState: CompressionState = {
  config: null,
  sessionId: null,
  algorithm: 'none',
  phase: 'loading',
  progress: null,
  error: null,
  confirmOpen: false
}

const compressionLabels = {
  none: 'None (original bytes)',
  zstd: 'Zstandard (byte-exact)',
  'zstd-max': 'Zstandard Maximum (byte-exact)'
} satisfies Record<CompressionAlgorithm, string>

export function VaultCompressionCard({
  session,
  disabled,
  onBusyChange
}: {
  session: VaultSession | null
  disabled: boolean
  onBusyChange: (busy: boolean) => void
}): React.JSX.Element {
  const [state, setState] = useState<CompressionState>(initialState)
  const compressionBusy = state.phase === 'running'

  useEffect(() => {
    onBusyChange(compressionBusy)
    return () => {
      if (compressionBusy) onBusyChange(false)
    }
  }, [compressionBusy, onBusyChange])

  useEffect(() => {
    let active = true
    if (!session) return () => undefined

    const sessionId = session.id
    setState((current) => ({ ...current, phase: 'loading', error: null }))
    const unsubscribe = window.naivault.onCompressionProgress((event) => {
      if (!active || event.sessionId !== sessionId) return
      setState((current) => ({
        ...current,
        config: event,
        sessionId,
        algorithm: event.algorithm,
        phase: event.state === 'completed' ? 'done' : event.state === 'error' ? 'error' : 'running',
        progress: event,
        error: event.state === 'error' ? (event.detail ?? 'Vault rewrite failed') : null
      }))
    })

    void window.naivault
      .getVaultCompression({ sessionId })
      .then((config) => {
        if (!active) return
        setState((current) => ({
          ...current,
          config,
          sessionId,
          algorithm: config.algorithm,
          phase: 'idle',
          progress: null,
          error: null
        }))
      })
      .catch((caught) => {
        if (!active) return
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        setState((current) => ({
          ...current,
          sessionId,
          phase: 'error',
          error: errorMessage(caught as CaughtError)
        }))
      })

    return () => {
      active = false
      unsubscribe()
    }
  }, [session])

  const activeConfig = session && state.sessionId === session.id ? state.config : null
  const loading = Boolean(session && state.sessionId !== session.id)
  const busy = disabled || compressionBusy
  const workPercent = state.progress
    ? 'progress' in state.progress
      ? state.progress.progress
      : state.progress.total
        ? Math.min(100, (state.progress.processed / state.progress.total) * 100)
        : 0
    : 0
  const rewriteVault = async (): Promise<void> => {
    if (!session || busy || !activeConfig) return
    setState((current) => ({
      ...current,
      confirmOpen: false,
      phase: 'running',
      error: null,
      progress: {
        ...activeConfig,
        algorithm: current.algorithm,
        processed: 0,
        remaining: 0,
        total: 0,
        finalized: false
      }
    }))

    try {
      const result = await window.naivault.compressVault({
        sessionId: session.id,
        algorithm: state.algorithm
      })
      setState((current) => ({
        ...current,
        config: result,
        sessionId: session.id,
        progress: result,
        phase: 'done'
      }))
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setState((current) => ({
        ...current,
        error: errorMessage(caught as CaughtError),
        phase: 'error'
      }))
    }
  }

  return (
    <>
      <Card>
        <CardHeader>
          <CardTitle>Vault compression</CardTitle>
          <CardDescription>
            Rewrite stored full images and thumbnails with a byte-exact compression algorithm. Image
            data is decompressed automatically when read or copied.
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {state.error && (
            <Alert variant="destructive">
              <AlertTriangleIcon />
              <AlertTitle>Vault compression failed</AlertTitle>
              <AlertDescription>{state.error}</AlertDescription>
            </Alert>
          )}
          {state.phase === 'done' && (
            <Alert>
              <CheckCircle2Icon />
              <AlertTitle>Vault rewrite complete</AlertTitle>
              <AlertDescription>
                New and existing payloads now use {compressionLabels[state.algorithm]}.
              </AlertDescription>
            </Alert>
          )}
          <FieldGroup>
            <Field>
              <FieldLabel htmlFor="vault-compression-algorithm">Compression algorithm</FieldLabel>
              <Select
                value={state.algorithm}
                onValueChange={(value) => {
                  // SAFETY: the select options above enumerate exactly the CompressionAlgorithm variants
                  setState((current) => ({
                    ...current,
                    algorithm: value as CompressionAlgorithm
                  }))
                }}
                disabled={!session || loading || busy}
              >
                <SelectTrigger id="vault-compression-algorithm" className="w-full max-w-sm">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    <SelectItem value="none">{compressionLabels.none}</SelectItem>
                    <SelectItem value="zstd">{compressionLabels.zstd}</SelectItem>
                    <SelectItem value="zstd-max">{compressionLabels['zstd-max']}</SelectItem>
                  </SelectGroup>
                </SelectContent>
              </Select>
              <FieldDescription>
                Zstandard reduces storage without changing the bytes returned by NaiVault. Zstandard
                Maximum is the slowest option and aims for the most space savings. None restores
                payloads to their uncompressed representation.
              </FieldDescription>
            </Field>
          </FieldGroup>

          {activeConfig && (
            <div className="grid gap-4" aria-live="polite">
              <StorageComparison
                id="vault-file-size"
                title="Vault file on disk"
                originalBytes={activeConfig.originalVaultSize}
                currentBytes={activeConfig.currentVaultSize}
                progressLabel="Vault file size"
                savedLabel="saved after SQLite compaction"
                unchangedLabel={
                  compressionBusy
                    ? 'The physical file is compacted after all payloads are rewritten.'
                    : 'Physical vault file size is unchanged.'
                }
              />
              <StorageComparison
                id="vault-payload-size"
                title="Image payloads"
                originalBytes={activeConfig.originalPayloadBytes}
                currentBytes={activeConfig.storedPayloadBytes}
                progressLabel="Stored image payload size"
                savedLabel="payload bytes saved"
                unchangedLabel="Stored image payload size is unchanged."
              />
            </div>
          )}

          {compressionBusy && (
            <section
              className="flex flex-col gap-2"
              aria-labelledby="vault-compression-progress-title"
              aria-live="polite"
              role="status"
            >
              <div className="flex items-center justify-between gap-3 text-sm">
                <span id="vault-compression-progress-title" className="font-medium">
                  Rewriting vault in the background
                </span>
                {Boolean(state.progress?.total) && (
                  <span className="tabular-nums text-muted-foreground">
                    {state.progress?.processed} of {state.progress?.total}
                  </span>
                )}
              </div>
              <Progress value={workPercent} aria-label="Vault compression progress" />
              {state.progress?.queueByteBudget && (
                <div className="flex flex-wrap items-baseline justify-between gap-2 text-xs">
                  <span className="font-medium">Dynamic compression queue</span>
                  <span className="tabular-nums text-muted-foreground">
                    {state.progress.queuedItems
                      ? `${state.progress.queuedItems.toLocaleString()} images · ${formatBytes(state.progress.queuedBytes ?? 0)} queued`
                      : 'Filling queue'}{' '}
                    / {formatBytes(state.progress.queueByteBudget)} budget
                    {state.progress.availableMemoryBytes
                      ? ` · ${formatBytes(state.progress.availableMemoryBytes)} free`
                      : ''}
                  </span>
                </div>
              )}
              <p className="text-xs text-muted-foreground">
                {state.progress && 'detail' in state.progress && state.progress.detail
                  ? state.progress.detail
                  : 'You can keep this window open while NaiVault processes the payloads asynchronously.'}
              </p>
            </section>
          )}

          <div className="flex flex-wrap items-center gap-3">
            <Button
              onClick={() => setState((current) => ({ ...current, confirmOpen: true }))}
              disabled={!session || !activeConfig || loading || busy}
              aria-describedby="vault-compression-help"
            >
              {compressionBusy ? (
                <Loader2Icon className="animate-spin" data-icon="inline-start" />
              ) : (
                <ArchiveIcon data-icon="inline-start" />
              )}
              {compressionBusy ? 'Rewriting vault' : 'Apply compression'}
            </Button>
            <FieldDescription id="vault-compression-help">
              The rewrite runs off the renderer thread. Applying the current option resumes an
              interrupted rewrite. Do not close NaiVault until it completes.
            </FieldDescription>
          </div>
        </CardContent>
      </Card>

      <AlertDialog
        open={state.confirmOpen}
        onOpenChange={(confirmOpen) => setState((current) => ({ ...current, confirmOpen }))}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Rewrite this vault with compression?</AlertDialogTitle>
            <AlertDialogDescription>
              Every stored full image and thumbnail will be rewritten using{' '}
              {compressionLabels[state.algorithm]}. The operation runs in the background, but
              closing NaiVault before it finishes may interrupt the rewrite.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={compressionBusy}>Cancel</AlertDialogCancel>
            <AlertDialogAction disabled={!session || busy} onClick={() => void rewriteVault()}>
              Rewrite vault
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}

function StorageComparison({
  id,
  title,
  originalBytes,
  currentBytes,
  progressLabel,
  savedLabel,
  unchangedLabel
}: {
  id: string
  title: string
  originalBytes: number
  currentBytes: number
  progressLabel: string
  savedLabel: string
  unchangedLabel: string
}): React.JSX.Element {
  const remainingPercent = originalBytes
    ? Math.min(100, Math.max(0, (currentBytes / originalBytes) * 100))
    : 0
  const savedBytes = originalBytes - currentBytes
  const savedPercent = originalBytes ? (Math.abs(savedBytes) / originalBytes) * 100 : 0

  return (
    <section className="flex flex-col gap-2" aria-labelledby={`${id}-title`}>
      <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
        <span id={`${id}-title`} className="font-medium">
          {title}
        </span>
        <span className="tabular-nums text-muted-foreground">
          {formatBytes(originalBytes)} → {formatBytes(currentBytes)}
        </span>
      </div>
      <Progress value={remainingPercent} aria-label={progressLabel} />
      <p className="text-xs text-muted-foreground">
        {savedBytes > 0
          ? `${formatBytes(savedBytes)} ${savedLabel} (${savedPercent.toFixed(1)}%)`
          : savedBytes < 0
            ? `${formatBytes(Math.abs(savedBytes))} larger (${savedPercent.toFixed(1)}%)`
            : unchangedLabel}
      </p>
    </section>
  )
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB', 'TB']
  const exponent = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
  const value = bytes / 1024 ** exponent
  return `${value.toFixed(value >= 10 || exponent === 0 ? 0 : 1)} ${units[exponent]}`
}
