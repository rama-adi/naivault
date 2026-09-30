import { FolderOpenIcon, Loader2Icon, LockIcon, Trash2Icon } from 'lucide-react'
import { useEffect, useState } from 'react'
import { vaultName } from '../../lib/session-utils'
import { cn } from '../../lib/utils'
import {
  clearRecentVaults,
  loadRecentVaults,
  persistRecentVaults,
  type RecentVault
} from '../../routes/session'
import { usePrivacyMode } from '../../stores/privacy-mode'
import { PrivacyText } from '../privacy-text'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger
} from '../ui/alert-dialog'
import { Badge } from '../ui/badge'
import { Button } from '../ui/button'

/** How a recent vault relates to the vaults open right now. */
export type RecentVaultOpenState = 'open' | 'locked' | null

/**
 * Vaults opened recently on this device, newest first. Entries whose file is gone are
 * dropped once on mount. `openStateOf` marks the ones already open (the shell's add-vault
 * dialog switches to those instead of reopening them).
 */
export function RecentVaultsList({
  onSelect,
  pendingVaultPath,
  openStateOf,
  className
}: {
  onSelect: (vaultPath: string) => void | Promise<void>
  pendingVaultPath: string | null
  openStateOf?: (vaultPath: string) => RecentVaultOpenState
  className?: string
}): React.JSX.Element | null {
  const [recent, setRecent] = useState<RecentVault[]>(() => loadRecentVaults())
  const [privacyMode] = usePrivacyMode()

  useEffect(() => {
    if (recent.length === 0) return
    let cancelled = false
    const vaultPaths = recent.map((entry) => entry.vaultPath)
    window.naivault
      .checkVaultPathsExist({ vaultPaths })
      .then(({ existing }) => {
        if (cancelled) return
        if (existing.length === vaultPaths.length) return
        const existingSet = new Set(existing)
        const next = recent.filter((entry) => existingSet.has(entry.vaultPath))
        persistRecentVaults(next)
        setRecent(next)
      })
      .catch(() => {
        // ignore — keep the current list rather than dropping entries on a transient failure
      })
    return () => {
      cancelled = true
    }
    // Only run once on mount; subsequent changes to `recent` are driven by this effect itself.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  if (recent.length === 0) return null

  const handleClear = (): void => {
    clearRecentVaults()
    setRecent([])
  }

  return (
    <div className={cn('flex min-w-0 flex-col gap-2', className)}>
      <div className="flex items-center justify-between gap-2">
        <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">
          Recent vaults
        </p>
        <AlertDialog>
          <AlertDialogTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={pendingVaultPath !== null}
              className="h-7 px-2 text-xs text-muted-foreground hover:text-foreground"
            >
              <Trash2Icon data-icon="inline-start" />
              Clear
            </Button>
          </AlertDialogTrigger>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>Clear recent vaults?</AlertDialogTitle>
              <AlertDialogDescription>
                This only removes the local shortcut list. Your vault files stay on disk.
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel>Cancel</AlertDialogCancel>
              <AlertDialogAction variant="destructive" onClick={handleClear}>
                Clear
              </AlertDialogAction>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      </div>
      <ul className="flex flex-col gap-1">
        {recent.map((entry) => {
          const pending = pendingVaultPath === entry.vaultPath
          const openState = openStateOf?.(entry.vaultPath) ?? null
          return (
            <li key={entry.vaultPath}>
              <button
                type="button"
                disabled={pendingVaultPath !== null}
                aria-label={privacyMode ? 'Recent vault' : undefined}
                className="flex w-full items-center justify-between gap-3 rounded-md border bg-card px-3 py-2 text-left text-sm transition-[background-color] duration-200 ease-soft hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
                onClick={() => void onSelect(entry.vaultPath)}
              >
                <span className="flex min-w-0 items-center gap-2">
                  {pending ? (
                    <Loader2Icon className="size-4 shrink-0 animate-spin text-muted-foreground" />
                  ) : openState === 'locked' ? (
                    <LockIcon className="size-4 shrink-0 text-muted-foreground" />
                  ) : (
                    <FolderOpenIcon className="size-4 shrink-0 text-muted-foreground" />
                  )}
                  <PrivacyText hidden={privacyMode} className="min-w-0 font-medium">
                    {vaultName(entry.vaultPath)}
                  </PrivacyText>
                  {openState === 'open' && <Badge variant="secondary">Open</Badge>}
                  {openState === 'locked' && <Badge variant="outline">Locked</Badge>}
                </span>
                <PrivacyText
                  hidden={privacyMode}
                  className="hidden min-w-0 text-xs text-muted-foreground sm:inline-block"
                >
                  {entry.vaultPath}
                </PrivacyText>
              </button>
            </li>
          )
        })}
      </ul>
    </div>
  )
}
