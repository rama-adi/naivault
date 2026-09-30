import { useVirtualizer } from '@tanstack/react-virtual'
import {
  AlertCircleIcon,
  CheckCircle2Icon,
  CheckIcon,
  ChevronRightIcon,
  FolderInputIcon,
  FolderOpenIcon,
  FolderSearchIcon,
  ImagePlusIcon,
  ImagesIcon,
  PlusIcon,
  RefreshCwIcon,
  UploadIcon,
  XCircleIcon,
  XIcon,
  type LucideIcon
} from 'lucide-react'
import { memo, useEffect, useRef, useState, type FormEvent } from 'react'
import type { BulkIngestScanRow, Category, ImportPreview } from '../../../../shared'
import { cn } from '../../lib/utils'
import { Alert, AlertDescription, AlertTitle } from '../../components/ui/alert'
import { Badge } from '../../components/ui/badge'
import { Button } from '../../components/ui/button'
import { Checkbox } from '../../components/ui/checkbox'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { Input } from '../../components/ui/input'
import { Skeleton } from '../../components/ui/skeleton'
import { ToggleGroup, ToggleGroupItem } from '../../components/ui/toggle-group'
import type { BulkMode, IngestOutcome } from './types'

const ROW_HEIGHT = 64

const BULK_MODES: Array<{
  mode: BulkMode
  label: string
  title: string
  description: string
  icon: LucideIcon
}> = [
  {
    mode: 'files',
    label: 'Select images',
    title: 'Select images',
    description: 'Pick one or more PNGs and import exactly those.',
    icon: ImagePlusIcon
  },
  {
    mode: 'temp',
    label: 'Temp folder',
    title: 'Import via temp folder',
    description: 'Drop images into a temporary folder, scan, ingest. The folder is removed after.',
    icon: FolderInputIcon
  },
  {
    mode: 'folder',
    label: 'Scan folder',
    title: 'Scan a folder',
    description: 'Scan one folder (not its subfolders) and optionally trash what was imported.',
    icon: FolderSearchIcon
  }
]

export function BulkModePicker({
  onSelect
}: {
  onSelect: (mode: BulkMode) => void
}): React.JSX.Element {
  return (
    <div className="flex h-full min-h-0 items-start justify-center overflow-y-auto py-6 md:items-center">
      <section className="flex w-full max-w-2xl flex-col gap-5">
        <div className="flex flex-col gap-2">
          <h2 className="text-2xl font-bold text-secondary">Bring images into your vault</h2>
          <p className="text-sm text-muted-foreground">
            Choose how to pick images. Every mode previews NovelAI metadata first and lets you set
            categories before anything is imported.
          </p>
        </div>
        <div className="flex flex-col gap-2">
          {BULK_MODES.map(({ mode, title, description, icon: Icon }, index) => (
            <button
              key={mode}
              type="button"
              onClick={() => onSelect(mode)}
              style={{ animationDelay: `${index * 40}ms` }}
              className="group flex items-center gap-4 rounded-xl border bg-card p-4 text-left transition-[background-color,border-color,transform] duration-200 ease-out animate-in fade-in-0 slide-in-from-bottom-1 fill-mode-both hover:border-ring/60 hover:bg-accent/60 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 active:scale-[0.99]"
            >
              <span className="flex size-10 shrink-0 items-center justify-center rounded-lg bg-muted text-secondary transition-colors group-hover:bg-primary">
                <Icon className="size-5" />
              </span>
              <span className="flex min-w-0 flex-1 flex-col gap-0.5">
                <span className="font-serif text-base font-bold">{title}</span>
                <span className="text-sm text-muted-foreground">{description}</span>
              </span>
              <ChevronRightIcon className="size-5 shrink-0 text-muted-foreground transition-transform duration-200 group-hover:translate-x-0.5" />
            </button>
          ))}
        </div>
      </section>
    </div>
  )
}

/** Segmented switch between the three import modes, shown above the working area. */
export function BulkModeSwitch({
  mode,
  onSelect,
  disabled
}: {
  mode: BulkMode
  onSelect: (mode: BulkMode) => void
  disabled: boolean
}): React.JSX.Element {
  return (
    <ToggleGroup
      type="single"
      value={mode}
      onValueChange={(value) => {
        const next = BULK_MODES.find((entry) => entry.mode === value)
        if (next) onSelect(next.mode)
      }}
      variant="outline"
      size="sm"
      aria-label="Import mode"
      disabled={disabled}
      className="w-fit rounded-item"
    >
      {BULK_MODES.map(({ mode: itemMode, label, icon: Icon }) => (
        <ToggleGroupItem key={itemMode} value={itemMode} aria-label={label}>
          <Icon data-icon="inline-start" />
          {label}
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  )
}

/** Categories to assign and per-mode options, beside the image list. */
export function BulkOptionsPanel({
  mode,
  categories,
  selectedCategoryIds,
  onToggleCategory,
  onClearCategories,
  onCreateCategory,
  trashSources,
  onTrashSourcesChange,
  disabled
}: {
  mode: BulkMode | null
  categories: Category[]
  selectedCategoryIds: Set<string>
  onToggleCategory: (categoryId: string) => void
  onClearCategories: () => void
  onCreateCategory: (title: string) => Promise<void>
  trashSources: boolean
  onTrashSourcesChange: (value: boolean) => void
  disabled: boolean
}): React.JSX.Element {
  const [draft, setDraft] = useState('')
  const [creating, setCreating] = useState(false)

  const submit = async (event: FormEvent<HTMLFormElement>): Promise<void> => {
    event.preventDefault()
    const title = draft.trim()
    if (!title || creating) return
    setCreating(true)
    try {
      await onCreateCategory(title)
      setDraft('')
    } finally {
      setCreating(false)
    }
  }

  return (
    <aside
      aria-label="Import options"
      className="flex min-h-0 flex-col gap-4 overflow-y-auto rounded-xl border bg-card p-3"
    >
      <section className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-sm">Assign categories</h3>
          {selectedCategoryIds.size > 0 && (
            <button
              type="button"
              onClick={onClearCategories}
              disabled={disabled}
              className="rounded-md px-1.5 text-xs text-muted-foreground transition-colors hover:text-foreground"
            >
              Clear
            </button>
          )}
        </div>
        <p className="text-xs text-muted-foreground">Applied to every image in this import.</p>
        <div
          role="group"
          aria-label="Assign categories to imported images"
          className="flex flex-col gap-0.5"
        >
          {categories.map((category) => {
            const selected = selectedCategoryIds.has(category.id)
            return (
              <button
                key={category.id}
                type="button"
                aria-pressed={selected}
                disabled={disabled}
                onClick={() => onToggleCategory(category.id)}
                className={cn(
                  'flex min-w-0 items-center gap-2 rounded-item px-2 py-1.5 text-left text-sm font-semibold transition-colors duration-150 ease-soft hover:bg-muted disabled:opacity-50',
                  selected && 'bg-muted text-secondary'
                )}
              >
                <span
                  aria-hidden
                  className={cn(
                    'flex size-4 shrink-0 items-center justify-center rounded-[5px] border border-input transition-colors duration-150',
                    selected && 'border-secondary bg-secondary text-secondary-foreground'
                  )}
                >
                  {selected && <CheckIcon className="size-3 animate-in zoom-in-50" />}
                </span>
                <span className="min-w-0 truncate">{category.title}</span>
              </button>
            )
          })}
        </div>
        <form onSubmit={(event) => void submit(event)} className="flex items-center gap-1">
          <Input
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
            placeholder="New category"
            aria-label="New category"
            disabled={disabled || creating}
            className="h-8 text-sm"
          />
          <Button
            type="submit"
            size="icon-sm"
            variant="ghost"
            disabled={disabled || creating || draft.trim().length === 0}
            aria-label="Create category"
          >
            <PlusIcon />
          </Button>
        </form>
      </section>

      {mode === 'folder' && (
        <section className="flex flex-col gap-2 border-t pt-3 animate-in fade-in-0 duration-200">
          <h3 className="text-sm">After import</h3>
          <label className="flex cursor-pointer items-start gap-2 rounded-item p-1.5 text-sm transition-colors hover:bg-muted">
            <Checkbox
              checked={trashSources}
              disabled={disabled}
              onCheckedChange={(value) => onTrashSourcesChange(value === true)}
              className="mt-0.5"
              aria-label="Move imported files to the trash"
            />
            <span className="flex flex-col gap-0.5">
              <span className="font-semibold">Move imported files to the trash</span>
              <span className="text-xs text-muted-foreground">
                Only files that imported successfully. Recoverable from the trash.
              </span>
            </span>
          </label>
        </section>
      )}
    </aside>
  )
}

export function IngestOutcomeBanner({
  outcome,
  mode
}: {
  outcome: IngestOutcome
  mode: BulkMode
}): React.JSX.Element {
  const parts = [`Imported ${outcome.imported} image(s)`]
  if (outcome.failed > 0) parts.push(`${outcome.failed} failed and stayed in the list`)
  if (outcome.cancelled) parts.push('cancelled before the end')
  if (outcome.assignFailed) {
    parts.push(`${outcome.assignFailed} imported without all their categories`)
  }
  if (outcome.trashed !== undefined) parts.push(`${outcome.trashed} source file(s) moved to trash`)
  if (outcome.trashFailed) {
    parts.push(`${outcome.trashFailed} source file(s) could not be moved to trash`)
  }
  if (outcome.folderRemoved) parts.push('temp folder removed')
  else if (mode === 'temp' && outcome.imported > 0) parts.push('temp folder kept for the rest')
  const failed =
    outcome.failed > 0 ||
    outcome.cancelled ||
    Boolean(outcome.trashFailed) ||
    Boolean(outcome.assignFailed)
  return (
    <Alert
      variant={failed ? 'destructive' : 'default'}
      className="animate-in fade-in-0 slide-in-from-top-1 duration-300"
    >
      {failed ? <AlertCircleIcon /> : <CheckCircle2Icon />}
      <AlertTitle>{failed ? 'Import finished with issues' : 'Import complete'}</AlertTitle>
      <AlertDescription>{parts.join(' · ')}.</AlertDescription>
    </Alert>
  )
}

export function BulkEmptyState({
  mode,
  loading = false,
  error = null,
  folderReady = false,
  completed = false,
  onAddFiles,
  onChooseFolder,
  onScan,
  onOpenFolder,
  onStartBatch
}: {
  mode: BulkMode
  loading?: boolean
  error?: string | null
  folderReady?: boolean
  completed?: boolean
  onAddFiles?: () => void
  onChooseFolder?: () => void
  onScan?: () => void
  onOpenFolder?: () => void
  onStartBatch?: () => void
}): React.JSX.Element {
  if (loading) {
    return (
      <div className="flex flex-col gap-2 rounded-item border p-3" role="status" aria-live="polite">
        <span className="sr-only">{mode === 'temp' ? 'Preparing folder' : 'Reading images'}</span>
        {Array.from({ length: 4 }).map((_, index) => (
          <Skeleton key={index} className="h-12 w-full" />
        ))}
      </div>
    )
  }

  const content = emptyContent(mode, { error, folderReady, completed })
  return (
    <Empty className="min-h-72 flex-1 rounded-item border border-dashed">
      <EmptyHeader>
        <EmptyMedia variant="icon">{content.icon}</EmptyMedia>
        <EmptyTitle>{content.title}</EmptyTitle>
        <EmptyDescription>{content.description}</EmptyDescription>
      </EmptyHeader>
      <EmptyContent className="flex-row flex-wrap justify-center">
        {mode === 'files' && (
          <Button onClick={onAddFiles}>
            <ImagePlusIcon data-icon="inline-start" />
            Select images
          </Button>
        )}
        {mode === 'folder' && (
          <Button onClick={folderReady ? onScan : onChooseFolder}>
            {folderReady ? (
              <RefreshCwIcon data-icon="inline-start" />
            ) : (
              <FolderSearchIcon data-icon="inline-start" />
            )}
            {folderReady ? 'Scan again' : 'Choose folder'}
          </Button>
        )}
        {mode === 'temp' && completed && (
          <Button onClick={onStartBatch}>
            <FolderInputIcon data-icon="inline-start" />
            Start another batch
          </Button>
        )}
        {mode === 'temp' && !completed && (
          <>
            <Button onClick={folderReady ? onScan : onStartBatch}>
              <RefreshCwIcon data-icon="inline-start" />
              {folderReady ? 'Scan folder' : 'Retry'}
            </Button>
            {folderReady && (
              <Button variant="outline" onClick={onOpenFolder}>
                <FolderOpenIcon data-icon="inline-start" />
                Open folder
              </Button>
            )}
          </>
        )}
      </EmptyContent>
    </Empty>
  )
}

interface EmptyStateCopy {
  icon: React.JSX.Element
  title: string
  description: string
}

function emptyContent(
  mode: BulkMode,
  state: { error: string | null; folderReady: boolean; completed: boolean }
): EmptyStateCopy {
  if (state.error) {
    return { icon: <AlertCircleIcon />, title: 'Something went wrong', description: state.error }
  }
  if (mode === 'files') {
    return {
      icon: <ImagesIcon />,
      title: 'No images selected',
      description: 'Select PNG images with NovelAI metadata. You can add more before ingesting.'
    }
  }
  if (mode === 'folder') {
    return state.folderReady
      ? {
          icon: <FolderSearchIcon />,
          title: 'No images in this folder',
          description: 'Only images directly inside the folder are scanned, not subfolders.'
        }
      : {
          icon: <FolderSearchIcon />,
          title: 'Choose a folder',
          description: 'Images directly inside it are scanned. Subfolders are left alone.'
        }
  }
  if (state.completed) {
    return {
      icon: <CheckCircle2Icon />,
      title: 'Batch imported',
      description: 'Everything was ingested and the temp folder was removed.'
    }
  }
  return {
    icon: <UploadIcon />,
    title: 'Drop images here',
    description:
      'Drag PNGs onto this area, or copy them into the temp folder and scan. Subfolders are included.'
  }
}

const BulkRow = memo(function BulkRow({
  row,
  excluded,
  error,
  removable,
  disabled,
  onToggleRow,
  onRemoveRow,
  offset
}: {
  row: BulkIngestScanRow
  excluded: boolean
  error?: string
  removable: boolean
  disabled: boolean
  onToggleRow: (row: BulkIngestScanRow, excluded: boolean) => void
  onRemoveRow: (row: BulkIngestScanRow) => void
  /** Virtual row position; a number keeps memo effective where a style object would not. */
  offset: number
}): React.JSX.Element {
  const importable = row.canImport && !excluded
  const detail = error ?? row.metadata?.prompt ?? row.error ?? 'No prompt preview'
  return (
    <div
      role="row"
      style={{ height: ROW_HEIGHT, transform: `translateY(${offset}px)` }}
      data-state={importable ? 'selected' : undefined}
      className={cn(
        'absolute left-0 top-0 flex w-full items-center gap-3 border-b px-3 transition-colors duration-150 last:border-b-0 hover:bg-muted/50',
        !importable && 'opacity-60'
      )}
    >
      <Checkbox
        checked={importable}
        disabled={!row.canImport || disabled}
        onCheckedChange={(value) => onToggleRow(row, !value)}
        aria-label={
          row.canImport ? `Import ${row.relativePath}` : `${row.relativePath} has invalid metadata`
        }
      />
      <PreviewThumb preview={row} />
      <div className="min-w-0 w-56 shrink-0">
        <p className="truncate text-sm font-semibold" title={row.relativePath}>
          {row.relativePath}
        </p>
        <p className="text-xs text-muted-foreground">
          {row.width && row.height ? `${row.width} × ${row.height}` : row.mimeType}
        </p>
      </div>
      <StatusBadge preview={row} failed={Boolean(error)} />
      <p
        className={cn(
          'min-w-0 flex-1 truncate text-sm',
          error ? 'text-destructive' : 'text-muted-foreground'
        )}
        title={detail}
      >
        {detail}
      </p>
      {removable && (
        <Button
          variant="ghost"
          size="icon-xs"
          onClick={() => onRemoveRow(row)}
          disabled={disabled}
          aria-label={`Remove ${row.relativePath}`}
        >
          <XIcon />
        </Button>
      )}
    </div>
  )
})

/** Virtualized so a folder of thousands only renders (and decodes thumbnails for) visible rows. */
export function BulkRowList({
  rows,
  excludedPaths,
  rowErrors,
  removable,
  disabled,
  onToggleRow,
  onRemoveRow
}: {
  rows: BulkIngestScanRow[]
  excludedPaths: Set<string>
  rowErrors: Map<string, string>
  removable: boolean
  disabled: boolean
  onToggleRow: (row: BulkIngestScanRow, excluded: boolean) => void
  onRemoveRow: (row: BulkIngestScanRow) => void
}): React.JSX.Element {
  const parentRef = useRef<HTMLDivElement | null>(null)
  // eslint-disable-next-line react-hooks/incompatible-library -- TanStack Virtual returns imperative instance methods that React Compiler cannot memoize.
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 6,
    initialRect: { width: 800, height: 480 }
  })

  return (
    <div
      ref={parentRef}
      role="grid"
      aria-label="Images to import"
      aria-rowcount={rows.length}
      className="min-h-0 flex-1 overflow-y-auto rounded-item border"
    >
      <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map((virtualRow) => {
          const row = rows[virtualRow.index]
          if (!row) return null
          return (
            <BulkRow
              key={row.filePath}
              row={row}
              excluded={excludedPaths.has(row.filePath)}
              error={rowErrors.get(row.filePath)}
              removable={removable}
              disabled={disabled}
              onToggleRow={onToggleRow}
              onRemoveRow={onRemoveRow}
              offset={virtualRow.start}
            />
          )
        })}
      </div>
    </div>
  )
}

function StatusBadge({
  preview,
  failed = false
}: {
  preview: Pick<ImportPreview, 'canImport' | 'error'>
  failed?: boolean
}): React.JSX.Element {
  if (failed) {
    return (
      <Badge variant="destructive" className="shrink-0">
        <AlertCircleIcon data-icon="inline-start" />
        Import failed
      </Badge>
    )
  }
  if (preview.canImport) {
    return (
      <Badge variant="secondary" className="shrink-0">
        <CheckCircle2Icon data-icon="inline-start" />
        Metadata ready
      </Badge>
    )
  }
  return (
    <Badge variant="destructive" className="shrink-0">
      <XCircleIcon data-icon="inline-start" />
      Missing metadata
    </Badge>
  )
}

function PreviewThumb({
  preview
}: {
  preview: Pick<ImportPreview, 'thumbnail' | 'mimeType' | 'fileName'>
}): React.JSX.Element {
  const src = useObjectUrl(preview.thumbnail, preview.mimeType)
  return (
    <div className="flex size-11 shrink-0 items-center justify-center overflow-hidden rounded-md border bg-muted">
      {src ? (
        <img
          src={src}
          alt=""
          decoding="async"
          className="size-full object-cover animate-in fade-in-0 duration-300"
        />
      ) : (
        <ImagePlusIcon className="size-4 text-muted-foreground" />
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
