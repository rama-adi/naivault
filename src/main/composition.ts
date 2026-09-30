import { NativeVaultBackend, type VaultBackend } from './naivault/backend'
import { defaultNativeApis, type NaiVaultNativeApis } from './naivault/ipc/register'

/**
 * Composition root for the main process: the one place that decides which
 * live dependencies the IPC layer talks to. Everything below receives these
 * through constructor/function parameters, so tests can swap any of them.
 */
export interface MainDependencies {
  backend: VaultBackend
  nativeApis: NaiVaultNativeApis
}

export interface MainRuntime {
  isPackaged: boolean
  env: NodeJS.ProcessEnv
}

export function createLiveDependencies(): MainDependencies {
  return { backend: new NativeVaultBackend(), nativeApis: defaultNativeApis }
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
  if (!isE2eHarnessEnabled(runtime)) return createLiveDependencies()
  const sandboxRoot = runtime.env['NAIVAULT_E2E_SANDBOX']
  if (!sandboxRoot) {
    throw new Error('NAIVAULT_E2E_HARNESS=1 requires NAIVAULT_E2E_SANDBOX to name a temp directory')
  }
  const { createE2eHarnessDependencies } = await import('./naivault/testing/harness')
  return createE2eHarnessDependencies({ sandboxRoot })
}
