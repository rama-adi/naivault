import {
  AlertCircleIcon,
  CheckCircle2Icon,
  ClipboardCopyIcon,
  FolderOpenIcon,
  ImagePlusIcon,
  Loader2Icon,
  RefreshCwIcon,
  RotateCcwIcon,
  UploadIcon,
  XCircleIcon
} from 'lucide-react'
import { DragEvent, useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import type { BulkIngestFolder, BulkIngestScanRow, ImportPreview } from '../../../shared'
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
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../components/ui/card'
import { Checkbox } from '../components/ui/checkbox'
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
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../components/ui/empty'
import { Progress } from '../components/ui/progress'
import { ScrollArea } from '../components/ui/scroll-area'
import { Separator } from '../components/ui/separator'
import { Skeleton } from '../components/ui/skeleton'
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow
} from '../components/ui/table'
import { ToggleGroup, ToggleGroupItem } from '../components/ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { cn } from '../lib/utils'
import { errorMessage } from '../lib/session-utils'
import { useVaultSession } from './session'
import { invalidateTagsCache } from '../stores/tags-cache'

type BulkPhase = 'intro' | 'preparing' | 'ready' | 'scanning' | 'ingesting' | 'folder_error'

interface ProgressState {
  current: number
  total: number
  fileName: string | null
}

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
      setFolderError(errorMessage(error))
      setPhase('folder_error')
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
    if (!folder) return
    setPhase('scanning')
    try {
      const response = await window.naivault.scanBulkIngestFolder({ folderPath: folder.folderPath })
      setRows(response.rows)
      setExcludedPaths(new Set())
      setPhase('ready')
      toast.success(`Scanned ${response.rows.length} supported image file(s).`)
    } catch (error) {
      toast.error(errorMessage(error))
      setPhase('ready')
    }
  }, [folder])

  const resetFolder = useCallback(async (): Promise<void> => {
    if (!folder) return
    try {
      await window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath })
      setFolder(null)
      setRows([])
      setExcludedPaths(new Set())
      await createFolder()
      toast.success('Temp folder reset.')
    } catch (error) {
      toast.error(errorMessage(error))
    }
  }, [createFolder, folder])

  const selectSingleImage = useCallback(async (): Promise<void> => {
    if (!session) return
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
      toast.error(errorMessage(error))
    } finally {
      setSingleBusy(false)
    }
  }, [session])

  const importSingleImage = useCallback(async (): Promise<void> => {
    if (!session || !singlePreview?.canImport) return
    setSingleBusy(true)
    try {
      await window.naivault.importImageFile({
        sessionId: session.id,
        filePath: singlePreview.filePath
      })
      setSingleDialogOpen(false)
      setSinglePreview(null)
      toast.success('Imported image and refreshed vault data.')
      await reloadCategories()
      invalidateTagsCache()
    } catch (error) {
      toast.error(errorMessage(error))
    } finally {
      setSingleBusy(false)
    }
  }, [reloadCategories, session, singlePreview])

  const ingestBulk = useCallback(async (): Promise<void> => {
    if (!session || validRows.length === 0) return
    const controller = new AbortController()
    abortRef.current = controller
    setPhase('ingesting')
    setProgress({ current: 0, total: validRows.length, fileName: null })

    let imported = 0
    try {
      for (const row of validRows) {
        if (controller.signal.aborted) break
        setProgress({ current: imported, total: validRows.length, fileName: row.relativePath })
        const response = await window.naivault.importImageFile({
          sessionId: session.id,
          filePath: row.filePath
        })
        await Promise.all(
          selectedCategories.map((category) =>
            window.naivault.assignCategory({
              sessionId: session.id,
              imageId: response.imageId,
              categoryId: category.id
            })
          )
        )
        imported += 1
        setProgress({ current: imported, total: validRows.length, fileName: row.relativePath })
      }

      if (controller.signal.aborted) {
        toast.warning(`Cancelled after ${imported} image(s).`)
      } else {
        toast.success(`Imported ${imported} image(s).`)
      }
      setRows([])
      setExcludedPaths(new Set())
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
      toast.error(errorMessage(error))
      setPhase('ready')
    } finally {
      abortRef.current = null
    }
  }, [createFolder, folder, reloadCategories, selectedCategories, session, validRows])

  const cancelIngest = useCallback((): void => {
    abortRef.current?.abort()
  }, [])

  const toggleCategory = useCallback((categoryIds: string[]): void => {
    setSelectedCategoryIds(new Set(categoryIds))
  }, [])

  const handleDrop = useCallback(
    async (event: DragEvent<HTMLDivElement>): Promise<void> => {
      event.preventDefault()
      setDragActive(false)
      if (!folder) return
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
        toast.error(errorMessage(error))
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
    <section className="flex min-h-[calc(100svh-6rem)] min-w-0 max-w-full flex-col gap-4 overflow-hidden">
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
            disabled={singleBusy || !session}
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
                disabled={!folder}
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
        <>
          <Card className="min-w-0 max-w-full overflow-hidden">
            <CardHeader>
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-3">
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <CardTitle>Categories</CardTitle>
                  <Badge variant="secondary">
                    {selectedCategoryIds.size}/{categories.length} selected
                  </Badge>
                </div>
                <div className="flex shrink-0 items-center gap-1">
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      setSelectedCategoryIds(new Set(categories.map((category) => category.id)))
                    }
                    disabled={categories.length === 0}
                  >
                    Select all
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => setSelectedCategoryIds(new Set())}
                    disabled={selectedCategoryIds.size === 0}
                  >
                    Clear all
                  </Button>
                </div>
              </div>
              <CardDescription>
                Selected categories are assigned to every imported bulk image.
              </CardDescription>
            </CardHeader>
            <CardContent className="min-w-0">
              {categories.length === 0 ? (
                <Badge variant="secondary">No categories yet</Badge>
              ) : (
                <ToggleGroup
                  type="multiple"
                  variant="outline"
                  size="sm"
                  value={[...selectedCategoryIds]}
                  onValueChange={toggleCategory}
                  className="flex min-w-0 flex-wrap justify-start gap-1"
                  aria-label="Assign categories to imported images"
                >
                  {categories.map((category) => (
                    <ToggleGroupItem
                      key={category.id}
                      value={category.id}
                      aria-label={category.title}
                      className="max-w-full min-w-0"
                    >
                      <span className="min-w-0 truncate">{category.title}</span>
                    </ToggleGroupItem>
                  ))}
                </ToggleGroup>
              )}
            </CardContent>
          </Card>

          <Card className="min-h-0 min-w-0 max-w-full flex-1 overflow-hidden">
            <CardHeader>
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-3">
                <div className="min-w-0 flex-1">
                  <CardTitle>Temporary Folder</CardTitle>
                  <CardDescription className="flex min-w-0 items-center gap-2">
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
                              className="size-6"
                              onClick={copyUploadPath}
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
                </div>
                <div className="flex shrink-0 flex-wrap items-center justify-end gap-2">
                  <Button
                    variant="outline"
                    onClick={() => void scanFolder()}
                    disabled={!folder || phase === 'scanning' || phase === 'ingesting'}
                  >
                    {phase === 'scanning' ? (
                      <Loader2Icon className="animate-spin" data-icon="inline-start" />
                    ) : (
                      <RefreshCwIcon data-icon="inline-start" />
                    )}
                    Scan
                  </Button>
                  <Button
                    onClick={() => setConfirmIngestOpen(true)}
                    disabled={validRows.length === 0 || phase === 'ingesting' || !session}
                  >
                    <UploadIcon data-icon="inline-start" />
                    Ingest valid
                  </Button>
                  <Button
                    variant="outline"
                    onClick={() => setConfirmResetOpen(true)}
                    disabled={!folder || phase === 'ingesting'}
                  >
                    <RotateCcwIcon data-icon="inline-start" />
                    Reset folder
                  </Button>
                </div>
              </div>
            </CardHeader>
            <CardContent className="flex min-h-0 min-w-0 flex-col gap-3">
              {phase === 'ingesting' && (
                <div className="flex flex-col gap-2">
                  <Progress
                    value={progress.total ? (progress.current / progress.total) * 100 : 0}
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
        </>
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
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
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

function BulkIntroScreen({
  busy,
  onStart,
  onImportPng
}: {
  busy: boolean
  onStart: () => void
  onImportPng: () => void
}): React.JSX.Element {
  return (
    <section className="flex w-full min-w-0 max-w-full flex-col gap-5 overflow-hidden">
      <div className="flex min-w-0 items-center gap-3">
        <span
          aria-hidden
          className="flex size-12 items-center justify-center rounded-xl bg-primary/10 text-primary"
        >
          <UploadIcon className="size-6" />
        </span>
        <div className="min-w-0">
          <h1 className="truncate text-xl font-semibold">Bulk Ingest</h1>
          <p className="text-sm text-muted-foreground">
            Import many NovelAI PNGs at once into the active vault.
          </p>
        </div>
      </div>
      <Card className="min-w-0 max-w-full overflow-hidden">
        <CardHeader>
          <CardTitle>How it works</CardTitle>
          <CardDescription>
            NaiVault creates a temporary folder, you fill it (drop or copy), and we import only
            files with valid NovelAI metadata.
          </CardDescription>
        </CardHeader>
        <CardContent>
          <ol className="ml-5 list-decimal space-y-2 text-sm text-muted-foreground">
            <li>Start Bulk Ingest to create a fresh temporary folder.</li>
            <li>Drag PNGs in or copy them into the opened upload directory.</li>
            <li>Scan, optionally assign categories, and ingest the valid rows.</li>
            <li>The temp folder is removed automatically after import.</li>
          </ol>
        </CardContent>
      </Card>
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <Button variant="ghost" onClick={onImportPng} disabled={busy}>
          {busy ? (
            <Loader2Icon className="animate-spin" data-icon="inline-start" />
          ) : (
            <ImagePlusIcon data-icon="inline-start" />
          )}
          Import PNG
        </Button>
        <Button onClick={onStart} disabled={busy}>
          <UploadIcon data-icon="inline-start" />
          Start Bulk Ingest
        </Button>
      </div>
    </section>
  )
}

function BulkRows({
  rows,
  excludedPaths,
  onToggleRow
}: {
  rows: BulkIngestScanRow[]
  excludedPaths: Set<string>
  onToggleRow: (row: BulkIngestScanRow, excluded: boolean) => void
}): React.JSX.Element {
  return (
    <ScrollArea className="h-[min(58svh,620px)] w-full min-w-0 max-w-full rounded-lg border">
      <div className="max-w-full overflow-x-auto">
        <Table className="min-w-[44rem] table-fixed">
          <TableHeader>
            <TableRow>
              <TableHead className="w-12">Import</TableHead>
              <TableHead className="w-[18rem]">Image</TableHead>
              <TableHead className="w-40">Status</TableHead>
              <TableHead>Prompt preview</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {rows.map((row) => {
              const excluded = excludedPaths.has(row.filePath)
              const importable = row.canImport && !excluded
              return (
                <TableRow key={row.filePath} data-state={importable ? 'selected' : undefined}>
                  <TableCell>
                    {row.canImport ? (
                      <Checkbox
                        checked={importable}
                        onCheckedChange={(value) => onToggleRow(row, !value)}
                        aria-label={`Import ${row.relativePath}`}
                      />
                    ) : (
                      <Checkbox
                        checked={false}
                        disabled
                        aria-label={`${row.relativePath} has invalid metadata`}
                      />
                    )}
                  </TableCell>
                  <TableCell className="min-w-0">
                    <div className="flex min-w-0 items-center gap-3">
                      <PreviewThumb preview={row} />
                      <div className="min-w-0">
                        <p className="truncate font-medium" title={row.relativePath}>
                          {row.relativePath}
                        </p>
                        <p className="text-xs text-muted-foreground">
                          {row.width && row.height ? `${row.width} x ${row.height}` : row.mimeType}
                        </p>
                      </div>
                    </div>
                  </TableCell>
                  <TableCell>
                    <StatusBadge preview={row} />
                  </TableCell>
                  <TableCell className="min-w-0">
                    <Tooltip>
                      <TooltipTrigger asChild>
                        <p className="truncate text-muted-foreground">
                          {row.metadata?.prompt ?? row.error ?? 'No prompt preview'}
                        </p>
                      </TooltipTrigger>
                      {row.metadata?.prompt && (
                        <TooltipContent className="max-w-md whitespace-pre-wrap">
                          {row.metadata.prompt}
                        </TooltipContent>
                      )}
                    </Tooltip>
                  </TableCell>
                </TableRow>
              )
            })}
          </TableBody>
        </Table>
      </div>
    </ScrollArea>
  )
}

function ImportPreviewDialog({
  open,
  preview,
  busy,
  onOpenChange,
  onImport
}: {
  open: boolean
  preview: ImportPreview | null
  busy: boolean
  onOpenChange: (open: boolean) => void
  onImport: () => void
}): React.JSX.Element {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>Import Preview</DialogTitle>
          <DialogDescription>
            {preview?.fileName ?? 'Select a PNG image to preview NovelAI metadata.'}
          </DialogDescription>
        </DialogHeader>
        {preview && (
          <div className="grid gap-4 sm:grid-cols-[180px_1fr]">
            <PreviewThumb preview={preview} large />
            <div className="min-w-0">
              <StatusBadge preview={preview} />
              <Separator className="my-3" />
              {preview.canImport && preview.metadata ? (
                <MetadataPreview preview={preview} />
              ) : (
                <p className="text-sm text-muted-foreground">{preview.error}</p>
              )}
            </div>
          </div>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Close
          </Button>
          <Button onClick={onImport} disabled={!preview?.canImport || busy}>
            {busy ? (
              <Loader2Icon className="animate-spin" data-icon="inline-start" />
            ) : (
              <UploadIcon data-icon="inline-start" />
            )}
            Save to vault
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function MetadataPreview({ preview }: { preview: ImportPreview }): React.JSX.Element {
  const metadata = preview.metadata
  const rows = [
    ['Prompt', metadata?.prompt],
    ['Negative prompt', metadata?.negativePrompt ?? metadata?.uc],
    ['Seed', metadata?.seed],
    ['Steps', metadata?.steps],
    [
      'Size',
      metadata?.width && metadata.height
        ? `${metadata.width} x ${metadata.height}`
        : `${preview.width} x ${preview.height}`
    ],
    ['Sampler', metadata?.sampler],
    ['CFG scale', metadata?.cfgScale ?? metadata?.scale]
  ].filter(([, value]) => value !== undefined && value !== null && value !== '')

  return (
    <dl className="grid grid-cols-[8rem_1fr] gap-2 text-sm">
      {rows.map(([label, value]) => (
        <div key={label} className="contents">
          <dt className="text-muted-foreground">{label}</dt>
          <dd className="min-w-0 select-text truncate">{String(value)}</dd>
        </div>
      ))}
    </dl>
  )
}

function StatusBadge({
  preview
}: {
  preview: Pick<ImportPreview, 'canImport' | 'error'>
}): React.JSX.Element {
  if (preview.canImport) {
    return (
      <Badge variant="secondary">
        <CheckCircle2Icon data-icon="inline-start" />
        Metadata ready
      </Badge>
    )
  }
  return (
    <Badge variant="destructive">
      <XCircleIcon data-icon="inline-start" />
      Missing metadata
    </Badge>
  )
}

function PreviewThumb({
  preview,
  large = false
}: {
  preview: Pick<ImportPreview, 'thumbnail' | 'mimeType' | 'fileName' | 'canImport'>
  large?: boolean
}): React.JSX.Element {
  const src =
    preview.thumbnail && preview.mimeType ? dataUrl(preview.thumbnail, preview.mimeType) : null
  return (
    <div
      className={cn(
        'flex shrink-0 items-center justify-center overflow-hidden rounded-lg border bg-muted',
        large ? 'size-44' : 'size-12'
      )}
    >
      {src ? (
        <img src={src} alt={preview.fileName} className="size-full object-cover" />
      ) : (
        <ImagePlusIcon className="text-muted-foreground" />
      )}
    </div>
  )
}

function BulkLoading({
  message = 'Creating temporary upload folder…'
}: {
  message?: string
}): React.JSX.Element {
  return (
    <div className="flex flex-col gap-2" role="status" aria-live="polite">
      <span className="sr-only">{message}</span>
      <Skeleton className="h-10 w-full" />
      <Skeleton className="h-10 w-full" />
      <Skeleton className="h-10 w-full" />
    </div>
  )
}

function BulkEmpty({
  canScan,
  onScan,
  dragActive,
  onDragOver,
  onDragLeave,
  onDrop
}: {
  canScan: boolean
  onScan: () => void
  dragActive: boolean
  onDragOver: (event: DragEvent<HTMLDivElement>) => void
  onDragLeave: (event: DragEvent<HTMLDivElement>) => void
  onDrop: (event: DragEvent<HTMLDivElement>) => void
}): React.JSX.Element {
  return (
    <div
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
      className={cn(
        'flex min-h-80 flex-col items-center justify-center gap-4 rounded-lg border-2 border-dashed bg-background p-6 text-center transition',
        dragActive && 'border-primary bg-primary/5'
      )}
      data-testid="bulk-drop-zone"
    >
      <Empty>
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <UploadIcon />
          </EmptyMedia>
          <EmptyTitle>No scanned images</EmptyTitle>
          <EmptyDescription>
            Drop PNGs here, or put images in the temporary folder and scan for valid NovelAI
            metadata.
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button onClick={onScan} disabled={!canScan}>
            <RefreshCwIcon data-icon="inline-start" />
            Scan folder
          </Button>
        </EmptyContent>
      </Empty>
    </div>
  )
}

function dataUrl(bytes: Uint8Array, mimeType: string): string {
  const CHUNK = 8192
  let binary = ''
  for (let index = 0; index < bytes.length; index += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(index, index + CHUNK))
  }
  return `data:${mimeType};base64,${window.btoa(binary)}`
}
