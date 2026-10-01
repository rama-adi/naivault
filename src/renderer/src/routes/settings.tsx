import {
  AlertTriangleIcon,
  ArchiveIcon,
  NetworkIcon,
  PackageIcon,
  TagsIcon,
  type LucideIcon,
  CheckCircle2Icon,
  Loader2Icon,
  LockIcon,
  RefreshCwIcon
} from 'lucide-react'
import { useEffect, useMemo, useState } from 'react'
import { LockConfirmDialog } from '../components/lock-confirm-dialog'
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
import { FieldDescription } from '../components/ui/field'
import { Progress } from '../components/ui/progress'
import {
  errorMessage,
  type CaughtError,
  formatDate,
  lockModeLabel,
  lockVaultDescription
} from '../lib/session-utils'
import { vaultLabel } from '../lib/vault-identity'
import { refreshGalleryCache } from '../stores/gallery-cache'
import { usePrivacyMode } from '../stores/privacy-mode'
import { UiSlot } from '../components/ui-slots'
import {
  SidebarGroup,
  SidebarGroupContent,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem
} from '../components/ui/sidebar'
import { PrivacyText } from '../components/privacy-text'
import { ensureTagsCache, invalidateTagsCache } from '../stores/tags-cache'
import { useVaultSession } from './session'
import { VaultCompressionCard } from './vault-compression-card'
import { ServerAccessCard } from '../components/server-access-card'

type TagRebuildPhase = 'idle' | 'rebuilding' | 'resyncing' | 'done' | 'error'

export function SettingsPage(): React.JSX.Element {
  const { session, sessions, reloadCategories, lockServer } = useVaultSession()
  const otherVaultsOpen = sessions.filter((open) => open.id !== session?.id).length
  const [privacyMode] = usePrivacyMode()
  const [confirmOpen, setConfirmOpen] = useState(false)
  const [phase, setPhase] = useState<TagRebuildPhase>('idle')
  const [progress, setProgress] = useState({ current: 0, total: 0, detail: '' })
  const [error, setError] = useState<string | null>(null)
  const [rebuiltTagCount, setRebuiltTagCount] = useState<number | null>(null)
  const [compressionBusy, setCompressionBusy] = useState(false)
  const canRebuildTags = Boolean(session)
  const tagBusy = phase === 'rebuilding' || phase === 'resyncing'
  const busy = tagBusy || compressionBusy
  const isRemoteSession = session?.source === 'remote'

  useEffect(() => {
    if (!session) return undefined
    return window.naivault.onTagRebuildProgress((event) => {
      if (event.sessionId !== session.id) return
      setPhase('rebuilding')
      setProgress({
        current: event.current,
        total: event.total,
        detail: event.message ?? event.phase
      })
    })
  }, [session])

  const progressPercent = useMemo(() => {
    if (phase === 'done' || phase === 'resyncing') return 100
    if (progress.total <= 0) return 0
    return Math.min(100, (progress.current / progress.total) * 100)
  }, [phase, progress])

  const rebuildTags = async (): Promise<void> => {
    if (!session || busy) return
    setConfirmOpen(false)
    setPhase('rebuilding')
    setProgress({ current: 0, total: 0, detail: 'Preparing tag rebuild' })
    setError(null)
    setRebuiltTagCount(null)

    try {
      const result = await window.naivault.rebuildTags({ sessionId: session.id })
      setPhase('resyncing')
      setProgress((current) => ({ ...current, detail: 'Refreshing vault views' }))
      invalidateTagsCache(session.id)
      await Promise.all([
        ensureTagsCache(session.id, true),
        reloadCategories(),
        refreshGalleryCache(session.id)
      ])
      setRebuiltTagCount(result.rebuiltCount)
      setPhase('done')
      setProgress((current) => ({ ...current, detail: 'Tags and vault views are up to date' }))
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
      setPhase('error')
    }
  }

  const sectionNav = useMemo(
    () => (
      <SettingsSectionNav
        sections={isRemoteSession ? SETTINGS_SECTIONS.slice(0, 1) : SETTINGS_SECTIONS}
      />
    ),
    [isRemoteSession]
  )

  return (
    <section className="mx-auto flex w-full max-w-4xl flex-col gap-4">
      <UiSlot name="detailSidebar" id="settings-sections">
        {sectionNav}
      </UiSlot>
      <p className="text-sm text-muted-foreground">Session and lock state for the active vault.</p>
      <div id="settings-vault" className="grid scroll-mt-4 gap-4 lg:grid-cols-[1fr_18rem]">
        <Card>
          <CardHeader>
            <CardTitle>Vault</CardTitle>
            <CardDescription>Active vault session details.</CardDescription>
          </CardHeader>
          <CardContent>
            <dl className="grid grid-cols-[6.5rem_minmax(0,1fr)] items-baseline gap-x-4 gap-y-3 text-sm">
              <dt className="font-bold">Name</dt>
              <dd className="min-w-0 font-medium">
                <PrivacyText hidden={privacyMode} className="select-text">
                  {session ? vaultLabel(session) : 'No vault'}
                </PrivacyText>
              </dd>
              <dt className="font-bold">Location</dt>
              <dd className="min-w-0 font-mono text-xs">
                {privacyMode ? (
                  <PrivacyText hidden>{session?.vaultPath ?? ''}</PrivacyText>
                ) : (
                  <span className="select-text break-all">
                    {session?.vaultPath ?? 'No active vault'}
                  </span>
                )}
              </dd>
              <dt className="font-bold">Status</dt>
              <dd className="inline-flex items-center gap-1.5 font-medium">
                <span
                  aria-hidden
                  className="size-2 rounded-full bg-secondary shadow-[0_0_0_3px_color-mix(in_srgb,var(--secondary)_22%,transparent)]"
                />
                Unlocked
              </dd>
              <dt className="font-bold">Lock mode</dt>
              <dd>{lockModeLabel(session?.lockMode)}</dd>
              <dt className="font-bold">Opened</dt>
              <dd>{formatDate(session?.openedAt)}</dd>
            </dl>
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Lock Vault</CardTitle>
            <CardDescription>{lockVaultDescription(otherVaultsOpen)}</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            <LockConfirmDialog
              trigger={
                <Button variant="destructive" disabled={busy}>
                  <LockIcon data-icon="inline-start" />
                  Lock Vault
                </Button>
              }
            />
            <FieldDescription>You can also lock from the sidebar at any time.</FieldDescription>
          </CardContent>
        </Card>
      </div>
      {!isRemoteSession && (
        <div id="settings-lan" className="scroll-mt-4">
          <ServerAccessCard session={session} onLock={lockServer} />
        </div>
      )}
      {!isRemoteSession && (
        <div id="settings-compression" className="scroll-mt-4">
          <VaultCompressionCard
            session={session}
            disabled={tagBusy}
            onBusyChange={setCompressionBusy}
          />
        </div>
      )}
      {!isRemoteSession && (
        <Card id="settings-tags" className="scroll-mt-4">
          <CardHeader>
            <CardTitle>Tag index</CardTitle>
            <CardDescription>
              Rebuild tag summaries from every image in this vault. Images and their metadata are
              not changed.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            {error && (
              <Alert variant="destructive">
                <AlertTriangleIcon />
                <AlertTitle>Tag rebuild failed</AlertTitle>
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            {phase === 'done' && (
              <Alert>
                <CheckCircle2Icon />
                <AlertTitle>Tag rebuild complete</AlertTitle>
                <AlertDescription>
                  {rebuiltTagCount === null
                    ? 'The tag index, categories, and gallery are refreshed.'
                    : `${rebuiltTagCount} tag${rebuiltTagCount === 1 ? '' : 's'} rebuilt and all views are refreshed.`}
                </AlertDescription>
              </Alert>
            )}
            {tagBusy && (
              <section
                className="flex flex-col gap-2"
                aria-labelledby="tag-rebuild-progress-title"
                aria-live="polite"
                role="status"
              >
                <div className="flex items-center justify-between gap-3 text-sm">
                  <span id="tag-rebuild-progress-title" className="font-medium">
                    {phase === 'resyncing' ? 'Refreshing views' : 'Rebuilding tags'}
                  </span>
                  {progress.total > 0 && (
                    <span className="tabular-nums text-muted-foreground">
                      {progress.current} of {progress.total}
                    </span>
                  )}
                </div>
                <Progress value={progressPercent} aria-label="Tag rebuild progress" />
                <p className="text-xs text-muted-foreground" aria-live="polite">
                  {progress.detail || 'Working…'}
                </p>
              </section>
            )}
            <div className="flex flex-wrap items-center gap-3">
              <Button
                onClick={() => setConfirmOpen(true)}
                disabled={!canRebuildTags || busy}
                aria-describedby="tag-rebuild-help"
              >
                {tagBusy ? (
                  <Loader2Icon className="animate-spin" data-icon="inline-start" />
                ) : (
                  <RefreshCwIcon data-icon="inline-start" />
                )}
                {tagBusy ? 'Rebuilding tags' : 'Rebuild tags from scratch'}
              </Button>
              <FieldDescription id="tag-rebuild-help">
                This can take a while for large vaults. Do not navigate away or close NaiVault until
                it completes.
              </FieldDescription>
            </div>
          </CardContent>
        </Card>
      )}

      <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Rebuild the tag index from scratch?</AlertDialogTitle>
            <AlertDialogDescription>
              NaiVault will scan every image in this vault and replace its tag summaries. Images,
              categories, and their stored metadata will not be changed.
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>Cancel</AlertDialogCancel>
            <AlertDialogAction
              disabled={!canRebuildTags || busy}
              onClick={() => void rebuildTags()}
            >
              Rebuild tags
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}

const SETTINGS_SECTIONS: Array<{ id: string; label: string; icon: LucideIcon }> = [
  { id: 'settings-vault', label: 'Vault', icon: ArchiveIcon },
  { id: 'settings-lan', label: 'LAN Access', icon: NetworkIcon },
  { id: 'settings-compression', label: 'Compression', icon: PackageIcon },
  { id: 'settings-tags', label: 'Tag index', icon: TagsIcon }
]

/** Section list for the shell's detail sidebar; follows the section scrolled into view. */
function SettingsSectionNav({
  sections
}: {
  sections: typeof SETTINGS_SECTIONS
}): React.JSX.Element {
  const [activeId, setActiveId] = useState(sections[0]?.id ?? '')

  useEffect(() => {
    const targets = sections.flatMap(({ id }) => {
      const element = document.getElementById(id)
      return element ? [element] : []
    })
    if (targets.length === 0 || !('IntersectionObserver' in window)) return undefined
    const observer = new IntersectionObserver(
      (entries) => {
        const visible = entries
          .filter((entry) => entry.isIntersecting)
          .sort((a, b) => a.boundingClientRect.top - b.boundingClientRect.top)
        if (visible[0]) setActiveId(visible[0].target.id)
      },
      { rootMargin: '0px 0px -60% 0px' }
    )
    for (const target of targets) observer.observe(target)
    return () => observer.disconnect()
  }, [sections])

  return (
    <SidebarGroup className="pt-0">
      <SidebarGroupContent>
        <SidebarMenu aria-label="Settings sections">
          {sections.map(({ id, label, icon: Icon }) => (
            <SidebarMenuItem key={id}>
              <SidebarMenuButton
                isActive={activeId === id}
                onClick={() => {
                  setActiveId(id)
                  document
                    .getElementById(id)
                    ?.scrollIntoView({ behavior: 'smooth', block: 'start' })
                }}
              >
                <Icon />
                <span>{label}</span>
              </SidebarMenuButton>
            </SidebarMenuItem>
          ))}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  )
}
