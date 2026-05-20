import {
  CheckCircle2Icon,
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
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '../../components/ui/card'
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
    <section className="flex min-w-0 max-w-full flex-col gap-5">
      <div className="flex min-w-0 items-center gap-3">
        <span
          aria-hidden
          className="flex size-12 shrink-0 items-center justify-center rounded-xl bg-primary/10 text-primary"
        >
          <UploadIcon className="size-6" />
        </span>
        <div className="min-w-0 flex-1">
          <h1 className="truncate text-xl font-semibold">Bulk Ingest</h1>
          <p className="truncate text-sm text-muted-foreground">
            Import many NovelAI PNGs at once into the active vault.
          </p>
        </div>
      </div>
      <Card className="min-w-0 max-w-full">
        <CardHeader className="min-w-0">
          <CardTitle className="min-w-0 break-words">How it works</CardTitle>
          <CardDescription className="min-w-0 break-words">
            NaiVault creates a temporary folder, you fill it (drop or copy), and we import only
            files with valid NovelAI metadata.
          </CardDescription>
        </CardHeader>
        <CardContent className="min-w-0">
          <ol className="ml-6 list-outside list-decimal space-y-2 break-words pl-2 text-sm text-muted-foreground">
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
      setUrl(null)
      return
    }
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
