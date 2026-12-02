import { Worker } from 'node:worker_threads'
import { nativeModuleCandidates } from '../native-module'
import type {
  NativeCompressionConfig,
  NativePairedDevice,
  NativePairingStatus,
  NativeHostScanResult,
  NativeServerConfig,
  NativeServerInfo,
  NativeServerAccessRule,
  NativeVaultFileInfo
} from './types'

export interface NativeStoreSessionInfo {
  schemaVersion: number
  backcompatTarget: number | null
  needsMigration: boolean
}

export interface NativeStoreWorkerOperations {
  createVault: [string, 'open' | 'password', string | undefined, NativeStoreSessionInfo]
  openVault: [string, string | undefined, NativeStoreSessionInfo]
  close: [void]
  compressionConfig: [NativeCompressionConfig]
  startServer: [NativeServerConfig, NativeServerInfo]
  stopServer: [boolean]
  setServerLan: [boolean, NativeServerInfo]
  serverStatus: [NativeServerInfo]
  updateServerAccess: [string, NativeServerAccessRule[] | undefined, NativeServerInfo]
  pairingStatus: [NativePairingStatus]
  setPairingRequired: [boolean, NativePairingStatus]
  listPairedDevices: [NativePairedDevice[]]
  removePairedDevice: [string, boolean]
  scanLanHosts: [number | undefined, NativeHostScanResult[]]
  inspectVaultFile: [string, NativeVaultFileInfo]
  /** Unlocks a legacy vault for its upgrade (checking the password), then lets go. */
  checkLegacyUnlock: [string, string | undefined, boolean]
}

export type NativeStoreWorkerOperation = keyof NativeStoreWorkerOperations

export type NativeStoreWorkerArgs<Operation extends NativeStoreWorkerOperation> =
  NativeStoreWorkerOperations[Operation] extends [...infer Args, unknown] ? Args : never

export type NativeStoreWorkerResult<Operation extends NativeStoreWorkerOperation> =
  NativeStoreWorkerOperations[Operation] extends [...unknown[], infer Result] ? Result : never

type OperationResult<Operation extends NativeStoreWorkerOperation> =
  NativeStoreWorkerResult<Operation>

type NativeStoreWorkerReply = OperationResult<keyof NativeStoreWorkerOperations>

interface PendingReply {
  resolve: (value: NativeStoreWorkerReply) => void
  reject: (error: Error) => void
}

type Request = { id: number; operation: string; args: unknown[] }
type Response =
  | { id: number; ok: true; value: NativeStoreWorkerReply }
  | { id: number; ok: false; error: { message: string; code?: string } }

export class NativeStoreWorkerError extends Error {
  readonly code?: string

  constructor(message: string, code?: string) {
    super(message)
    this.name = 'NativeStoreWorkerError'
    this.code = code
  }
}

/**
 * Owns the native addon and its active vault handle outside Electron's event loop.
 * The addon is synchronous, so every store operation is an RPC even when the caller
 * only needs a small result. Vault data (reads and writes) goes over the hosted HTTP
 * server; this worker owns the vault lifecycle, maintenance configuration, and the
 * server itself.
 */
export class NativeStoreWorkerClient {
  private worker: Worker | null = null
  private nextId = 1
  private readonly pending = new Map<number, PendingReply>()

  constructor(private readonly onFailure?: (error: Error) => void) {}

  private startWorker(): Worker {
    const worker = new Worker(nativeStoreWorkerSource(), {
      eval: true,
      workerData: { nativeModuleCandidates: nativeModuleCandidates() }
    })
    // The app owns the lifecycle of the worker; an idle backend must not keep tests
    // or an otherwise closed Electron process alive.
    worker.unref()
    worker.on('message', (response: Response) => this.handleResponse(response))
    worker.on('error', (error) => this.handleWorkerFailure(worker, error))
    // The store worker never exits on its own, so any exit of the current one
    // is a failure. A worker terminated before it came online exits with code
    // 0; ignoring that would leave the calls posted to it pending forever.
    worker.on('exit', (code) => {
      this.handleWorkerFailure(worker, new Error(`Native store worker exited with code ${code}`))
    })
    this.worker = worker
    return worker
  }

  /** The running worker thread, started on first use. Protected for the e2e fault client. */
  protected getWorker(): Worker {
    return this.worker ?? this.startWorker()
  }

  call<Operation extends NativeStoreWorkerOperation>(
    operation: Operation,
    ...args: NativeStoreWorkerArgs<Operation>
  ): Promise<OperationResult<Operation>> {
    const id = this.nextId++
    const reply = new Promise<NativeStoreWorkerReply>((resolve, reject) => {
      this.pending.set(id, { resolve, reject })
      this.getWorker().postMessage({ id, operation, args } satisfies Request)
    })
    // SAFETY: the worker handler for `operation` resolves this id with exactly
    // the result type declared for that operation in NativeStoreWorkerOperations;
    // the wider reply union only exists because all operations share one channel.
    return reply as Promise<OperationResult<Operation>>
  }

  /**
   * Stops the worker thread immediately. In-flight calls reject and the owner's
   * failure callback runs exactly as for a crash, so callers observe the same
   * recovery path; the next call starts a fresh worker.
   */
  async terminate(): Promise<void> {
    await this.worker?.terminate()
  }

  private handleResponse(response: Response): void {
    const pending = this.pending.get(response.id)
    if (!pending) return
    this.pending.delete(response.id)
    if (response.ok) {
      pending.resolve(response.value)
    } else {
      pending.reject(new NativeStoreWorkerError(response.error.message, response.error.code))
    }
  }

  private handleWorkerFailure(worker: Worker, error: Error): void {
    // `error` is followed by `exit`; only the currently-owned worker may clear
    // backend state, otherwise an old exit can discard a just-created replacement.
    if (this.worker !== worker) return
    this.worker = null
    this.rejectPending(error)
    this.onFailure?.(error)
  }

  private rejectPending(error: Error): void {
    for (const pending of this.pending.values()) pending.reject(error)
    this.pending.clear()
  }
}

function nativeStoreWorkerSource(): string {
  return `
    const { parentPort, workerData } = require('node:worker_threads')

    function loadNativeModule(candidates) {
      const errors = []
      for (const candidate of candidates) {
        try { return require(candidate) }
        catch (error) { errors.push(error && error.message ? error.message : String(error)) }
      }
      throw new Error('Unable to load NaiVault native module in store worker: ' + errors.join(' | '))
    }

    const native = loadNativeModule(workerData.nativeModuleCandidates)
    let store = null

    function requireStore() {
      if (!store) {
        const error = new Error('This vault session has ended. Reopen the vault and try again.')
        error.code = 'closed_session'
        throw error
      }
      return store
    }

    function sessionInfo() {
      const activeStore = requireStore()
      return {
        schemaVersion: activeStore.schemaVersion(),
        backcompatTarget: activeStore.backcompatTarget(),
        needsMigration: activeStore.needsSchemaMigration()
      }
    }

    const handlers = {
      createVault(vaultPath, lockMode, password) {
        if (store) store.close()
        store = native.NativeVaultStore.createVault(vaultPath, lockMode, password)
        return sessionInfo()
      },
      openVault(vaultPath, password) {
        if (store) store.close()
        store = native.NativeVaultStore.openVault(vaultPath, password)
        return sessionInfo()
      },
      close() { if (store) store.close(); store = null },
      compressionConfig() { return requireStore().compressionConfig() },
      startServer(config) { return requireStore().startServer(config) },
      stopServer() { return requireStore().stopServer() },
      setServerLan(enabled) { return requireStore().setServerLan(enabled) },
      serverStatus() { return requireStore().serverStatus() },
      updateServerAccess(defaultAccess, itemRules) {
        return requireStore().updateServerAccess(defaultAccess, itemRules)
      },
      pairingStatus() { return requireStore().pairingStatus() },
      setPairingRequired(required) { return requireStore().setPairingRequired(required) },
      listPairedDevices() { return requireStore().listPairedDevices() },
      removePairedDevice(deviceId) { return requireStore().removePairedDevice(deviceId) },
      scanLanHosts(timeoutMs) { return native.scanLanHosts(timeoutMs) },
      inspectVaultFile(vaultPath) { return native.inspectVaultFile(vaultPath) },
      checkLegacyUnlock(vaultPath, password) {
        const upgrader = native.NativeVaultUpgrader.open(vaultPath, password)
        upgrader.close()
        return true
      }
    }

    parentPort.on('message', ({ id, operation, args }) => {
      try {
        const handler = handlers[operation]
        if (!handler) throw new Error('Unknown native store operation: ' + operation)
        const value = handler(...args)
        parentPort.postMessage({ id, ok: true, value })
      } catch (error) {
        parentPort.postMessage({
          id,
          ok: false,
          error: {
            message: error && error.message ? error.message : String(error),
            code: error && error.code ? String(error.code) : undefined
          }
        })
      }
    })

  `
}
