import {
  ClipboardCopyIcon,
  FolderOpenIcon,
  FolderSearchIcon,
  ImagePlusIcon,
  Loader2Icon,
  RefreshCwIcon,
  RotateCcwIcon,
  UploadIcon
} from 'lucide-react'
import { DragEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import type { BulkIngestFolder, BulkIngestScanRow, NaiVaultApi } from '../../../../shared'
import {
  BulkEmptyState,
  BulkModePicker,
  BulkModeSwitch,
  BulkOptionsPanel,
  BulkRowList,
  IngestOutcomeBanner
} from './bulk-ingest-panels'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle
} from '../../components/ui/alert-dialog'
import { Button } from '../../components/ui/button'
import { Progress } from '../../components/ui/progress'
import { Tooltip, TooltipContent, TooltipTrigger } from '../../components/ui/tooltip'
import { useHideDetailSidebar } from '../../components/shell-layout'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import { cn } from '../../lib/utils'
import { refreshGalleryCache } from '../../stores/gallery-cache'
import { invalidateTagsCache } from '../../stores/tags-cache'
import { useVaultSession } from '../session'
import type { BulkMode, BulkPhase, IngestOutcome, ProgressState } from './types'

export function BulkIngestPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  // A single full-width page: its own options column replaces the shell's detail sidebar.
  useHideDetailSidebar()
  const [mode, setMode] = useState<BulkMode | null>(null)
  const [phase, setPhase] = useState<BulkPhase>('idle')
  const [folder, setFolder] = useState<BulkIngestFolder | null>(null)
  const [error, setError] = useState<string | null>(null)
  const [rows, setRows] = useState<BulkIngestScanRow[]>([])
  const [excludedPaths, setExcludedPaths] = useState<Set<string>>(() => new Set())
  const [rowErrors, setRowErrors] = useState<Map<string, string>>(() => new Map())
  const [selectedCategoryIds, setSelectedCategoryIds] = useState<Set<string>>(() => new Set())
  const [trashSources, setTrashSources] = useState(false)
  const [progress, setProgress] = useState<ProgressState>({ current: 0, total: 0, fileName: null })
  const [outcome, setOutcome] = useState<IngestOutcome | null>(null)
  const [confirmIngestOpen, setConfirmIngestOpen] = useState(false)
  const [pendingMode, setPendingMode] = useState<BulkMode | null>(null)
  const [dragActive, setDragActive] = useState(false)
  const abortRef = useRef<AbortController | null>(null)
  const folderRef = useRef<BulkIngestFolder | null>(null)
  const operationRef = useRef(false)
  const mountedRef = useRef(true)

  useEffect(() => {
    folderRef.current = folder
  }, [folder])

  // Leaving the page discards a temp folder. A running ingest is stopped first and removes
  // the folder itself once its current file finishes, so no import reads a deleted file.
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
      if (abortRef.current) {
        abortRef.current.abort()
        return
      }
      discardTempFolder(folderRef.current)
    }
  }, [])

  const validRows = useMemo(
    () => rows.filter((row) => row.canImport && !excludedPaths.has(row.filePath)),
    [excludedPaths, rows]
  )
  const selectedCategories = useMemo(
    () => categories.filter((category) => selectedCategoryIds.has(category.id)),
    [categories, selectedCategoryIds]
  )
  const busy = phase === 'preparing' || phase === 'scanning' || phase === 'ingesting'

  const runExclusive = useCallback(async (operation: () => Promise<void>): Promise<void> => {
    if (operationRef.current) return
    operationRef.current = true
    try {
      await operation()
    } finally {
      operationRef.current = false
    }
  }, [])

  const resetList = useCallback((): void => {
    setRows([])
    setExcludedPaths(new Set())
    setRowErrors(new Map())
    setOutcome(null)
    setError(null)
  }, [])

  const createTempFolder = useCallback(
    (): Promise<void> =>
      runExclusive(async () => {
        setPhase('preparing')
        resetList()
        try {
          const nextFolder = await window.naivault.createBulkIngestFolder()
          folderRef.current = nextFolder
          setFolder(nextFolder)
          setPhase('ready')
          await window.naivault.openBulkIngestFolder({ folderPath: nextFolder.folderPath })
        } catch (nextError) {
          // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
          setError(errorMessage(nextError as CaughtError))
          setPhase('error')
        }
      }),
    [resetList, runExclusive]
  )

  const scanFolder = useCallback(
    (target: BulkIngestFolder | null = folderRef.current, quiet = false): Promise<void> =>
      runExclusive(async () => {
        if (!target) return
        setPhase('scanning')
        try {
          const response = await window.naivault.scanBulkIngestFolder({
            folderPath: target.folderPath
          })
          setRows(response.rows)
          setExcludedPaths(new Set())
          setRowErrors(new Map())
          setPhase('ready')
          if (!quiet) {
            toast.success(
              `Found ${response.rows.length} ${response.rows.length === 1 ? 'image' : 'images'}.`
            )
          }
        } catch (nextError) {
          // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
          toast.error(errorMessage(nextError as CaughtError))
          setPhase('ready')
        }
      }),
    [runExclusive]
  )

  const chooseFolder = useCallback(async (): Promise<void> => {
    let chosen: BulkIngestFolder | null = null
    await runExclusive(async () => {
      try {
        chosen = await window.naivault.selectBulkIngestFolder()
      } catch (nextError) {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(nextError as CaughtError))
      }
      if (!chosen) return
      resetList()
      folderRef.current = chosen
      setFolder(chosen)
    })
    if (chosen) await scanFolder(chosen, true)
  }, [resetList, runExclusive, scanFolder])

  const addFiles = useCallback(
    (): Promise<void> =>
      runExclusive(async () => {
        try {
          const { filePaths } = await window.naivault.selectImportFiles()
          if (filePaths.length === 0) return
          setPhase('scanning')
          setOutcome(null)
          const response = await window.naivault.previewBulkIngestFiles({ filePaths })
          setRows((current) => mergeRows(current, response.rows))
          setPhase('ready')
        } catch (nextError) {
          // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
          toast.error(errorMessage(nextError as CaughtError))
          setPhase('ready')
        }
      }),
    [runExclusive]
  )

  const enterMode = useCallback(
    (next: BulkMode): void => {
      discardTempFolder(folderRef.current)
      folderRef.current = null
      setFolder(null)
      resetList()
      setMode(next)
      setPhase('idle')
      if (next === 'temp') void createTempFolder()
      if (next === 'folder') void chooseFolder()
      if (next === 'files') void addFiles()
    },
    [addFiles, chooseFolder, createTempFolder, resetList]
  )

  const requestMode = useCallback(
    (next: BulkMode): void => {
      if (busy || next === mode) return
      // Files placed straight into the temp folder exist nowhere else; confirm before dropping them.
      if (mode === 'temp' && rows.length > 0) {
        setPendingMode(next)
        return
      }
      enterMode(next)
    },
    [busy, enterMode, mode, rows.length]
  )

  const resetTempFolder = useCallback((): Promise<void> => {
    discardTempFolder(folderRef.current)
    folderRef.current = null
    setFolder(null)
    return createTempFolder()
  }, [createTempFolder])

  const ingest = useCallback(async (): Promise<void> => {
    if (!session || validRows.length === 0 || abortRef.current) return
    const controller = new AbortController()
    abortRef.current = controller
    const batch = validRows
    const target = folderRef.current
    const batchMode = mode
    const categoriesToAssign = selectedCategories
    setPhase('ingesting')
    setOutcome(null)
    setProgress({ current: 0, total: batch.length, fileName: null })

    const importedPaths: string[] = []
    const failures = new Map<string, string>()
    let assignFailures = 0
    try {
      for (const row of batch) {
        if (controller.signal.aborted) break
        setProgress({
          current: importedPaths.length + failures.size,
          total: batch.length,
          fileName: row.relativePath
        })
        let imageId: string
        try {
          imageId = (
            await window.naivault.importImageFile({ sessionId: session.id, filePath: row.filePath })
          ).imageId
        } catch (importError) {
          // One unreadable file must not strand the rest of the batch.
          // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
          failures.set(row.filePath, errorMessage(importError as CaughtError))
          continue
        }
        // The image is in the vault now; a failed assignment must not mark it for re-import.
        importedPaths.push(row.filePath)
        // Retry each failed assignment once so a transient error does not leave the image
        // uncategorized; only a second failure is reported.
        const assignOnce = (categoryId: string): ReturnType<NaiVaultApi['assignCategory']> =>
          window.naivault.assignCategory({ sessionId: session.id, imageId, categoryId })
        const assigned = await Promise.allSettled(
          categoriesToAssign.map((category) =>
            assignOnce(category.id).catch(() => assignOnce(category.id))
          )
        )
        if (assigned.some((result) => result.status === 'rejected')) assignFailures += 1
      }
    } finally {
      abortRef.current = null
    }

    const cancelled = controller.signal.aborted
    if (!mountedRef.current) {
      discardTempFolder(target)
      if (importedPaths.length > 0) void refreshGalleryCache(session.id)
      return
    }

    // Imported rows leave the list so a retry can never import them twice.
    const imported = new Set(importedPaths)
    const remaining = rows.filter((row) => !imported.has(row.filePath))
    const nextOutcome: IngestOutcome = {
      imported: importedPaths.length,
      failed: failures.size,
      cancelled,
      assignFailed: assignFailures > 0 ? assignFailures : undefined
    }

    if (batchMode === 'folder' && trashSources && target && importedPaths.length > 0) {
      try {
        const result = await window.naivault.trashBulkIngestSources({
          folderPath: target.folderPath,
          filePaths: importedPaths
        })
        nextOutcome.trashed = result.trashed.length
        nextOutcome.trashFailed = result.failed
      } catch (trashError) {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(trashError as CaughtError))
      }
    }

    const everythingImported =
      !cancelled &&
      failures.size === 0 &&
      remaining.every((row) => !row.canImport || excludedPaths.has(row.filePath))
    if (batchMode === 'temp' && target && everythingImported) {
      try {
        await window.naivault.cleanupBulkIngestFolder({ folderPath: target.folderPath })
        folderRef.current = null
        setFolder(null)
        nextOutcome.folderRemoved = true
      } catch (cleanupError) {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(cleanupError as CaughtError))
      }
    }

    setRows(nextOutcome.folderRemoved ? [] : remaining)
    setRowErrors(failures)
    setExcludedPaths(new Set())
    setOutcome(nextOutcome)
    setProgress({ current: batch.length, total: batch.length, fileName: null })
    setPhase('ready')

    if (importedPaths.length > 0) {
      await refreshGalleryCache(session.id)
      await reloadCategories()
      invalidateTagsCache(session.id)
    }
  }, [
    excludedPaths,
    mode,
    reloadCategories,
    rows,
    selectedCategories,
    session,
    trashSources,
    validRows
  ])

  const cancelIngest = useCallback((): void => {
    abortRef.current?.abort()
  }, [])

  const toggleCategory = useCallback((categoryId: string): void => {
    setSelectedCategoryIds((current) => {
      const next = new Set(current)
      if (next.has(categoryId)) next.delete(categoryId)
      else next.add(categoryId)
      return next
    })
  }, [])

  const clearCategories = useCallback((): void => setSelectedCategoryIds(new Set()), [])

  const createCategory = useCallback(
    async (title: string): Promise<void> => {
      if (!session) return
      try {
        const created = await window.naivault.addCategory({ sessionId: session.id, title })
        await reloadCategories()
        setSelectedCategoryIds((current) => new Set(current).add(created.categoryId))
      } catch (createError) {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(createError as CaughtError))
      }
    },
    [reloadCategories, session]
  )

  const toggleRowExclusion = useCallback((row: BulkIngestScanRow, excluded: boolean): void => {
    setExcludedPaths((current) => {
      const next = new Set(current)
      if (excluded) next.add(row.filePath)
      else next.delete(row.filePath)
      return next
    })
  }, [])

  const removeRow = useCallback((row: BulkIngestScanRow): void => {
    setRows((current) => current.filter((candidate) => candidate.filePath !== row.filePath))
  }, [])

  const handleDrop = useCallback(
    async (event: DragEvent<HTMLDivElement>): Promise<void> => {
      event.preventDefault()
      setDragActive(false)
      const target = folderRef.current
      if (mode !== 'temp' || !target || busy) return
      // SAFETY: Electron's bridge exposes the absolute filesystem `path` on dropped File objects.
      const files = Array.from(event.dataTransfer.files) as Array<File & { path?: string }>
      const filePaths = files
        .map((file) => file.path)
        .filter((path): path is string => Boolean(path))
      if (filePaths.length === 0) {
        toast.error('Could not read dropped paths. Copy files into the folder instead.')
        return
      }
      try {
        const result = await window.naivault.dropFilesToBulkIngestFolder({
          folderPath: target.folderPath,
          filePaths
        })
        if (result.skipped > 0) {
          toast.warning(
            `Skipped ${result.skipped} unsupported ${result.skipped === 1 ? 'file' : 'files'}.`
          )
        }
        await scanFolder(target, true)
      } catch (dropError) {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(dropError as CaughtError))
      }
    },
    [busy, mode, scanFolder]
  )

  // The whole list area accepts drops in temp mode, not just the empty state.
  const dropHandlers =
    mode === 'temp'
      ? {
          onDragOver: (event: DragEvent<HTMLDivElement>) => {
            event.preventDefault()
            setDragActive(true)
          },
          onDragLeave: (event: DragEvent<HTMLDivElement>) => {
            // Leaving into a child element is not leaving the zone.
            if (
              event.relatedTarget instanceof Node &&
              event.currentTarget.contains(event.relatedTarget)
            ) {
              return
            }
            setDragActive(false)
          },
          onDrop: (event: DragEvent<HTMLDivElement>) => void handleDrop(event)
        }
      : {}

  const optionsPanel = useMemo(
    () => (
      <BulkOptionsPanel
        mode={mode}
        categories={categories}
        selectedCategoryIds={selectedCategoryIds}
        onToggleCategory={toggleCategory}
        onClearCategories={clearCategories}
        onCreateCategory={createCategory}
        trashSources={trashSources}
        onTrashSourcesChange={setTrashSources}
        disabled={phase === 'ingesting'}
      />
    ),
    [
      categories,
      clearCategories,
      createCategory,
      mode,
      phase,
      selectedCategoryIds,
      toggleCategory,
      trashSources
    ]
  )

  return (
    <section className="flex h-full min-h-0 min-w-0 flex-col gap-4">
      {!mode ? (
        <BulkModePicker onSelect={requestMode} />
      ) : (
        <>
          <BulkModeSwitch mode={mode} onSelect={requestMode} disabled={busy} />
          <div className="grid min-h-0 flex-1 gap-4 md:grid-cols-[minmax(0,1fr)_17rem]">
            <div className="flex min-h-0 min-w-0 flex-col gap-3">
              <SourceBar
                mode={mode}
                folder={folder}
                busy={busy}
                rowCount={rows.length}
                onAddFiles={() => void addFiles()}
                onChooseFolder={() => void chooseFolder()}
                onScan={() => void scanFolder()}
                onResetTemp={() => void resetTempFolder()}
              />
              {outcome && <IngestOutcomeBanner outcome={outcome} mode={mode} />}
              <div
                className={cn(
                  'flex min-h-0 flex-1 flex-col rounded-item transition-shadow duration-200',
                  dragActive && 'ring-2 ring-ring/60'
                )}
                data-testid="bulk-drop-zone"
                {...dropHandlers}
              >
                {phase === 'preparing' || (phase === 'scanning' && rows.length === 0) ? (
                  <BulkEmptyState mode={mode} loading />
                ) : rows.length === 0 ? (
                  <BulkEmptyState
                    mode={mode}
                    error={phase === 'error' ? error : null}
                    folderReady={Boolean(folder)}
                    completed={Boolean(outcome?.folderRemoved)}
                    onAddFiles={() => void addFiles()}
                    onChooseFolder={() => void chooseFolder()}
                    onScan={() => void scanFolder()}
                    onOpenFolder={() => folder && void openFolder(folder)}
                    onStartBatch={() => void createTempFolder()}
                  />
                ) : (
                  <BulkRowList
                    rows={rows}
                    excludedPaths={excludedPaths}
                    rowErrors={rowErrors}
                    removable={mode === 'files'}
                    disabled={phase === 'ingesting'}
                    onToggleRow={toggleRowExclusion}
                    onRemoveRow={removeRow}
                  />
                )}
              </div>
              <IngestBar
                phase={phase}
                validCount={validRows.length}
                skippedCount={rows.length - validRows.length}
                categoryCount={selectedCategories.length}
                progress={progress}
                canIngest={Boolean(session) && validRows.length > 0 && phase === 'ready'}
                onIngest={() => setConfirmIngestOpen(true)}
                onCancel={cancelIngest}
              />
            </div>
            {optionsPanel}
          </div>
        </>
      )}

      <AlertDialog open={confirmIngestOpen} onOpenChange={setConfirmIngestOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              Ingest {validRows.length} {validRows.length === 1 ? 'image' : 'images'}?
            </AlertDialogTitle>
            <AlertDialogDescription>
              {describeIngest(mode, validRows.length, selectedCategories.length, trashSources)}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              onClick={(event) => {
                event.preventDefault()
                setConfirmIngestOpen(false)
                void ingest()
              }}
            >
              Ingest
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog
        open={pendingMode !== null}
        onOpenChange={(open) => {
          if (!open) setPendingMode(null)
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Discard temp folder?</AlertDialogTitle>
            <AlertDialogDescription>
              {rows.length} unimported {rows.length === 1 ? 'file' : 'files'} in the temp folder
              will be deleted.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              onClick={() => {
                const next = pendingMode
                setPendingMode(null)
                if (next) enterMode(next)
              }}
            >
              Discard
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}

function SourceBar({
  mode,
  folder,
  busy,
  rowCount,
  onAddFiles,
  onChooseFolder,
  onScan,
  onResetTemp
}: {
  mode: BulkMode
  folder: BulkIngestFolder | null
  busy: boolean
  rowCount: number
  onAddFiles: () => void
  onChooseFolder: () => void
  onScan: () => void
  onResetTemp: () => void
}): React.JSX.Element {
  const copyPath = (): void => {
    if (!folder) return
    void navigator.clipboard.writeText(folder.uploadPath)
    toast.success('Copied folder path.')
  }

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-2">
      <div className="flex min-w-0 flex-1 items-center gap-1">
        {mode === 'files' ? (
          <p className="text-sm text-muted-foreground">
            {rowCount > 0 ? `${rowCount} selected` : 'Select PNGs with NovelAI metadata.'}
          </p>
        ) : folder ? (
          <>
            <span
              className="min-w-0 select-all truncate font-mono text-xs text-muted-foreground"
              title={folder.uploadPath}
            >
              {folder.uploadPath}
            </span>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  onClick={copyPath}
                  aria-label="Copy folder path"
                >
                  <ClipboardCopyIcon />
                </Button>
              </TooltipTrigger>
              <TooltipContent>Copy folder path</TooltipContent>
            </Tooltip>
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  onClick={() => void openFolder(folder)}
                  aria-label="Open import folder"
                >
                  <FolderOpenIcon />
                </Button>
              </TooltipTrigger>
              <TooltipContent>Show in file manager</TooltipContent>
            </Tooltip>
          </>
        ) : (
          <p className="text-sm text-muted-foreground">
            {mode === 'temp' ? 'Preparing temp folder…' : 'No folder selected.'}
          </p>
        )}
      </div>
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        {mode === 'files' && (
          <Button variant="outline" size="sm" onClick={onAddFiles} disabled={busy}>
            <ImagePlusIcon data-icon="inline-start" />
            {rowCount > 0 ? 'Add images' : 'Select images'}
          </Button>
        )}
        {mode === 'folder' && (
          <Button variant="outline" size="sm" onClick={onChooseFolder} disabled={busy}>
            <FolderSearchIcon data-icon="inline-start" />
            {folder ? 'Change folder' : 'Choose folder'}
          </Button>
        )}
        {mode !== 'files' && (
          <Button variant="outline" size="sm" onClick={onScan} disabled={busy || !folder}>
            <RefreshCwIcon data-icon="inline-start" />
            {rowCount > 0 ? 'Rescan' : 'Scan'}
          </Button>
        )}
        {mode === 'temp' && (
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                onClick={onResetTemp}
                disabled={busy || !folder}
                aria-label="Reset temp folder"
              >
                <RotateCcwIcon />
              </Button>
            </TooltipTrigger>
            <TooltipContent>Reset temp folder</TooltipContent>
          </Tooltip>
        )}
      </div>
    </div>
  )
}

function IngestBar({
  phase,
  validCount,
  skippedCount,
  categoryCount,
  progress,
  canIngest,
  onIngest,
  onCancel
}: {
  phase: BulkPhase
  validCount: number
  skippedCount: number
  categoryCount: number
  progress: ProgressState
  canIngest: boolean
  onIngest: () => void
  onCancel: () => void
}): React.JSX.Element {
  if (phase === 'ingesting') {
    const percent = progress.total ? Math.round((progress.current / progress.total) * 100) : 0
    return (
      <div
        className="flex flex-col gap-2 rounded-item border bg-card p-3"
        role="status"
        aria-live="polite"
      >
        <Progress value={percent} aria-label="Bulk import progress" />
        <div className="flex min-w-0 items-center justify-between gap-3 text-xs text-muted-foreground">
          <span className="min-w-0 truncate" title={progress.fileName ?? undefined}>
            {progress.fileName ? `Importing ${progress.fileName}` : 'Starting…'}
          </span>
          <div className="flex shrink-0 items-center gap-3">
            <span className="tabular-nums">
              {progress.current} of {progress.total} ({percent}%)
            </span>
            <Button variant="outline" size="sm" onClick={onCancel}>
              Cancel
            </Button>
          </div>
        </div>
      </div>
    )
  }

  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-item border bg-card px-3 py-2">
      <p className="text-sm text-muted-foreground">
        <span className="font-semibold tabular-nums text-foreground">{validCount}</span> ready
        {skippedCount > 0 && <span className="tabular-nums"> · {skippedCount} skipped</span>}
        {categoryCount > 0 && (
          <span>
            {' '}
            · {categoryCount} categor{categoryCount === 1 ? 'y' : 'ies'} applied
          </span>
        )}
      </p>
      <Button size="sm" onClick={onIngest} disabled={!canIngest}>
        {phase === 'scanning' ? (
          <Loader2Icon className="animate-spin" data-icon="inline-start" />
        ) : (
          <UploadIcon data-icon="inline-start" />
        )}
        {validCount > 0 ? `Ingest ${validCount}` : 'Ingest'}
      </Button>
    </div>
  )
}

function describeIngest(
  mode: BulkMode | null,
  count: number,
  categoryCount: number,
  trashSources: boolean
): string {
  const categories =
    categoryCount > 0
      ? ` and assigns ${categoryCount} categor${categoryCount === 1 ? 'y' : 'ies'}`
      : ''
  const after =
    mode === 'temp'
      ? 'Deletes the temp folder when done.'
      : mode === 'folder' && trashSources
        ? 'Moves imported files to trash.'
        : 'Keeps source files.'
  return `Imports ${count} ${count === 1 ? 'image' : 'images'}${categories}. ${after}`
}

function mergeRows(current: BulkIngestScanRow[], added: BulkIngestScanRow[]): BulkIngestScanRow[] {
  const known = new Set(current.map((row) => row.filePath))
  return [...current, ...added.filter((row) => !known.has(row.filePath))]
}

function discardTempFolder(folder: BulkIngestFolder | null): void {
  if (!folder || folder.external) return
  void window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath }).catch(() => {
    // The OS temp directory is reclaimed eventually; nothing else to do here.
  })
}

async function openFolder(folder: BulkIngestFolder): Promise<void> {
  try {
    await window.naivault.openBulkIngestFolder({ folderPath: folder.folderPath })
  } catch (openError) {
    // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
    toast.error(errorMessage(openError as CaughtError))
  }
}
