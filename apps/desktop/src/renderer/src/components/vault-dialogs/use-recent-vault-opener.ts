import { useState } from 'react'
import { errorMessage, isMissingPasswordError, type CaughtError } from '../../lib/session-utils'
import { useVaultSession } from '../../routes/session'

export interface RecentVaultPasswordRequest {
  open: boolean
  vaultPath: string | null
}

export interface RecentVaultOpener {
  /** The recent vault being opened, while its open is in flight. */
  pendingVaultPath: string | null
  /** Opens a recent vault in one click; a password vault asks via {@link passwordRequest}. */
  select: (vaultPath: string) => Promise<void>
  /** Props for the `RecentVaultPasswordDialog` that finishes a password vault's open. */
  passwordRequest: RecentVaultPasswordRequest
  setPasswordRequestOpen: (open: boolean) => void
}

/**
 * One-click reopen of a recent vault. An open vault opens directly; a password vault asks for
 * its password; any other failure goes to `onFailed` (the splash shows it in the Open dialog).
 */
export function useRecentVaultOpener(
  onOpened: () => void,
  onFailed: (vaultPath: string, message: string) => void,
  onPasswordNeeded?: () => void
): RecentVaultOpener {
  const { openVault } = useVaultSession()
  const [pendingVaultPath, setPendingVaultPath] = useState<string | null>(null)
  const [passwordRequest, setPasswordRequest] = useState<RecentVaultPasswordRequest>({
    open: false,
    vaultPath: null
  })

  async function select(vaultPath: string): Promise<void> {
    if (pendingVaultPath) return
    setPendingVaultPath(vaultPath)
    try {
      await openVault({ vaultPath, lockMode: 'open', password: '' })
      onOpened()
    } catch (nextError) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      const failure = nextError as CaughtError
      if (isMissingPasswordError(failure)) {
        onPasswordNeeded?.()
        setPasswordRequest({ open: true, vaultPath })
      } else {
        onFailed(vaultPath, errorMessage(failure))
      }
    } finally {
      setPendingVaultPath(null)
    }
  }

  return {
    pendingVaultPath,
    select,
    passwordRequest,
    setPasswordRequestOpen: (open) => setPasswordRequest((current) => ({ ...current, open }))
  }
}
