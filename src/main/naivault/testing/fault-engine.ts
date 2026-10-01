import type {
  NaiVaultError,
  NaiVaultErrorCode,
  NaiVaultSerializedError
} from '../../../shared/errors'
import type {
  FaultAction,
  FaultCallRecord,
  FaultMatchPredicate,
  FaultMatchValue,
  FaultRule
} from './types'

const CALL_LOG_LIMIT = 5000

interface ActiveRule extends FaultRule {
  id: string
  seen: number
  applied: number
}

interface ParkedCall {
  ruleId: string
  resume: () => void
}

/** Builds the error an intercepted call rejects with; differs per layer. */
export type FaultErrorFactory = (code: NaiVaultErrorCode, cause: string) => Error | NaiVaultError

export interface FaultEngineHooks {
  /** Starts killing the native worker. Must begin synchronously. */
  crashWorker: () => void
}

/**
 * Reads one property of an intercepted call's request, for `match` predicates.
 * Calls without a request object have no subject and never match a predicate.
 */
export type FaultCallSubject = (property: string) => FaultMatchValue | undefined

/**
 * Rule store and interpreter shared by every fault-injecting decorator. Rules
 * are evaluated in insertion order; the first live match decides the call.
 */
export class FaultEngine {
  private rules: ActiveRule[] = []
  private parked: ParkedCall[] = []
  private log: FaultCallRecord[] = []
  private nextRuleId = 1
  private nextSeq = 1

  constructor(private readonly hooks: FaultEngineHooks) {}

  inject(rule: FaultRule): string {
    if (rule.action === 'delay' && !(Number(rule.ms) >= 0)) {
      throw new Error('delay faults need a non-negative `ms`')
    }
    const id = rule.id ?? `fault-${this.nextRuleId++}`
    this.rules.push({ ...rule, id, seen: 0, applied: 0 })
    return id
  }

  clear(): void {
    this.rules = []
    const parked = this.parked
    this.parked = []
    for (const call of parked) call.resume()
  }

  release(ruleId: string): void {
    this.rules = this.rules.filter((rule) => rule.id !== ruleId)
    const released = this.parked.filter((call) => call.ruleId === ruleId)
    this.parked = this.parked.filter((call) => call.ruleId !== ruleId)
    for (const call of released) call.resume()
  }

  parkedCalls(): number {
    return this.parked.length
  }

  calls(targetPrefix?: string): FaultCallRecord[] {
    const records = targetPrefix
      ? this.log.filter((record) => record.target.startsWith(targetPrefix))
      : this.log
    return records.map((record) => ({ ...record }))
  }

  resetCalls(): void {
    this.log = []
  }

  /**
   * Runs one intercepted call. `proceed` performs the real call; it is invoked
   * synchronously when no rule applies so wrapped RPCs keep their ordering.
   * `crash` overrides which worker a crash rule kills (the worker making the
   * call); without it the engine-wide hook decides.
   */
  async run<T>(
    target: string,
    subject: FaultCallSubject | undefined,
    proceed: () => Promise<T>,
    makeError: FaultErrorFactory,
    crash?: () => void
  ): Promise<T> {
    const rule = this.take(target, subject)
    const record = this.record(target, rule)
    try {
      const value = await this.apply(rule, proceed, makeError, crash ?? this.hooks.crashWorker)
      record.outcome = 'ok'
      return value
    } catch (error) {
      record.outcome = 'error'
      // SAFETY: backends reject with NaiVault error envelopes or Errors carrying
      // an optional `code`; both fit the serialized error contract.
      record.errorCode = (error as NaiVaultSerializedError).code
      throw error
    }
  }

  private async apply<T>(
    rule: ActiveRule | null,
    proceed: () => Promise<T>,
    makeError: FaultErrorFactory,
    crash: () => void
  ): Promise<T> {
    if (!rule) return proceed()
    switch (rule.action) {
      case 'reject':
        throw makeError(rule.code ?? 'native_failure', rule.cause ?? `Injected fault ${rule.id}`)
      case 'delay':
        await new Promise((resolve) => setTimeout(resolve, rule.ms))
        return proceed()
      case 'hang':
        await new Promise<void>((resume) => this.parked.push({ ruleId: rule.id, resume }))
        return proceed()
      case 'crash':
        crash()
        return proceed()
    }
  }

  private take(target: string, subject: FaultCallSubject | undefined): ActiveRule | null {
    for (const rule of this.rules) {
      if (!targetMatches(rule.target, target) || !subjectMatches(rule.match, subject)) continue
      rule.seen += 1
      if (rule.seen <= (rule.skip ?? 0)) continue
      rule.applied += 1
      if (rule.times !== undefined && rule.applied >= rule.times) {
        this.rules = this.rules.filter((candidate) => candidate !== rule)
      }
      return rule
    }
    return null
  }

  private record(target: string, rule: ActiveRule | null): FaultCallRecord {
    const action: FaultAction | null = rule?.action ?? null
    const record: FaultCallRecord = {
      seq: this.nextSeq++,
      target,
      ruleId: rule?.id ?? null,
      action,
      outcome: 'pending'
    }
    this.log.push(record)
    if (this.log.length > CALL_LOG_LIMIT) this.log.splice(0, this.log.length - CALL_LOG_LIMIT)
    return record
  }
}

function targetMatches(pattern: string, target: string): boolean {
  return pattern.endsWith('*') ? target.startsWith(pattern.slice(0, -1)) : pattern === target
}

function subjectMatches(
  predicate: FaultMatchPredicate | undefined,
  subject: FaultCallSubject | undefined
): boolean {
  if (!predicate) return true
  if (!subject) return false
  return Object.entries(predicate).every(([property, expected]) => subject(property) === expected)
}
