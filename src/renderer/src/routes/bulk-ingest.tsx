/* eslint-disable react-hooks/set-state-in-effect */
import {
  CheckCircle2Icon,
  FolderOpenIcon,
  ImagePlusIcon,
  Loader2Icon,
  RefreshCwIcon,
  Trash2Icon,
  UploadIcon,
  XCircleIcon
} from 'lucide-react'
import { useCallback, useEffect, useMemo, useState } from 'react'
import type { BulkIngestFolder, BulkIngestScanRow, ImportPreview } from '../../../shared'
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
import { Tooltip, TooltipContent, TooltipTrigger } from '../components/ui/tooltip'
import { errorMessage } from '../lib/session-utils'
import { cn } from '../lib/utils'
import { useVaultSession } from './session'

type BulkStatus = 'idle' | 'creating' | 'ready' | 'scanning' | 'ingesting' | 'error'

export function BulkIngestPage(): React.JSX.Element {
  const { session, categories, reloadCategories } = useVaultSession()
  const [folder, setFolder] = useState<BulkIngestFolder | null>(null)
  const [rows, setRows] = useState<BulkIngestScanRow[]>([])
  const [selectedCategoryIds, setSelectedCategoryIds] = useState<Set<string>>(() => new Set())
  const [status, setStatus] = useState<BulkStatus>('idle')
  const [message, setMessage] = useState<string | null>(null)
  const [progress, setProgress] = useState({ current: 0, total: 0 })
  const [singlePreview, setSinglePreview] = useState<ImportPreview | null>(null)
  const [singleDialogOpen, setSingleDialogOpen] = useState(false)
  const [singleBusy, setSingleBusy] = useState(false)

  const validRows = useMemo(() => rows.filter((row) => row.canImport), [rows])
  const selectedCategories = useMemo(
    () => categories.filter((category) => selectedCategoryIds.has(category.id)),
    [categories, selectedCategoryIds]
  )

  const createFolder = useCallback(async (): Promise<void> => {
    setStatus('creating')
    setMessage(null)
    try {
      const nextFolder = await window.naivault.createBulkIngestFolder()
      setFolder(nextFolder)
      setRows([])
      setStatus('ready')
      await window.naivault.openBulkIngestFolder({ folderPath: nextFolder.folderPath })
    } catch (error) {
      setStatus('error')
      setMessage(errorMessage(error))
    }
  }, [])

  useEffect(() => {
    void createFolder()
  }, [createFolder])

  useEffect(() => {
    return () => {
      if (folder) {
        void window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath })
      }
    }
  }, [folder])

  const scanFolder = useCallback(async (): Promise<void> => {
    if (!folder) return
    setStatus('scanning')
    setMessage(null)
    try {
      const response = await window.naivault.scanBulkIngestFolder({ folderPath: folder.folderPath })
      setRows(response.rows)
      setStatus('ready')
      setMessage(`Scanned ${response.rows.length} supported image file(s).`)
    } catch (error) {
      setStatus('error')
      setMessage(errorMessage(error))
    }
  }, [folder])

  const cleanupFolder = useCallback(async (): Promise<void> => {
    if (!folder) return
    try {
      await window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath })
      setFolder(null)
      setRows([])
      setSelectedCategoryIds(new Set())
      setMessage('Temporary bulk folder cleaned up.')
      await createFolder()
    } catch (error) {
      setStatus('error')
      setMessage(errorMessage(error))
    }
  }, [createFolder, folder])

  const selectSingleImage = useCallback(async (): Promise<void> => {
    if (!session) return
    setSingleBusy(true)
    setMessage(null)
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
      setMessage(errorMessage(error))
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
      setMessage('Imported image and refreshed vault data.')
      await reloadCategories()
    } catch (error) {
      setMessage(errorMessage(error))
    } finally {
      setSingleBusy(false)
    }
  }, [reloadCategories, session, singlePreview])

  const ingestBulk = useCallback(async (): Promise<void> => {
    if (!session || validRows.length === 0) return
    setStatus('ingesting')
    setMessage(null)
    setProgress({ current: 0, total: validRows.length })

    let imported = 0
    try {
      for (const row of validRows) {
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
        setProgress({ current: imported, total: validRows.length })
      }
      setMessage(`Imported ${imported} image(s).`)
      setRows([])
      await reloadCategories()
      if (folder) {
        await window.naivault.cleanupBulkIngestFolder({ folderPath: folder.folderPath })
        setFolder(null)
        await createFolder()
      } else {
        setStatus('ready')
      }
    } catch (error) {
      setStatus('error')
      setMessage(errorMessage(error))
    }
  }, [createFolder, folder, reloadCategories, selectedCategories, session, validRows])

  const toggleCategory = useCallback((categoryId: string): void => {
    setSelectedCategoryIds((current) => {
      const next = new Set(current)
      if (next.has(categoryId)) next.delete(categoryId)
      else next.add(categoryId)
      return next
    })
  }, [])

  return (
    <section className="flex min-h-[calc(100svh-6rem)] flex-col gap-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h1 className="truncate text-xl font-semibold">Bulk Ingest</h1>
          <p className="text-sm text-muted-foreground">
            Preview NovelAI PNG metadata before importing single files or temp-folder batches.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="outline" onClick={selectSingleImage} disabled={singleBusy || !session}>
            {singleBusy ? (
              <Loader2Icon data-icon="inline-start" />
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

      {message && (
        <div className="rounded-lg border bg-muted/40 px-3 py-2 text-sm text-muted-foreground">
          {message}
        </div>
      )}

      <Card>
        <CardHeader>
          <CardTitle>Categories</CardTitle>
          <CardDescription>
            Selected categories are assigned to every imported bulk image.
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="outline"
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
            {categories.map((category) => (
              <button
                key={category.id}
                type="button"
                className="rounded-4xl focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:outline-none"
                onClick={() => toggleCategory(category.id)}
                aria-pressed={selectedCategoryIds.has(category.id)}
              >
                <Badge variant={selectedCategoryIds.has(category.id) ? 'default' : 'outline'}>
                  {category.title}
                </Badge>
              </button>
            ))}
            {categories.length === 0 && <Badge variant="secondary">No categories yet</Badge>}
          </div>
        </CardContent>
      </Card>

      <Card className="min-h-0 flex-1">
        <CardHeader>
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <CardTitle>Temporary Folder</CardTitle>
              <CardDescription className="break-all">
                {folder?.uploadPath ?? 'Creating temporary upload folder...'}
              </CardDescription>
            </div>
            <div className="flex items-center gap-2">
              <Button
                variant="outline"
                onClick={scanFolder}
                disabled={!folder || status === 'scanning' || status === 'ingesting'}
              >
                {status === 'scanning' ? (
                  <Loader2Icon data-icon="inline-start" />
                ) : (
                  <RefreshCwIcon data-icon="inline-start" />
                )}
                Scan
              </Button>
              <Button
                onClick={ingestBulk}
                disabled={validRows.length === 0 || status === 'ingesting' || !session}
              >
                <UploadIcon data-icon="inline-start" />
                Ingest valid
              </Button>
              <Button
                variant="ghost"
                size="icon"
                onClick={cleanupFolder}
                disabled={!folder}
                aria-label="Clean temp folder"
              >
                <Trash2Icon />
              </Button>
            </div>
          </div>
        </CardHeader>
        <CardContent className="flex min-h-0 flex-col gap-3">
          {status === 'ingesting' && (
            <div className="flex flex-col gap-2">
              <Progress value={progress.total ? (progress.current / progress.total) * 100 : 0} />
              <p className="text-xs text-muted-foreground">
                {progress.current} of {progress.total} valid image(s) imported
              </p>
            </div>
          )}
          {status === 'creating' && <BulkLoading />}
          {status !== 'creating' && rows.length === 0 && (
            <BulkEmpty canScan={Boolean(folder)} onScan={() => void scanFolder()} />
          )}
          {rows.length > 0 && <BulkRows rows={rows} />}
        </CardContent>
      </Card>

      <ImportPreviewDialog
        open={singleDialogOpen}
        preview={singlePreview}
        busy={singleBusy}
        onOpenChange={setSingleDialogOpen}
        onImport={() => void importSingleImage()}
      />
    </section>
  )
}

function BulkRows({ rows }: { rows: BulkIngestScanRow[] }): React.JSX.Element {
  return (
    <ScrollArea className="h-[min(58svh,620px)] rounded-lg border">
      <Table>
        <TableHeader>
          <TableRow>
            <TableHead className="w-10">Valid</TableHead>
            <TableHead>Image</TableHead>
            <TableHead>Status</TableHead>
            <TableHead>Prompt preview</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {rows.map((row) => (
            <TableRow key={row.filePath} data-state={row.canImport ? 'selected' : undefined}>
              <TableCell>
                <Checkbox
                  checked={row.canImport}
                  disabled
                  aria-label={`${row.relativePath} valid metadata`}
                />
              </TableCell>
              <TableCell>
                <div className="flex min-w-56 items-center gap-3">
                  <PreviewThumb preview={row} />
                  <div className="min-w-0">
                    <p className="truncate font-medium">{row.relativePath}</p>
                    <p className="text-xs text-muted-foreground">
                      {row.width && row.height ? `${row.width} x ${row.height}` : row.mimeType}
                    </p>
                  </div>
                </div>
              </TableCell>
              <TableCell>
                <StatusBadge preview={row} />
              </TableCell>
              <TableCell className="max-w-md">
                <p className="truncate text-muted-foreground">
                  {row.metadata?.prompt ?? row.error ?? 'No prompt preview'}
                </p>
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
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
              <Loader2Icon data-icon="inline-start" />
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
          <dd className="min-w-0 truncate">{String(value)}</dd>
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

function BulkLoading(): React.JSX.Element {
  return (
    <div className="flex flex-col gap-2" aria-label="Creating temp folder">
      <Skeleton className="h-10 w-full" />
      <Skeleton className="h-10 w-full" />
      <Skeleton className="h-10 w-full" />
    </div>
  )
}

function BulkEmpty({
  canScan,
  onScan
}: {
  canScan: boolean
  onScan: () => void
}): React.JSX.Element {
  return (
    <Empty className="min-h-80 border">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <UploadIcon />
        </EmptyMedia>
        <EmptyTitle>No scanned images</EmptyTitle>
        <EmptyDescription>
          Put images in the temporary folder, then scan for valid NovelAI PNG metadata.
        </EmptyDescription>
      </EmptyHeader>
      <EmptyContent>
        <Button onClick={onScan} disabled={!canScan}>
          <RefreshCwIcon data-icon="inline-start" />
          Scan folder
        </Button>
      </EmptyContent>
    </Empty>
  )
}

function dataUrl(bytes: Uint8Array, mimeType: string): string {
  let binary = ''
  for (const byte of bytes) binary += String.fromCharCode(byte)
  return `data:${mimeType};base64,${window.btoa(binary)}`
}
