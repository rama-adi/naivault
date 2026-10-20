import { Loader2Icon, LockKeyholeIcon } from 'lucide-react'
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from 'react'
import { flushSync } from 'react-dom'
import { errorMessage, type CaughtError } from '../lib/session-utils'
import { useOpenVaults } from '../routes/session'
import {
  APP_PASSCODE_MIN_LENGTH,
  clearAppLock,
  lockApp,
  unlockApp,
  useAppLocked
} from '../stores/app-lock'
import { Button } from './ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle
} from './ui/dialog'
import { Field, FieldDescription, FieldError, FieldGroup, FieldLabel } from './ui/field'
import { Input } from './ui/input'

/**
 * Covers the app while it is locked with a passcode. Everything underneath stays mounted
 * (vaults open, NovelAI warm, downloads saving) but inert, so it can be neither seen nor
 * reached by keyboard.
 */
export function AppLockBoundary({ children }: { children: ReactNode }): React.JSX.Element {
  const locked = useAppLocked()
  return (
    <>
      {/* inert also takes it out of the accessibility tree; aria-hidden here would be undone
          by Radix dialogs restoring what they hid. */}
      <div className="contents" inert={locked}>
        {children}
      </div>
      {locked && <AppLockScreen />}
    </>
  )
}

function AppLockScreen(): React.JSX.Element {
  const screenRef = useRef<HTMLDivElement>(null)

  // App shortcuts listen on window; keys typed outside the lock screen never reach them.
  useEffect(() => {
    const swallow = (event: KeyboardEvent): void => {
      if (!(event.target instanceof Node) || !screenRef.current?.contains(event.target)) {
        event.stopPropagation()
      }
    }
    window.addEventListener('keydown', swallow, true)
    return () => window.removeEventListener('keydown', swallow, true)
  }, [])

  return (
    <div
      ref={screenRef}
      role="dialog"
      aria-modal="true"
      aria-labelledby="app-lock-title"
      // Above dialogs and toasts; keys typed here stop before the window's shortcuts.
      onKeyDown={(event) => event.stopPropagation()}
      className="fixed inset-0 z-[100] flex flex-col bg-sidebar animate-in fade-in-0 duration-200"
    >
      <header aria-hidden className="app-drag-region h-12 shrink-0" />
      <div className="mx-2 mb-2 flex min-h-0 flex-1 items-center justify-center overflow-y-auto rounded-panel border border-sidebar-border/80 bg-background p-6">
        <UnlockForm />
      </div>
    </div>
  )
}

function UnlockForm(): React.JSX.Element {
  const { sessions, closeAllVaults } = useOpenVaults()
  const [passcode, setPasscode] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [forgot, setForgot] = useState(false)
  const input = useRef<HTMLInputElement>(null)

  useEffect(() => {
    // Takes focus from whatever had it, including a NovelAI webview.
    input.current?.focus()
  }, [])

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    if (busy || passcode.length === 0) return
    setBusy(true)
    setError(null)
    const matched = await unlockApp(passcode).catch(() => false)
    if (matched) return
    flushSync(() => {
      setError('That passcode is not right.')
      setBusy(false)
    })
    input.current?.focus()
    input.current?.select()
  }

  async function closeVaultsAndUnlock(): Promise<void> {
    setBusy(true)
    setError(null)
    try {
      await closeAllVaults()
      clearAppLock()
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
      setBusy(false)
    }
  }

  return (
    <section className="flex w-full max-w-sm flex-col items-center gap-6 text-center">
      <span className="flex size-12 items-center justify-center rounded-xl bg-sidebar-accent text-secondary">
        <LockKeyholeIcon className="size-5" aria-hidden />
      </span>
      <div className="flex flex-col gap-1.5">
        <h1 id="app-lock-title" className="font-serif text-2xl font-bold">
          NaiVault is locked
        </h1>
        <p className="text-sm text-muted-foreground">
          Your vaults are still open. Enter the passcode to continue.
        </p>
      </div>
      {forgot ? (
        <div className="flex w-full flex-col gap-3 text-left">
          <p className="text-sm text-muted-foreground">
            Without the passcode, the app can only be unlocked by closing{' '}
            {sessions.length === 1 ? 'the open vault' : `all ${sessions.length} open vaults`}.
            Opening a vault again asks for its own password.
          </p>
          {error && <FieldError>{error}</FieldError>}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" disabled={busy} onClick={() => setForgot(false)}>
              Back
            </Button>
            <Button
              variant="destructive"
              disabled={busy}
              onClick={() => void closeVaultsAndUnlock()}
            >
              {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
              Close vaults and unlock
            </Button>
          </div>
        </div>
      ) : (
        <form
          className="flex w-full flex-col gap-3 text-left"
          onSubmit={handleSubmit}
          aria-busy={busy}
        >
          <Field>
            <FieldLabel htmlFor="app-lock-passcode" className="sr-only">
              Passcode
            </FieldLabel>
            <Input
              ref={input}
              id="app-lock-passcode"
              type="password"
              placeholder="Passcode"
              value={passcode}
              onChange={(event) => setPasscode(event.target.value)}
              autoComplete="off"
              readOnly={busy}
              aria-invalid={error ? true : undefined}
              aria-describedby={error ? 'app-lock-passcode-error' : undefined}
            />
            {error && <FieldError id="app-lock-passcode-error">{error}</FieldError>}
          </Field>
          <Button type="submit" disabled={busy || passcode.length === 0}>
            {busy && <Loader2Icon className="animate-spin" data-icon="inline-start" />}
            Unlock
          </Button>
          <Button
            type="button"
            variant="link"
            size="sm"
            className="self-center text-muted-foreground"
            onClick={() => {
              setError(null)
              setForgot(true)
            }}
          >
            Forgot the passcode?
          </Button>
        </form>
      )}
    </section>
  )
}

/** Sets a temporary passcode and locks the app with it. */
export function AppLockDialog({
  open,
  onOpenChange
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
}): React.JSX.Element {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>Lock the app</DialogTitle>
          <DialogDescription>
            Hides NaiVault behind a temporary passcode. Your vaults stay open and downloads keep
            saving. The passcode is forgotten when the app quits.
          </DialogDescription>
        </DialogHeader>
        {/* Inside the content, so every opening starts empty. */}
        <SetPasscodeForm
          onCancel={() => onOpenChange(false)}
          onLocked={() => onOpenChange(false)}
        />
      </DialogContent>
    </Dialog>
  )
}

function SetPasscodeForm({
  onCancel,
  onLocked
}: {
  onCancel: () => void
  onLocked: () => void
}): React.JSX.Element {
  const [passcode, setPasscode] = useState('')
  const [confirmation, setConfirmation] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)

  async function handleSubmit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault()
    if (busy) return
    if (passcode.length < APP_PASSCODE_MIN_LENGTH) {
      setError(`Use at least ${APP_PASSCODE_MIN_LENGTH} characters.`)
      return
    }
    if (passcode !== confirmation) {
      setError('The passcodes do not match.')
      return
    }
    setBusy(true)
    setError(null)
    try {
      await lockApp(passcode)
      onLocked()
    } catch (caught) {
      // SAFETY: rejections here are Error instances or structured-clone vault-error envelopes; both fit CaughtError.
      setError(errorMessage(caught as CaughtError))
      setBusy(false)
    }
  }

  return (
    <form className="flex flex-col gap-5" onSubmit={handleSubmit} aria-busy={busy}>
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="app-lock-new-passcode">Passcode</FieldLabel>
          <Input
            id="app-lock-new-passcode"
            type="password"
            value={passcode}
            onChange={(event) => setPasscode(event.target.value)}
            autoComplete="new-password"
            autoFocus
            readOnly={busy}
          />
          <FieldDescription>At least {APP_PASSCODE_MIN_LENGTH} characters.</FieldDescription>
        </Field>
        <Field>
          <FieldLabel htmlFor="app-lock-confirm-passcode">Confirm passcode</FieldLabel>
          <Input
            id="app-lock-confirm-passcode"
            type="password"
            value={confirmation}
            onChange={(event) => setConfirmation(event.target.value)}
            autoComplete="new-password"
            readOnly={busy}
            aria-invalid={error ? true : undefined}
          />
        </Field>
        {error && <FieldError>{error}</FieldError>}
      </FieldGroup>
      <DialogFooter>
        <Button type="button" variant="ghost" disabled={busy} onClick={onCancel}>
          Cancel
        </Button>
        <Button type="submit" disabled={busy}>
          <LockKeyholeIcon data-icon="inline-start" />
          Lock app
        </Button>
      </DialogFooter>
    </form>
  )
}
