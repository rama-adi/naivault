import type { NaiVaultErrorCode } from '../../../shared/errors'

/**
 * Contract between the e2e harness installed in the main process and the
 * Playwright tests that drive it. Everything here must survive the structured
 * clone used by `electronApp.evaluate`, so it is plain data only.
 */

/**
 * Where a fault applies. `backend.<method>` targets the VaultBackend seam the
 * IPC handlers call into; `worker.<operation>` targets the native store worker
 * RPC below the backend's own error mapping. A trailing `*` matches a prefix,
 * e.g. `worker.*` or `backend.load*`.
 */
export type FaultTarget = `backend.${string}` | `worker.${string}`

export type FaultAction =
  /** Throw a NaiVault error with `code` instead of performing the call. */
  | 'reject'
  /** Wait `ms` milliseconds, then perform the call. */
  | 'delay'
  /** Park the call until the rule is released or faults are cleared, then perform it. */
  | 'hang'
  /** Kill the native store worker thread, then perform the call against the dying worker. */
  | 'crash'

/** Plain values a fault can match against the call's first argument. */
export type FaultMatchValue = string | number | boolean | null

export interface FaultRule {
  /** Identifier used by `release` and reported in the call log. Generated when omitted. */
  id?: string
  target: FaultTarget
  action: FaultAction
  /** Error code for `reject`. Defaults to `native_failure`. */
  code?: NaiVaultErrorCode
  /** Diagnostic cause attached to injected errors. */
  cause?: string
  /** Delay for `delay`, in milliseconds. */
  ms?: number
  /** Let this many matching calls through untouched before the rule applies. */
  skip?: number
  /** Apply to this many matching calls, then expire. Unlimited when omitted. */
  times?: number
  /** Only calls whose first argument has these exact property values match. */
  match?: FaultMatchPredicate
}

export interface FaultMatchPredicate {
  [property: string]: FaultMatchValue
}

export interface FaultCallRecord {
  seq: number
  target: string
  /** The rule that intercepted this call, if any. */
  ruleId: string | null
  action: FaultAction | null
  outcome: 'pending' | 'ok' | 'error'
  /** NaiVault error code (or worker error code) when the call failed. */
  errorCode?: string
}

export interface ScriptedDialogResult {
  canceled: boolean
  filePaths?: string[]
  filePath?: string
}

export interface ScriptedDialogCall {
  method: 'showOpenDialog' | 'showSaveDialog'
  title?: string
}

export interface CrashWorkerSelector {
  vaultPath?: string
}

/** Control surface exposed on `globalThis.__naivaultE2eHarness` in test builds only. */
export interface NaiVaultE2eHarnessControl {
  readonly sandboxRoot: string
  /** Adds a fault rule and returns its id. */
  inject(rule: FaultRule): string
  /** Removes every rule and lets any parked (`hang`) calls proceed. */
  clear(): void
  /** Lets calls parked by one `hang` rule proceed and removes that rule. */
  release(ruleId: string): void
  /** Number of calls currently parked by `hang` rules. */
  parkedCalls(): number
  /**
   * Terminates the native store worker of one open vault (by path, else the
   * active vault); resolves once it has exited. Other vaults keep their workers.
   */
  crashWorker(selector?: CrashWorkerSelector): Promise<boolean>
  /** Calls seen by the fault layer, oldest first (bounded). */
  calls(targetPrefix?: string): FaultCallRecord[]
  resetCalls(): void
  /** Queues the next native file dialog answer. Unqueued dialogs are canceled. */
  queueDialog(result: ScriptedDialogResult): void
  dialogCalls(): ScriptedDialogCall[]
  /** Paths the app asked the OS file manager to reveal. */
  openedPaths(): string[]
  /** Paths the app moved to the OS trash (the harness deletes them inside the sandbox). */
  trashedPaths(): string[]
  clipboardWrites(): number
}

export const E2E_HARNESS_GLOBAL = '__naivaultE2eHarness'

declare global {
  /** Installed by the composition root in e2e test runs only; undefined everywhere else. */
  var __naivaultE2eHarness: NaiVaultE2eHarnessControl | undefined
}
