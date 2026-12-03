import { create } from 'zustand'

/**
 * A temporary passcode that hides the app's UI without closing any vault. Only a salted
 * PBKDF2 hash is kept, in sessionStorage: a window reload stays locked, quitting the app
 * forgets it.
 */
interface StoredAppLock {
  salt: string
  hash: string
  iterations: number
}

const STORAGE_KEY = 'naivault.app-lock'
const ITERATIONS = 200_000
export const APP_PASSCODE_MIN_LENGTH = 4

const useAppLockStore = create<{ lock: StoredAppLock | null }>(() => ({ lock: readStoredLock() }))

export function useAppLocked(): boolean {
  return useAppLockStore((state) => state.lock !== null)
}

export function getAppLocked(): boolean {
  return useAppLockStore.getState().lock !== null
}

export async function lockApp(passcode: string): Promise<void> {
  if (passcode.length < APP_PASSCODE_MIN_LENGTH) {
    throw new Error(`Use at least ${APP_PASSCODE_MIN_LENGTH} characters.`)
  }
  const salt = crypto.getRandomValues(new Uint8Array(16))
  const lock: StoredAppLock = {
    salt: toBase64(salt),
    hash: await derive(passcode, salt, ITERATIONS),
    iterations: ITERATIONS
  }
  writeStoredLock(lock)
  useAppLockStore.setState({ lock })
}

/** Resolves whether the passcode matched; a match unlocks the app. */
export async function unlockApp(passcode: string): Promise<boolean> {
  const { lock } = useAppLockStore.getState()
  if (!lock) return true
  const hash = await derive(passcode, fromBase64(lock.salt), lock.iterations)
  if (hash !== lock.hash) return false
  clearAppLock()
  return true
}

/** Drops the lock without the passcode; only after every vault has been closed. */
export function clearAppLock(): void {
  writeStoredLock(null)
  useAppLockStore.setState({ lock: null })
}

async function derive(passcode: string, salt: Uint8Array, iterations: number): Promise<string> {
  const key = await crypto.subtle.importKey(
    'raw',
    new TextEncoder().encode(passcode),
    'PBKDF2',
    false,
    ['deriveBits']
  )
  const bits = await crypto.subtle.deriveBits(
    { name: 'PBKDF2', hash: 'SHA-256', salt: new Uint8Array(salt), iterations },
    key,
    256
  )
  return toBase64(new Uint8Array(bits))
}

function readStoredLock(): StoredAppLock | null {
  try {
    const raw = globalThis.sessionStorage?.getItem(STORAGE_KEY)
    if (!raw) return null
    // SAFETY: JSON.parse output; every field is checked below.
    const parsed = JSON.parse(raw) as Partial<StoredAppLock> | null
    if (
      typeof parsed?.salt === 'string' &&
      typeof parsed.hash === 'string' &&
      typeof parsed.iterations === 'number'
    ) {
      return { salt: parsed.salt, hash: parsed.hash, iterations: parsed.iterations }
    }
  } catch {
    // Unreadable storage means no lock survived; the vaults' own locks still apply.
  }
  return null
}

function writeStoredLock(lock: StoredAppLock | null): void {
  try {
    if (lock) globalThis.sessionStorage?.setItem(STORAGE_KEY, JSON.stringify(lock))
    else globalThis.sessionStorage?.removeItem(STORAGE_KEY)
  } catch {
    // The in-memory lock still holds for this window.
  }
}

function toBase64(bytes: Uint8Array): string {
  return btoa(String.fromCharCode(...bytes))
}

function fromBase64(text: string): Uint8Array {
  return Uint8Array.from(atob(text), (char) => char.charCodeAt(0))
}
