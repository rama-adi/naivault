import {
  AlertCircleIcon,
  ClipboardCopyIcon,
  FolderOpenIcon,
  ImagePlusIcon,
  Loader2Icon,
  RefreshCwIcon,
  RotateCcwIcon,
  UploadIcon
} from 'lucide-react'
import { DragEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import type { BulkIngestFolder, BulkIngestScanRow, ImportPreview } from '../../../../shared'
import {
  BulkEmpty,
  BulkIntroScreen,
  BulkLoading,
  BulkRows,
  ImportPreviewDialog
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
import { Badge } from '../../components/ui/badge'
import { Button } from '../../components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../../components/ui/card'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { Progress } from '../../components/ui/progress'
import { Tooltip, TooltipContent, TooltipTrigger } from '../../components/ui/tooltip'
import { SidebarMenu, SidebarMenuButton, SidebarMenuItem } from '../../components/ui/sidebar'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import { refreshGalleryCache } from '../../stores/gallery-cache'
import { invalidateTagsCache } from '../../stores/tags-cache'
import { useVaultSession } from '../session'
import type { BulkPhase, ProgressState } from './types'

export function BulkIngestPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  const [phase, setPhase] = useState<BulkPhase>('intro')
  const [folder, setFolder] = useState<BulkIngestFolder | null>(null)
  const [folderError, setFolderError] = useState<string | null>(null)
  const [rows, setRows] = useState<BulkIngestScanRow[]>([])
  const [excludedPaths, setExcludedPaths] = useState<Set<string>>(() => new Set())
  const [selectedCategoryIds, setSelectedCategoryIds] = useState<Set<string>>(() => new Set())
  const [progress, setProgress] = useState<ProgressState>({
    current: 0,
    total: 0,
    fileName: null
  })
  const [confirmIngestOpen, setConfirmIngestOpen] = useState(false)
  const [confirmResetOpen, setConfirmResetOpen] = useState(false)
  const [singlePreview, setSinglePreview] = useState<ImportPreview | null>(null)
  const [singleDialogOpen, setSingleDialogOpen] = useState(false)
  const [singleBusy, setSingleBusy] = useState(false)
  const [dragActive, setDragActive] = useState(false)
  const abortRef = useRef<AbortController | null>(null)
  const folderRef = useRef<BulkIngestFolder | null>(null)
  const folderOperationRef = useRef(false)
  const resetOperationRef = useRef(false)
  const singleOperationRef = useRef(false)

  useEffect(() => {
    folderRef.current = folder
  }, [folder])

  const validRows = useMemo(
    () => rows.filter((row) => row.canImport && !excludedPaths.has(row.filePath)),
    [excludedPaths, rows]
  )

  const selectedCategories = useMemo(
    () => categories.filter((category) => selectedCategoryIds.has(category.id)),
    [categories, selectedCategoryIds]
  )

  const createFolder = useCallback(async (): Promise<void> => {
    if (folderOperationRef.current) return
    folderOperationRef.current = true
    setPhase('preparing')
    setFolderError(null)
    try {
      const nextFolder = await window.naivault.createBulkIngestFolder()
      setFolder(nextFolder)
      setRows([])
      setExcludedPaths(new Set())
      setPhase('ready')
      await window.naivault.openBulkIngestFolder({ folderPath: nextFolder.folderPath })
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setFolderError(errorMessage(error as CaughtError))
      setPhase('folder_error')
    } finally {
      folderOperationRef.current = false
    }
  }, [])

  useEffect(() => {
    return () => {
      const current = folderRef.current
      if (current) {
        void window.naivault.cleanupBulkIngestFolder({ folderPath: current.folderPath })
      }
    }
  }, [])

  const scanFolder = useCallback(async (): Promise<void> => {
    if (!folder || folderOperationRef.current || phase !== 'ready') return
    folderOperationRef.current = true
    setPhase('scanning')
    try {
      const response = await window.naivault.scanBulkIngestFolder({ folderPath: folder.folderPath })
      setRows(response.rows)
      setExcludedPaths(new Set())
      setPhase('ready')
      toast.success(`Scanned ${response.rows.length} supported image file(s).`)
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(error as CaughtError))
      setPhase('ready')
    } finally {
      folderOperationRef.current = false
    }
  }, [folder, phase])

  const resetFolder = useCallback(async (): Promise<void> => {
    if (!folder || phase !== 'ready' || resetOperationRef.current) return
    resetOperationRef.current = true
    setPhase('preparing')
    try {
      await window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath })
      setFolder(null)
      setRows([])
      setExcludedPaths(new Set())
      await createFolder()
      toast.success('Temp folder reset.')
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(error as CaughtError))
      setPhase('ready')
    } finally {
      resetOperationRef.current = false
    }
  }, [createFolder, folder, phase])

  const selectSingleImage = useCallback(async (): Promise<void> => {
    if (!session || singleOperationRef.current || phase === 'ingesting') return
    singleOperationRef.current = true
    setSingleBusy(true)
    try {
      const selection = await window.naivault.selectImportFile()
      if (!selection.filePath) return
      const preview = await window.naivault.previewImport({
        sessionId: session.id,
        filePath: selection.filePath
      })
      setSinglePreview(preview)
      setSingleDialogOpen(true)
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(error as CaughtError))
    } finally {
      setSingleBusy(false)
      singleOperationRef.current = false
    }
  }, [phase, session])

  const importSingleImage = useCallback(async (): Promise<void> => {
    if (!session || !singlePreview?.canImport || singleOperationRef.current) return
    singleOperationRef.current = true
    setSingleBusy(true)
    try {
      await window.naivault.importImageFile({
        sessionId: session.id,
        filePath: singlePreview.filePath
      })
      setSingleDialogOpen(false)
      setSinglePreview(null)
      toast.success('Imported image and refreshed vault data.')
      await refreshGalleryCache(session.id)
      await reloadCategories()
      invalidateTagsCache()
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(error as CaughtError))
    } finally {
      setSingleBusy(false)
      singleOperationRef.current = false
    }
  }, [reloadCategories, session, singlePreview])

  const ingestBulk = useCallback(async (): Promise<void> => {
    if (!session || validRows.length === 0 || abortRef.current) return
    const controller = new AbortController()
    abortRef.current = controller
    setPhase('ingesting')
    setProgress({ current: 0, total: validRows.length, fileName: null })

    let imported = 0
    try {
      for (const row of validRows) {
        if (controller.signal.aborted) break
        setProgress({ current: imported, total: validRows.length, fileName: row.relativePath })
        try {
          const response = await window.naivault.importImageFile({
            sessionId: session.id,
            filePath: row.filePath
          })
          if (selectedCategories.length > 0) {
            await Promise.all(
              selectedCategories.map((category) =>
                window.naivault.assignCategory({
                  sessionId: session.id,
                  imageId: response.imageId,
                  categoryId: category.id
                })
              )
            )
          }
        } catch (error) {
          // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
          // Name the failing file so users can fix or drop just that row.
          throw new Error(`${row.relativePath}: ${errorMessage(error as CaughtError)}`)
        }
        imported += 1
      }
      setProgress({ current: imported, total: validRows.length, fileName: null })

      if (controller.signal.aborted) {
        toast.warning(`Cancelled after ${imported} image(s).`)
      } else {
        toast.success(`Imported ${imported} image(s).`)
      }
      setRows([])
      setExcludedPaths(new Set())
      await refreshGalleryCache(session.id)
      await reloadCategories()
      invalidateTagsCache()
      if (folder) {
        await window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath })
        setFolder(null)
        await createFolder()
      } else {
        setPhase('ready')
      }
    } catch (error) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      toast.error(errorMessage(error as CaughtError))
      setPhase('ready')
    } finally {
      abortRef.current = null
    }
  }, [createFolder, folder, reloadCategories, selectedCategories, session, validRows])

  const cancelIngest = useCallback((): void => {
    abortRef.current?.abort()
  }, [])

  const toggleSingleCategory = useCallback((categoryId: string): void => {
    setSelectedCategoryIds((current) => {
      const next = new Set(current)
      if (next.has(categoryId)) next.delete(categoryId)
      else next.add(categoryId)
      return next
    })
  }, [])

  const handleDrop = useCallback(
    async (event: DragEvent<HTMLDivElement>): Promise<void> => {
      event.preventDefault()
      setDragActive(false)
      if (!folder) return
      // SAFETY: Electron's bridge exposes the absolute filesystem `path` on dropped File objects.
      const files = Array.from(event.dataTransfer.files) as Array<File & { path?: string }>
      const filePaths = files
        .map((file) => file.path)
        .filter((path): path is string => Boolean(path))
      if (filePaths.length === 0) {
        toast.error('Could not read dropped file paths. Use the temp folder instead.')
        return
      }
      try {
        const result = await window.naivault.dropFilesToBulkIngestFolder({
          folderPath: folder.folderPath,
          filePaths
        })
        toast.success(
          result.skipped > 0
            ? `Copied ${result.copied}, skipped ${result.skipped} unsupported file(s).`
            : `Copied ${result.copied} file(s).`
        )
        await scanFolder()
      } catch (error) {
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        toast.error(errorMessage(error as CaughtError))
      }
    },
    [folder, scanFolder]
  )

  const copyUploadPath = useCallback((): void => {
    if (!folder) return
    void navigator.clipboard.writeText(folder.uploadPath)
    toast.success('Copied upload path to clipboard.')
  }, [folder])

  const toggleRowExclusion = useCallback((row: BulkIngestScanRow, excluded: boolean): void => {
    setExcludedPaths((current) => {
      const next = new Set(current)
      if (excluded) next.add(row.filePath)
      else next.delete(row.filePath)
      return next
    })
  }, [])

  const importDialog = (
    <ImportPreviewDialog
      open={singleDialogOpen}
      preview={singlePreview}
      busy={singleBusy}
      onOpenChange={setSingleDialogOpen}
      onImport={() => void importSingleImage()}
    />
  )

  if (phase === 'intro') {
    return (
      <>
        <BulkIntroScreen
          busy={singleBusy}
          onStart={() => void createFolder()}
          onImportPng={() => void selectSingleImage()}
        />
        {importDialog}
      </>
    )
  }

  return (
    <section className="flex h-full min-h-0 min-w-0 flex-col gap-4 overflow-y-auto md:overflow-hidden">
      <div className="flex min-w-0 flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-xl font-semibold">Bulk Ingest</h1>
          <p className="text-sm text-muted-foreground">
            Drop NovelAI PNG files or browse the temp folder, then ingest a batch.
          </p>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-2">
          <Button
            variant="ghost"
            size="sm"
            onClick={() => void selectSingleImage()}
            disabled={singleBusy || !session || phase === 'ingesting' || phase === 'preparing'}
          >
            {singleBusy ? (
              <Loader2Icon className="animate-spin" data-icon="inline-start" />
            ) : (
              <ImagePlusIcon data-icon="inline-start" />
            )}
            Import PNG
          </Button>
          <Tooltip>
            <TooltipTrigger asChild>
              <Button
                variant="outline"
                size="icon"
                onClick={() =>
                  folder &&
                  void window.naivault.openBulkIngestFolder({ folderPath: folder.folderPath })
                }
                disabled={!folder || phase === 'ingesting' || phase === 'preparing'}
                aria-label="Open temp folder"
              >
                <FolderOpenIcon />
              </Button>
            </TooltipTrigger>
            <TooltipContent>Open temp folder</TooltipContent>
          </Tooltip>
        </div>
      </div>

      {phase === 'folder_error' && (
        <Empty className="min-h-64 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <AlertCircleIcon />
            </EmptyMedia>
            <EmptyTitle>Could not prepare temp folder</EmptyTitle>
            <EmptyDescription>{folderError ?? 'Unknown error.'}</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={() => void createFolder()}>
              <RefreshCwIcon data-icon="inline-start" />
              Retry
            </Button>
          </EmptyContent>
        </Empty>
      )}

      {phase !== 'folder_error' && (
        <div className="grid gap-4 md:min-h-0 md:flex-1 md:grid-cols-[minmax(14rem,18rem)_minmax(0,1fr)]">
          <aside className="flex min-w-0 flex-col gap-3 overflow-hidden rounded-lg border p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="text-sm font-semibold">Categories</span>
                <Badge variant="secondary">
                  {selectedCategoryIds.size}/{categories.length}
                </Badge>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() =>
                    setSelectedCategoryIds(new Set(categories.map((category) => category.id)))
                  }
                  disabled={categories.length === 0 || phase === 'ingesting'}
                >
                  All
                </Button>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setSelectedCategoryIds(new Set())}
                  disabled={selectedCategoryIds.size === 0 || phase === 'ingesting'}
                >
                  Clear
                </Button>
              </div>
            </div>
            <p className="text-xs text-muted-foreground">Assigned to every imported bulk image.</p>
            {categories.length === 0 ? (
              <p className="text-xs text-muted-foreground">No categories yet.</p>
            ) : (
              <div className="max-h-48 overflow-y-auto md:max-h-none md:min-h-0 md:flex-1">
                <SidebarMenu aria-label="Assign categories to imported images">
                  {categories.map((category) => (
                    <SidebarMenuItem key={category.id}>
                      <SidebarMenuButton
                        isActive={selectedCategoryIds.has(category.id)}
                        disabled={phase === 'ingesting'}
                        onClick={() => toggleSingleCategory(category.id)}
                      >
                        <span className="min-w-0 truncate">{category.title}</span>
                      </SidebarMenuButton>
                    </SidebarMenuItem>
                  ))}
                </SidebarMenu>
              </div>
            )}
          </aside>

          <Card className="min-w-0 overflow-hidden">
            <CardHeader>
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                <CardTitle>Temporary Folder</CardTitle>
                <div className="flex shrink-0 items-center gap-1">
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => void scanFolder()}
                        disabled={!folder || phase !== 'ready'}
                        aria-label="Scan folder"
                      >
                        {phase === 'scanning' ? (
                          <Loader2Icon className="animate-spin" data-icon="inline-start" />
                        ) : (
                          <RefreshCwIcon data-icon="inline-start" />
                        )}
                        Scan
                      </Button>
                    </TooltipTrigger>
                    <TooltipContent>Scan temp folder</TooltipContent>
                  </Tooltip>
                  <Button
                    size="sm"
                    onClick={() => setConfirmIngestOpen(true)}
                    disabled={validRows.length === 0 || phase !== 'ready' || !session}
                  >
                    <UploadIcon data-icon="inline-start" />
                    Ingest valid
                  </Button>
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <Button
                        variant="outline"
                        size="icon"
                        onClick={() => setConfirmResetOpen(true)}
                        disabled={!folder || phase !== 'ready'}
                        aria-label="Reset temp folder"
                      >
                        <RotateCcwIcon />
                      </Button>
                    </TooltipTrigger>
                    <TooltipContent>Reset temp folder</TooltipContent>
                  </Tooltip>
                </div>
              </div>
              <CardDescription className="flex min-w-0 items-center gap-1">
                {folder ? (
                  <>
                    <span
                      className="min-w-0 flex-1 select-all truncate font-mono text-xs"
                      title={folder.uploadPath}
                    >
                      {folder.uploadPath}
                    </span>
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <Button
                          size="icon"
                          variant="ghost"
                          className="size-6 shrink-0"
                          onClick={copyUploadPath}
                          disabled={phase !== 'ready'}
                          aria-label="Copy upload path"
                        >
                          <ClipboardCopyIcon className="size-3.5" />
                        </Button>
                      </TooltipTrigger>
                      <TooltipContent>Copy upload path</TooltipContent>
                    </Tooltip>
                  </>
                ) : (
                  <span>Creating temporary upload folder...</span>
                )}
              </CardDescription>
            </CardHeader>
            <CardContent className="flex flex-col gap-3">
              {phase === 'ingesting' && (
                <div className="flex flex-col gap-2" role="status" aria-live="polite">
                  <Progress
                    value={progress.total ? (progress.current / progress.total) * 100 : 0}
                    aria-label="Bulk import progress"
                  />
                  <div className="flex min-w-0 items-center justify-between gap-3 text-xs text-muted-foreground">
                    <span className="min-w-0 truncate" title={progress.fileName ?? undefined}>
                      {progress.fileName
                        ? `Processing: ${progress.fileName}`
                        : 'Preparing import...'}
                    </span>
                    <span className="shrink-0">
                      {progress.current} of {progress.total} (
                      {progress.total ? Math.round((progress.current / progress.total) * 100) : 0}
                      %)
                    </span>
                  </div>
                  <div className="flex justify-end">
                    <Button variant="outline" size="sm" onClick={cancelIngest}>
                      Cancel
                    </Button>
                  </div>
                </div>
              )}
              {phase === 'preparing' && <BulkLoading />}
              {phase !== 'preparing' &&
                phase !== 'ingesting' &&
                (rows.length === 0 ? (
                  phase === 'scanning' ? (
                    <BulkLoading message="Scanning folder..." />
                  ) : (
                    <BulkEmpty
                      canScan={Boolean(folder)}
                      onScan={() => void scanFolder()}
                      dragActive={dragActive}
                      onDragOver={(event) => {
                        event.preventDefault()
                        setDragActive(true)
                      }}
                      onDragLeave={() => setDragActive(false)}
                      onDrop={(event) => void handleDrop(event)}
                    />
                  )
                ) : (
                  <BulkRows
                    rows={rows}
                    excludedPaths={excludedPaths}
                    onToggleRow={toggleRowExclusion}
                  />
                ))}
            </CardContent>
          </Card>
        </div>
      )}

      {importDialog}

      <AlertDialog open={confirmIngestOpen} onOpenChange={setConfirmIngestOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Ingest {validRows.length} image(s)?</AlertDialogTitle>
            <AlertDialogDescription>
              {selectedCategories.length > 0
                ? `Imports ${validRows.length} image(s), assigns ${selectedCategories.length} categor${selectedCategories.length === 1 ? 'y' : 'ies'}, and resets the temp folder.`
                : `Imports ${validRows.length} image(s) and resets the temp folder.`}{' '}
              This cannot be undone.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={phase === 'ingesting'}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              disabled={phase === 'ingesting'}
              onClick={(event) => {
                event.preventDefault()
                setConfirmIngestOpen(false)
                void ingestBulk()
              }}
            >
              Ingest valid
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={confirmResetOpen} onOpenChange={setConfirmResetOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Reset temp folder?</AlertDialogTitle>
            <AlertDialogDescription>
              This deletes all files in the temp folder. Unsaved images will be lost.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              onClick={(event) => {
                event.preventDefault()
                setConfirmResetOpen(false)
                void resetFolder()
              }}
            >
              Reset folder
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}
