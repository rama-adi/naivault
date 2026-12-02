import {
  ChevronRightIcon,
  FolderOpenIcon,
  NetworkIcon,
  PlusIcon,
  type LucideIcon
} from 'lucide-react'
import { useState } from 'react'
import { toast } from 'sonner'
import type { VaultSession } from '../../../../shared'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import { vaultKey } from '../../lib/vault-identity'
import { useOpenVaults } from '../../routes/session'
import { openNetworkVaultsDialog } from '../../stores/network-vaults-dialog'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '../ui/dialog'
import { CreateVaultDialog } from './create-vault-dialog'
import { OpenVaultDialog } from './open-vault-dialog'
import { RecentVaultPasswordDialog } from './recent-vault-password-dialog'
import { RecentVaultsList, type RecentVaultOpenState } from './recent-vaults-list'
import { useRecentVaultOpener } from './use-recent-vault-opener'

interface OpenRequest {
  open: boolean
  vaultPath?: string
  error?: string | null
}

/**
 * Opens another vault from inside the shell: an existing file, a new one, a network vault, or
 * a recent one. Nothing here leaves the shell, so its pages and the warm NovelAI webviews stay
 * mounted; the new vault becomes the active one.
 */
export function AddVaultDialog({
  open,
  onOpenChange,
  onUnlockHosted
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  /** A recent vault turned out to be a locked hosted vault that is already open. */
  onUnlockHosted: (session: VaultSession) => void
}): React.JSX.Element {
  const { sessions, switchVault } = useOpenVaults()
  const [openRequest, setOpenRequest] = useState<OpenRequest>({ open: false })
  const [createOpen, setCreateOpen] = useState(false)
  const recent = useRecentVaultOpener(
    () => onOpenChange(false),
    (vaultPath, message) => {
      onOpenChange(false)
      setOpenRequest({ open: true, vaultPath, error: message })
    },
    () => onOpenChange(false)
  )

  const openSessionAt = (vaultPath: string): VaultSession | undefined => {
    const key = vaultKey({ vaultPath, source: 'local' })
    return sessions.find((session) => session.source !== 'remote' && vaultKey(session) === key)
  }
  const openStateOf = (vaultPath: string): RecentVaultOpenState => {
    const session = openSessionAt(vaultPath)
    if (!session) return null
    return session.locked ? 'locked' : 'open'
  }

  const choose = (next: () => void): void => {
    onOpenChange(false)
    next()
  }

  async function selectRecent(vaultPath: string): Promise<void> {
    const session = openSessionAt(vaultPath)
    if (session?.locked) {
      choose(() => onUnlockHosted(session))
      return
    }
    if (session) {
      onOpenChange(false)
      try {
        await switchVault(session.id)
      } catch (caught) {
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        toast.error(errorMessage(caught as CaughtError))
      }
      return
    }
    await recent.select(vaultPath)
  }

  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent className="sm:max-w-md [&>*]:min-w-0">
          <DialogHeader>
            <DialogTitle>Add a vault</DialogTitle>
            <DialogDescription>
              Open another vault alongside the ones already open. Switch between them from the vault
              card in the sidebar.
            </DialogDescription>
          </DialogHeader>
          <ul className="flex flex-col gap-1.5">
            <AddVaultOption
              icon={FolderOpenIcon}
              title="Open existing vault"
              description="Unlock a `.nvlhd` vault file from disk."
              disabled={recent.pendingVaultPath !== null}
              onSelect={() => choose(() => setOpenRequest({ open: true }))}
            />
            <AddVaultOption
              icon={PlusIcon}
              title="Create new vault"
              description="Set a vault path and choose the lock mode."
              disabled={recent.pendingVaultPath !== null}
              onSelect={() => choose(() => setCreateOpen(true))}
            />
            <AddVaultOption
              icon={NetworkIcon}
              title="Network vaults"
              description="Browse vaults shared by other NaiVault apps."
              disabled={recent.pendingVaultPath !== null}
              onSelect={() => choose(() => openNetworkVaultsDialog())}
            />
          </ul>
          <RecentVaultsList
            className="pt-1"
            onSelect={selectRecent}
            pendingVaultPath={recent.pendingVaultPath}
            openStateOf={openStateOf}
          />
        </DialogContent>
      </Dialog>
      <OpenVaultDialog
        open={openRequest.open}
        onOpenChange={(next) => setOpenRequest((current) => ({ ...current, open: next }))}
        initialVaultPath={openRequest.vaultPath}
        initialError={openRequest.error ?? null}
      />
      <CreateVaultDialog open={createOpen} onOpenChange={setCreateOpen} />
      <RecentVaultPasswordDialog
        open={recent.passwordRequest.open}
        vaultPath={recent.passwordRequest.vaultPath}
        onOpenChange={recent.setPasswordRequestOpen}
      />
    </>
  )
}

function AddVaultOption({
  icon: Icon,
  title,
  description,
  disabled,
  onSelect
}: {
  icon: LucideIcon
  title: string
  description: string
  disabled: boolean
  onSelect: () => void
}): React.JSX.Element {
  return (
    <li>
      <button
        type="button"
        disabled={disabled}
        onClick={onSelect}
        className="group flex w-full items-center gap-3 rounded-item border bg-card px-3 py-2.5 text-left transition-[background-color,border-color] duration-200 ease-soft hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/60 disabled:cursor-not-allowed disabled:opacity-70"
      >
        <span className="flex size-8 shrink-0 items-center justify-center rounded-item bg-muted text-foreground">
          <Icon aria-hidden className="size-4" />
        </span>
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="text-sm font-medium">{title}</span>
          <span className="text-xs text-muted-foreground">{description}</span>
        </span>
        <ChevronRightIcon
          aria-hidden
          className="size-4 shrink-0 text-muted-foreground transition-transform duration-200 ease-soft group-hover:translate-x-0.5"
        />
      </button>
    </li>
  )
}
