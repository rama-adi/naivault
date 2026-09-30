import { expect, type ElectronApplication } from '@playwright/test'
import type {
  FaultCallRecord,
  FaultRule,
  ScriptedDialogCall,
  ScriptedDialogResult
} from '../../../src/main/naivault/testing/types'

export type { FaultRule } from '../../../src/main/naivault/testing/types'

/**
 * Test-side client for the main-process fault layer. Every method is one
 * `electronApp.evaluate` round trip; functions are serialized, so they can
 * only use their arguments and `globalThis`.
 */
export class Faults {
  constructor(private readonly getApp: () => ElectronApplication) {}

  inject(rule: FaultRule): Promise<string> {
    return this.getApp().evaluate((_electron, injected) => {
      const control = globalThis.__naivaultE2eHarness
      if (!control) throw new Error('NaiVault e2e harness is not installed')
      return control.inject(injected)
    }, rule)
  }

  clear(): Promise<void> {
    return this.getApp().evaluate(() => {
      globalThis.__naivaultE2eHarness?.clear()
    })
  }

  release(ruleId: string): Promise<void> {
    return this.getApp().evaluate((_electron, id) => {
      globalThis.__naivaultE2eHarness?.release(id)
    }, ruleId)
  }

  parkedCalls(): Promise<number> {
    return this.getApp().evaluate(() => globalThis.__naivaultE2eHarness?.parkedCalls() ?? 0)
  }

  /** Resolves once at least `count` calls are parked by `hang` rules. */
  async waitForParked(count = 1): Promise<void> {
    await expect
      .poll(() => this.parkedCalls(), { message: 'parked calls' })
      .toBeGreaterThanOrEqual(count)
  }

  crashWorker(): Promise<boolean> {
    return this.getApp().evaluate(
      async () => (await globalThis.__naivaultE2eHarness?.crashWorker()) ?? false
    )
  }

  calls(targetPrefix?: string): Promise<FaultCallRecord[]> {
    return this.getApp().evaluate(
      (_electron, prefix) => globalThis.__naivaultE2eHarness?.calls(prefix) ?? [],
      targetPrefix
    )
  }

  resetCalls(): Promise<void> {
    return this.getApp().evaluate(() => {
      globalThis.__naivaultE2eHarness?.resetCalls()
    })
  }

  queueDialog(result: ScriptedDialogResult): Promise<void> {
    return this.getApp().evaluate((_electron, answer) => {
      const control = globalThis.__naivaultE2eHarness
      if (!control) throw new Error('NaiVault e2e harness is not installed')
      control.queueDialog(answer)
    }, result)
  }

  dialogCalls(): Promise<ScriptedDialogCall[]> {
    return this.getApp().evaluate(() => globalThis.__naivaultE2eHarness?.dialogCalls() ?? [])
  }

  /** True when the harness really is live in this app (guards against silent no-ops). */
  installed(): Promise<boolean> {
    return this.getApp().evaluate(() => Boolean(globalThis.__naivaultE2eHarness))
  }
}
