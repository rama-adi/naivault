import {
  AlertCircleIcon,
  CheckCircle2Icon,
  CheckIcon,
  CopyCheckIcon,
  DownloadIcon,
  FileArchiveIcon,
  ImageIcon,
  ImagePlusIcon,
  Loader2Icon,
  ScanSearchIcon,
  Settings2Icon,
  WandSparklesIcon,
  XCircleIcon
} from 'lucide-react'
import { useEffect, useLayoutEffect, useMemo, useState } from 'react'
import { toast } from 'sonner'
import type { NovelAiConfig, NovelAiDownload } from '../../../../shared'
import { useHideDetailSidebar } from '../../components/shell-layout'
import { UiSlot } from '../../components/ui-slots'
import { Button } from '../../components/ui/button'
import { Checkbox } from '../../components/ui/checkbox'
import { Popover, PopoverContent, PopoverTrigger } from '../../components/ui/popover'
import { Progress } from '../../components/ui/progress'
import { ToggleGroup, ToggleGroupItem } from '../../components/ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from '../../components/ui/tooltip'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import { cn } from '../../lib/utils'
import {
  markNovelAiVisited,
  openNovelAiPicker,
  replaceNovelAiDownloads,
  setNovelAiPage,
  setNovelAiTrayOpen,
  useNovelAiDownloads,
  useNovelAiPage,
  useNovelAiUnseenCount
} from '../../stores/novelai'
import { PrivacyText } from '../../components/privacy-text'
import { usePrivacyMode } from '../../stores/privacy-mode'
import { useOpenVaults, useVaultSession } from '../session'

/**
 * NovelAI's image generator and inspector, full width. The page itself only claims the
 * route and the top bar; the warm <webview>s are owned by the shell (NovelAiHost) and
 * shown over it.
 */
export function NovelAiPage(): React.JSX.Element {
  useHideDetailSidebar()
  useLayoutEffect(markNovelAiVisited, [])

  const toolSwitch = useMemo(() => <ToolSwitch />, [])
  const toolbar = useMemo(
    () => (
      <div className="flex items-center gap-1" data-app-shortcuts="ignore">
        <InsertFromVaultButton />
        <DownloadsTray />
        <CaptureSettings />
      </div>
    ),
    []
  )

  return (
    <>
      <UiSlot name="navigationToolbarStart" id="novelai-tool-switch">
        {toolSwitch}
      </UiSlot>
      <UiSlot name="navigationToolbar" id="novelai-toolbar">
        {toolbar}
      </UiSlot>
      <div className="h-full" aria-hidden />
    </>
  )
}

function ToolSwitch(): React.JSX.Element {
  const page = useNovelAiPage()
  return (
    <ToggleGroup
      type="single"
      value={page}
      onValueChange={(value) => {
        if (value === 'image' || value === 'inspect') setNovelAiPage(value)
      }}
      variant="outline"
      size="sm"
      aria-label="NovelAI tool"
      className="h-[34px] overflow-hidden rounded-item [&_[data-slot=toggle-group-item]]:h-[34px]"
      data-app-shortcuts="ignore"
    >
      <ToggleGroupItem value="image" aria-label="Image generation">
        <WandSparklesIcon data-icon="inline-start" />
        Generate
      </ToggleGroupItem>
      <ToggleGroupItem value="inspect" aria-label="Inspect">
        <ScanSearchIcon data-icon="inline-start" />
        Inspect
      </ToggleGroupItem>
    </ToggleGroup>
  )
}

function InsertFromVaultButton(): React.JSX.Element {
  const page = useNovelAiPage()
  const label = page === 'inspect' ? 'Inspect an image from the vault' : 'Insert from vault'
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label={label}
          onClick={() => openNovelAiPicker({ kind: 'insert', page })}
        >
          <ImagePlusIcon />
        </Button>
      </TooltipTrigger>
      <TooltipContent side="bottom">{label}</TooltipContent>
    </Tooltip>
  )
}

function DownloadsTray(): React.JSX.Element {
  const downloads = useNovelAiDownloads()
  const unseen = useNovelAiUnseenCount()
  const { sessions, activeSessionId } = useOpenVaults()
  const [privacyMode] = usePrivacyMode()
  const severalVaultsOpen = sessions.length > 1
  const [open, setOpen] = useState(false)
  const active = downloads.some(isInFlight)
  const hasFinished = downloads.some((download) => !isInFlight(download))

  const handleOpenChange = (next: boolean): void => {
    setOpen(next)
    setNovelAiTrayOpen(next)
  }

  const clearFinished = async (): Promise<void> => {
    try {
      replaceNovelAiDownloads(await window.naivault.clearNovelAiDownloads())
    } catch (clearError) {
      // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
      toast.error(errorMessage(clearError as CaughtError))
    }
  }

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <Tooltip>
        <TooltipTrigger asChild>
          <PopoverTrigger asChild>
            <Button variant="ghost" size="icon-sm" aria-label="Downloads" className="relative">
              {active ? <Loader2Icon className="animate-spin" /> : <DownloadIcon />}
              {unseen > 0 && (
                <span
                  className="absolute -top-0.5 -right-0.5 flex h-4 min-w-4 items-center justify-center rounded-full bg-secondary px-1 text-[10px] font-bold text-secondary-foreground tabular-nums animate-in zoom-in-50 duration-200"
                  aria-label={`${unseen} new`}
                >
                  {unseen}
                </span>
              )}
            </Button>
          </PopoverTrigger>
        </TooltipTrigger>
        <TooltipContent side="bottom">Downloads this session</TooltipContent>
      </Tooltip>
      <PopoverContent align="end" className="w-88 p-0">
        <div className="flex items-center justify-between gap-2 border-b px-3 py-2">
          <p className="font-serif text-sm font-bold">Downloads</p>
          {hasFinished && (
            <Button variant="ghost" size="xs" onClick={() => void clearFinished()}>
              Clear finished
            </Button>
          )}
        </div>
        {downloads.length === 0 ? (
          <p className="px-3 py-6 text-center text-sm text-muted-foreground">
            Images you download from NovelAI are saved straight into this vault.
          </p>
        ) : (
          <ul className="flex max-h-96 flex-col overflow-y-auto py-1" aria-label="Downloads">
            {downloads.map((download) => (
              <DownloadRow
                key={download.id}
                download={download}
                // Name the target vault only when it could be ambiguous.
                showVault={
                  severalVaultsOpen ||
                  (download.sessionId !== undefined && download.sessionId !== activeSessionId)
                }
                privacyMode={privacyMode}
              />
            ))}
          </ul>
        )}
      </PopoverContent>
    </Popover>
  )
}

function DownloadRow({
  download,
  showVault,
  privacyMode
}: {
  download: NovelAiDownload
  showVault: boolean
  privacyMode: boolean
}): React.JSX.Element {
  const KindIcon = download.kind === 'archive' ? FileArchiveIcon : ImageIcon
  const progress = downloadProgress(download)
  const vaultName = showVault ? download.vaultName : undefined
  return (
    <li className="flex items-start gap-2.5 px-3 py-2 animate-in fade-in-0 slide-in-from-top-1 duration-200">
      <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground">
        <KindIcon className="size-4" />
      </span>
      <div className="flex min-w-0 flex-1 flex-col gap-1">
        <div className="flex min-w-0 items-center gap-1.5">
          <p className="min-w-0 flex-1 truncate text-sm font-semibold" title={download.fileName}>
            {download.fileName}
          </p>
          <StateIcon state={download.state} />
        </div>
        {progress !== null && (
          <Progress value={progress} aria-label={`${download.fileName} progress`} className="h-1" />
        )}
        <p
          className={cn(
            'truncate text-xs',
            download.state === 'failed' ? 'text-destructive' : 'text-muted-foreground'
          )}
          title={download.error}
        >
          {describeDownload(download)}
        </p>
        {vaultName && (
          <p className="flex min-w-0 items-center gap-1 text-[11px] text-muted-foreground/80">
            <span className="shrink-0">To</span>
            <PrivacyText hidden={privacyMode} className="min-w-0 font-medium">
              {vaultName}
            </PrivacyText>
          </p>
        )}
      </div>
    </li>
  )
}

function StateIcon({ state }: { state: NovelAiDownload['state'] }): React.JSX.Element | null {
  if (state === 'downloading' || state === 'importing') {
    return <Loader2Icon className="size-3.5 shrink-0 animate-spin text-muted-foreground" />
  }
  if (state === 'imported') return <CheckCircle2Icon className="size-3.5 shrink-0 text-secondary" />
  if (state === 'duplicate') {
    return <CopyCheckIcon className="size-3.5 shrink-0 text-muted-foreground" />
  }
  if (state === 'cancelled')
    return <XCircleIcon className="size-3.5 shrink-0 text-muted-foreground" />
  return <AlertCircleIcon className="size-3.5 shrink-0 text-destructive" />
}

function downloadProgress(download: NovelAiDownload): number | null {
  if (download.state === 'downloading' && download.totalBytes > 0) {
    return (download.receivedBytes / download.totalBytes) * 100
  }
  if (download.state === 'importing' && download.kind === 'archive' && download.found > 0) {
    return ((download.imported + download.duplicates + download.failed) / download.found) * 100
  }
  return null
}

function describeDownload(download: NovelAiDownload): string {
  switch (download.state) {
    case 'downloading':
      return download.totalBytes > 0
        ? `Downloading · ${Math.round((download.receivedBytes / download.totalBytes) * 100)}%`
        : 'Downloading…'
    case 'importing':
      return download.kind === 'archive'
        ? `Importing · ${download.imported + download.duplicates + download.failed} of ${download.found}`
        : 'Saving to vault…'
    case 'imported': {
      if (download.kind === 'image') return 'Saved to vault'
      const parts = [`${download.imported} saved`]
      if (download.duplicates > 0) parts.push(`${download.duplicates} already in vault`)
      if (download.failed > 0) parts.push(`${download.failed} failed`)
      return parts.join(' · ')
    }
    case 'duplicate':
      return download.kind === 'archive'
        ? `All ${download.duplicates} already in vault`
        : 'Already in vault'
    case 'cancelled':
      return 'Cancelled'
    case 'failed':
      return download.error ?? 'Could not be imported'
  }
}

function isInFlight(download: NovelAiDownload): boolean {
  return download.state === 'downloading' || download.state === 'importing'
}

function CaptureSettings(): React.JSX.Element {
  const { session, categories } = useVaultSession()
  const [config, setConfig] = useState<NovelAiConfig | null>(null)
  const [autoCategorize, setAutoCategorize] = useState(false)
  const sessionId = session?.id

  useEffect(() => {
    if (!sessionId) return undefined
    let cancelled = false
    window.naivault
      .getNovelAiConfig(sessionId)
      .then((loaded) => {
        if (cancelled) return
        setConfig(loaded)
        setAutoCategorize(loaded.autoCategoryIds.length > 0)
      })
      .catch(() => undefined)
    return () => {
      cancelled = true
    }
  }, [sessionId])

  const save = async (next: NovelAiConfig): Promise<void> => {
    if (!sessionId) return
    const previous = config
    setConfig(next)
    try {
      setConfig(await window.naivault.setNovelAiConfig({ sessionId, config: next }))
    } catch (saveError) {
      setConfig(previous)
      // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
      toast.error(errorMessage(saveError as CaughtError))
    }
  }

  const selected = new Set(config?.autoCategoryIds ?? [])
  const toggleCategory = (categoryId: string): void => {
    const next = new Set(selected)
    if (next.has(categoryId)) next.delete(categoryId)
    else next.add(categoryId)
    void save({ autoCategoryIds: [...next] })
  }

  return (
    <Popover>
      <Tooltip>
        <TooltipTrigger asChild>
          <PopoverTrigger asChild>
            <Button variant="ghost" size="icon-sm" aria-label="Capture settings">
              <Settings2Icon />
            </Button>
          </PopoverTrigger>
        </TooltipTrigger>
        <TooltipContent side="bottom">Capture settings</TooltipContent>
      </Tooltip>
      <PopoverContent align="end" className="flex w-80 flex-col gap-3 p-3">
        <div className="flex flex-col gap-0.5">
          <p className="font-serif text-sm font-bold">Downloaded images</p>
          <p className="text-xs text-muted-foreground">
            Saved to this vault as they download. Bulk ZIPs are unpacked and duplicates skipped.
          </p>
        </div>
        <label className="flex cursor-pointer items-start gap-2 rounded-item p-1.5 text-sm transition-colors hover:bg-muted">
          <Checkbox
            checked={autoCategorize}
            disabled={!config}
            onCheckedChange={(value) => {
              const enabled = value === true
              setAutoCategorize(enabled)
              if (!enabled) void save({ autoCategoryIds: [] })
            }}
            className="mt-0.5"
            aria-label="Auto-categorize downloads"
          />
          <span className="flex flex-col gap-0.5">
            <span className="font-semibold">Auto-categorize</span>
            <span className="text-xs text-muted-foreground">
              Add every downloaded image to the categories below. Off keeps them uncategorized.
            </span>
          </span>
        </label>
        {autoCategorize && (
          <div
            role="group"
            aria-label="Categories for downloaded images"
            className="flex max-h-56 flex-col gap-0.5 overflow-y-auto animate-in fade-in-0 duration-200"
          >
            {categories.length === 0 && (
              <p className="px-2 py-1 text-xs text-muted-foreground">
                Create a category in Manage Categories first.
              </p>
            )}
            {categories.map((category) => {
              const isSelected = selected.has(category.id)
              return (
                <button
                  key={category.id}
                  type="button"
                  aria-pressed={isSelected}
                  onClick={() => toggleCategory(category.id)}
                  className={cn(
                    'flex min-w-0 items-center gap-2 rounded-item px-2 py-1.5 text-left text-sm font-semibold transition-colors duration-150 ease-soft hover:bg-muted',
                    isSelected && 'bg-muted text-secondary'
                  )}
                >
                  <span
                    aria-hidden
                    className={cn(
                      'flex size-4 shrink-0 items-center justify-center rounded-[5px] border border-input transition-colors',
                      isSelected && 'border-secondary bg-secondary text-secondary-foreground'
                    )}
                  >
                    {isSelected && <CheckIcon className="size-3" />}
                  </span>
                  <span className="min-w-0 truncate">{category.title}</span>
                </button>
              )
            })}
          </div>
        )}
      </PopoverContent>
    </Popover>
  )
}
