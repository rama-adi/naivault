import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { isAbsolute, relative, resolve } from 'node:path'
import { nativeImage } from 'electron'
import { createNaiVaultError } from '../../../shared/errors'
import { NativeVaultBackend } from '../backend'
import type { NativeStoreWorkerClient } from '../backend/native-store-worker-client'
import type { MainDependencies, SessionView } from '../../composition'
import { FaultEngine } from './fault-engine'
import { FaultInjectingVaultBackend } from './fault-injecting-backend'
import { FaultInjectingWorkerClient } from './fault-injecting-worker'
import { ScriptedDialogs } from './scripted-dialogs'
import { E2E_HARNESS_GLOBAL, type NaiVaultE2eHarnessControl } from './types'

export interface E2eHarnessEnvironment {
  /** Every vault and dialog path must resolve inside this directory. */
  sandboxRoot: string
}

/**
 * Builds the main-process dependencies for an e2e run: the live native backend
 * and store worker, wrapped by the fault engine, plus scripted dialogs and
 * inert shell/clipboard fakes. Installs the Playwright control surface on
 * `globalThis`. Only the composition root calls this, and only after the
 * test-mode guard in `isE2eHarnessEnabled` passed.
 */
export function createE2eHarnessDependencies(environment: E2eHarnessEnvironment): MainDependencies {
  const sandboxRoot = resolve(environment.sandboxRoot)
  if (!isInside(resolve(tmpdir()), sandboxRoot)) {
    throw new Error(`E2E harness sandbox must live in the OS temp directory: ${sandboxRoot}`)
  }
  const assertInSandbox = (filePath: string): void => {
    if (!isInside(sandboxRoot, resolve(filePath))) {
      throw createNaiVaultError(
        'invalid_vault',
        `E2E harness refused a path outside its sandbox: ${filePath}`
      )
    }
  }

  // One entry per backend the app created: each open vault has its own
  // backend and worker, so a crash can target one vault and spare the rest.
  const vaultEngines: VaultEngine[] = []
  let sessions: SessionView | null = null
  // `worker.*` crash rules kill the worker making the call; `backend.*` ones
  // kill the active vault's worker.
  const engine = new FaultEngine({
    crashWorker: () => {
      void workerFor()?.terminate()
    }
  })
  const createLocalBackend = (): FaultInjectingVaultBackend => {
    const tracked: VaultEngine = { worker: null, vaultPath: null }
    vaultEngines.push(tracked)
    const nativeBackend = new NativeVaultBackend({
      createWorkerClient: (onFailure) => {
        const worker = new FaultInjectingWorkerClient(engine, (error) => {
          if (tracked.worker === worker) tracked.worker = null
          onFailure(error)
        })
        tracked.worker = worker
        return worker
      }
    })
    return new FaultInjectingVaultBackend(nativeBackend, engine, (vaultPath) => {
      assertInSandbox(vaultPath)
      tracked.vaultPath = resolve(vaultPath)
    })
  }
  /** The worker of the given vault, else the active vault's, else the newest vault's. */
  const workerFor = (vaultPath?: string): NativeStoreWorkerClient | null => {
    const target = vaultPath ?? sessions?.getSession()?.vaultPath
    const candidates = vaultEngines.filter((tracked) => tracked.worker && tracked.vaultPath)
    const match = target
      ? candidates.findLast((tracked) => tracked.vaultPath === resolve(target))
      : candidates.at(-1)
    return match?.worker ?? null
  }
  const dialogs = new ScriptedDialogs(assertInSandbox)
  const openedPaths: string[] = []
  const trashedPaths: string[] = []
  let clipboardWrites = 0

  const control: NaiVaultE2eHarnessControl = {
    sandboxRoot,
    inject: (rule) => engine.inject(rule),
    clear: () => engine.clear(),
    release: (ruleId) => engine.release(ruleId),
    parkedCalls: () => engine.parkedCalls(),
    crashWorker: async (selector) => {
      const worker = workerFor(selector?.vaultPath)
      if (!worker) return false
      await worker.terminate()
      return true
    },
    calls: (targetPrefix) => engine.calls(targetPrefix),
    resetCalls: () => engine.resetCalls(),
    queueDialog: (result) => dialogs.enqueue(result),
    dialogCalls: () => dialogs.calls(),
    openedPaths: () => [...openedPaths],
    trashedPaths: () => [...trashedPaths],
    clipboardWrites: () => clipboardWrites
  }
  globalThis[E2E_HARNESS_GLOBAL] = control

  return {
    createLocalBackend,
    bindSessions: (view) => {
      sessions = view
    },
    nativeApis: {
      dialog: dialogs.dialog,
      nativeImage,
      clipboard: {
        writeImage: () => {
          clipboardWrites += 1
        }
      },
      shell: {
        openPath: async (path) => {
          openedPaths.push(path)
          return ''
        },
        // Deletes instead of trashing so runs leave nothing in the user's Trash,
        // and only ever inside the sandbox.
        trashItem: async (path) => {
          if (!isInside(sandboxRoot, resolve(path))) {
            throw new Error(`E2E harness refused to trash a path outside its sandbox: ${path}`)
          }
          await rm(path, { recursive: true, force: true })
          trashedPaths.push(path)
        }
      }
    }
  }
}

interface VaultEngine {
  worker: NativeStoreWorkerClient | null
  /** Set when the backend opens or creates a vault; the LAN scanner never does. */
  vaultPath: string | null
}

function isInside(root: string, candidate: string): boolean {
  const offset = relative(root, candidate)
  return Boolean(offset) && !offset.startsWith('..') && !isAbsolute(offset)
}
