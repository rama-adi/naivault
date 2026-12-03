import { NativeVaultBackend, type VaultBackend } from './naivault/backend'
import { defaultNativeApis, type NaiVaultNativeApis } from './naivault/ipc/register'
import { createFileServerPortStore } from './naivault/server-port'
import type { VaultSession } from '../shared/types'

/**
 * Composition root for the main process: the one place that decides which
 * live dependencies the IPC layer talks to. Everything below receives these
 * through constructor/function parameters, so tests can swap any of them.
 */
export interface MainDependencies {
  /**
   * Builds the backend for one local vault. Called once per vault opened
   * (plus once for LAN scanning), so every open vault gets its own engine
   * worker and a crash only loses that vault. All of them are served on the
   * app's one server port.
   */
  createLocalBackend: () => VaultBackend
  nativeApis: NaiVaultNativeApis
  /** Lets the e2e harness see which vault is active; production ignores it. */
  bindSessions?: (sessions: SessionView) => void
}

/** What the composition root may learn about open vaults after IPC registration. */
export interface SessionView {
  getSession(): VaultSession | null
}

export interface MainRuntime {
  isPackaged: boolean
  env: NodeJS.ProcessEnv
  /** Where the app keeps its server port between launches. */
  serverPortFile?: string
}

export function createLiveDependencies(serverPortFile?: string): MainDependencies {
  const serverPort = serverPortFile ? createFileServerPortStore(serverPortFile) : undefined
  return {
    createLocalBackend: () => new NativeVaultBackend({ serverPort }),
    nativeApis: defaultNativeApis
  }
}

/**
 * The fault-injecting e2e harness is reachable only from an unpackaged build
 * launched with NODE_ENV=test and an explicit opt-in flag. A packaged app
 * never evaluates the harness module at all.
 */
export function isE2eHarnessEnabled(runtime: MainRuntime): boolean {
  return (
    !runtime.isPackaged &&
    runtime.env['NODE_ENV'] === 'test' &&
    runtime.env['NAIVAULT_E2E_HARNESS'] === '1'
  )
}

export async function createMainDependencies(runtime: MainRuntime): Promise<MainDependencies> {
  if (!isE2eHarnessEnabled(runtime)) return createLiveDependencies(runtime.serverPortFile)
  const sandboxRoot = runtime.env['NAIVAULT_E2E_SANDBOX']
  if (!sandboxRoot) {
    throw new Error('NAIVAULT_E2E_HARNESS=1 requires NAIVAULT_E2E_SANDBOX to name a temp directory')
  }
  const { createE2eHarnessDependencies } = await import('./naivault/testing/harness')
  return createE2eHarnessDependencies({ sandboxRoot })
}
