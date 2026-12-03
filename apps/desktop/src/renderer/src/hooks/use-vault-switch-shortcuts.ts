import { useEffect } from 'react'
import { toast } from 'sonner'
import { isEditableKeyboardTarget } from '../lib/keyboard-shortcuts'
import { errorMessage, type CaughtError } from '../lib/session-utils'
import { useOpenVaults } from '../routes/session'

/** Modal surfaces that own the keyboard; a vault switch behind them would be a surprise. */
const MODAL_SELECTOR = '[data-slot="dialog-content"], [data-slot="alert-dialog-content"], webview'

/**
 * ⌘/Ctrl+1…9 switch to the Nth unlocked open vault and ⌘/Ctrl+Shift+[ / ] step through them,
 * from anywhere in the shell. Typing in a field, a modal dialog, and NovelAI webviews (whose
 * keystrokes never reach this window anyway) are left alone.
 */
export function useVaultSwitchShortcuts(): void {
  const { sessions, activeSessionId, switchVault } = useOpenVaults()

  useEffect(() => {
    const unlocked = sessions.filter((session) => !session.locked)
    if (unlocked.length < 2) return undefined

    const handler = (event: KeyboardEvent): void => {
      if (!(event.metaKey || event.ctrlKey) || event.altKey || event.defaultPrevented) return
      if (isEditableKeyboardTarget(event.target)) return
      if (event.target instanceof Element && event.target.closest(MODAL_SELECTOR)) return

      const target = shortcutTarget(event, unlocked, activeSessionId)
      if (target === undefined) return
      event.preventDefault()
      if (target === activeSessionId) return
      switchVault(target).catch((caught) => {
        // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
        toast.error(errorMessage(caught as CaughtError))
      })
    }
    window.addEventListener('keydown', handler)
    return () => window.removeEventListener('keydown', handler)
  }, [sessions, activeSessionId, switchVault])
}

/** The vault a keystroke asks for, or undefined when it is not a vault shortcut. */
function shortcutTarget(
  event: KeyboardEvent,
  unlocked: ReadonlyArray<{ id: string }>,
  activeSessionId: string | null
): string | undefined {
  if (!event.shiftKey) {
    const digit = /^Digit([1-9])$/.exec(event.code)?.[1] ?? /^[1-9]$/.exec(event.key)?.[0]
    if (!digit) return undefined
    // A digit past the last open vault is still ours, so it never falls through to the page.
    return unlocked[Number(digit) - 1]?.id ?? activeSessionId ?? undefined
  }
  const step = event.code === 'BracketLeft' ? -1 : event.code === 'BracketRight' ? 1 : 0
  if (step === 0) return undefined
  const index = unlocked.findIndex((session) => session.id === activeSessionId)
  const next = (Math.max(index, 0) + step + unlocked.length) % unlocked.length
  return unlocked[next]?.id
}
