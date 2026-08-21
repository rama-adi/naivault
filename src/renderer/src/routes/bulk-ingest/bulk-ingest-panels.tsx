import {
  CheckCircle2Icon,
  ChevronRightIcon,
  ImagePlusIcon,
  Loader2Icon,
  RefreshCwIcon,
  UploadIcon,
  XCircleIcon
} from 'lucide-react'
import { memo, useEffect, useState, type DragEvent } from 'react'
import type { BulkIngestScanRow, ImportPreview } from '../../../../shared'
import { cn } from '../../lib/utils'
import { Badge } from '../../components/ui/badge'
import { Button } from '../../components/ui/button'
import { Card, CardDescription, CardTitle } from '../../components/ui/card'
import { Checkbox } from '../../components/ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from '../../components/ui/dialog'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { ScrollArea } from '../../components/ui/scroll-area'
import { Separator } from '../../components/ui/separator'
import { Skeleton } from '../../components/ui/skeleton'
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow
} from '../../components/ui/table'
import { Tooltip, TooltipContent, TooltipTrigger } from '../../components/ui/tooltip'

export function BulkIntroScreen({
  busy,
  onStart,
  onImportPng
}: {
  busy: boolean
  onStart: () => void
  onImportPng: () => void
}): React.JSX.Element {
  return (
    <div className="flex h-full min-h-0 items-start justify-center overflow-y-auto py-6 md:items-center">
      <section className="flex w-full max-w-2xl flex-col gap-6">
        <div className="flex flex-col items-start gap-3">
          <span
            aria-hidden
            className="flex size-14 items-center justify-center rounded-md border border-ring bg-primary text-secondary"
          >
            <UploadIcon className="size-7" />
          </span>
          <h1 className="text-4xl font-bold tracking-normal text-secondary">Bulk Ingest</h1>
          <p className="max-w-xl text-sm text-muted-foreground">
            Import many NovelAI PNGs at once. Drop files into a temporary folder, scan for valid
            metadata, and ingest in one batch.
          </p>
        </div>
        <div className="grid gap-3 md:grid-cols-2">
          <button
            type="button"
            onClick={onStart}
            disabled={busy}
            className="group flex h-full rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
          >
            <Card className="flex w-full flex-row items-center gap-3 p-4 transition hover:bg-accent group-focus-visible:border-ring">
              <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground">
                <UploadIcon className="size-5" />
              </span>
              <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                <CardTitle className="text-base">Start Bulk Ingest</CardTitle>
                <CardDescription>Create a temp folder and import a batch.</CardDescription>
              </div>
              <ChevronRightIcon className="size-5 shrink-0 text-muted-foreground" />
            </Card>
          </button>
          <button
            type="button"
            onClick={onImportPng}
            disabled={busy}
            className="group flex h-full rounded-md text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
          >
            <Card className="flex w-full flex-row items-center gap-3 p-4 transition hover:bg-accent group-focus-visible:border-ring">
              <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground">
                {busy ? (
                  <Loader2Icon className="size-5 animate-spin" />
                ) : (
                  <ImagePlusIcon className="size-5" />
                )}
              </span>
              <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                <CardTitle className="text-base">Import Single PNG</CardTitle>
                <CardDescription>Pick one file and preview before saving.</CardDescription>
              </div>
              <ChevronRightIcon className="size-5 shrink-0 text-muted-foreground" />
            </Card>
          </button>
        </div>
      </section>
    </div>
  )
}

const BulkRow = memo(function BulkRow({
  row,
  excluded,
  onToggleRow
}: {
  row: BulkIngestScanRow
  excluded: boolean
  onToggleRow: (row: BulkIngestScanRow, excluded: boolean) => void
}): React.JSX.Element {
  const importable = row.canImport && !excluded
  return (
    <TableRow data-state={importable ? 'selected' : undefined}>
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
})

export function BulkRows({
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
            {rows.map((row) => (
              <BulkRow
                key={row.filePath}
                row={row}
                excluded={excludedPaths.has(row.filePath)}
                onToggleRow={onToggleRow}
              />
            ))}
          </TableBody>
        </Table>
      </div>
    </ScrollArea>
  )
}

export function ImportPreviewDialog({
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
  const src = useObjectUrl(preview.thumbnail, preview.mimeType)
  return (
    <div
      className={cn(
        'flex shrink-0 items-center justify-center overflow-hidden rounded-lg border bg-muted',
        large ? 'size-44' : 'size-12'
      )}
    >
      {src ? (
        <img
          src={src}
          alt={preview.fileName}
          loading="lazy"
          decoding="async"
          className="size-full object-cover"
        />
      ) : (
        <ImagePlusIcon className="text-muted-foreground" />
      )}
    </div>
  )
}

function useObjectUrl(bytes?: Uint8Array, mimeType?: string): string | null {
  const [url, setUrl] = useState<string | null>(null)
  useEffect(() => {
    if (!bytes || !mimeType) {
      // eslint-disable-next-line react-hooks/set-state-in-effect -- Object URL state mirrors an external Blob URL lifecycle.
      setUrl(null)
      return
    }
    // SAFETY: Uint8Array wraps an ArrayBuffer view, which Blob accepts as a part at runtime.
    const next = URL.createObjectURL(new Blob([bytes as BlobPart], { type: mimeType }))
    setUrl(next)
    return () => URL.revokeObjectURL(next)
  }, [bytes, mimeType])
  return url
}

export function BulkLoading({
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

export function BulkEmpty({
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
