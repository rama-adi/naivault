import {
  NaiVaultApiError,
  naivaultErrorMessages,
  type NaiVaultApi,
  type NaiVaultErrorCode
} from '../../../src/shared'

export type ListenerMethod =
  | 'onCompressionProgress'
  | 'onVaultChanged'
  | 'onMigrationProgress'
  | 'onTagRebuildProgress'
  | 'onSessionLost'
  | 'onNovelAiDownload'
  | 'onNovelAiFileChooser'
  | 'onOpenVaultsChanged'

/** IPC methods that return a promise, i.e. everything faults can be injected into. */
export type AsyncApiMethod = Exclude<keyof NaiVaultApi, ListenerMethod>
export type ApiArgs<M extends AsyncApiMethod> = Parameters<NaiVaultApi[M]>
export type ApiResult<M extends AsyncApiMethod> = Awaited<ReturnType<NaiVaultApi[M]>>

/** What a faulted call rejects with: a real error, or a vault error envelope by code. */
export type FaultError = Error | { code: NaiVaultErrorCode; message?: string }

export function toError(fault: FaultError | undefined, method: string): Error {
  if (!fault) return new Error(`${method} failed (injected fault)`)
  if (fault instanceof Error) return fault
  return new NaiVaultApiError({
    code: fault.code,
    message: fault.message ?? naivaultErrorMessages[fault.code]
  })
}

/** One call parked by {@link Faults.hold}. The test decides when and how it settles. */
export interface HeldCall<M extends AsyncApiMethod> {
  readonly args: ApiArgs<M>
  readonly settled: boolean
  /** Lets the call proceed. Without `snapshot`, the fake reads vault state now. */
  release(): void
  /** Settles the call with a value of the test's choosing instead of the fake's. */
  resolveWith(value: ApiResult<M>): void
  reject(error?: FaultError): void
}

export interface Hold<M extends AsyncApiMethod> {
  /** Every call held so far, in arrival order. */
  readonly calls: HeldCall<M>[]
  readonly pending: HeldCall<M>[]
  /** Resolves with the next held call not yet handed out by `next()`. */
  next(): Promise<HeldCall<M>>
  releaseAll(): void
  rejectAll(error?: FaultError): void
  /** Stops holding new calls. Calls already held stay parked until settled. */
  stop(): void
}

export interface HoldOptions<M extends AsyncApiMethod> {
  /** Only hold calls whose arguments match. */
  when?: (...args: ApiArgs<M>) => boolean
  /** Hold at most this many calls; later ones pass straight through. */
  times?: number
  /**
   * Compute the result when the call arrives and only delay its delivery. Use it to model a
   * read that saw the vault before a later write (a stale response in flight).
   */
  snapshot?: boolean
}

interface RuleBase<M extends AsyncApiMethod> {
  remaining: number
  when?: (...args: ApiArgs<M>) => boolean
}

interface FailRule<M extends AsyncApiMethod> extends RuleBase<M> {
  kind: 'fail'
  error?: FaultError
}

interface DelayRule<M extends AsyncApiMethod> extends RuleBase<M> {
  kind: 'delay'
  ms: number
}

interface HoldRule<M extends AsyncApiMethod> extends RuleBase<M> {
  kind: 'hold'
  park: (args: ApiArgs<M>, proceed: () => Promise<ApiResult<M>>) => Promise<ApiResult<M>>
}

type Rule<M extends AsyncApiMethod> = FailRule<M> | DelayRule<M> | HoldRule<M>

type Outcome<T> = { ok: true; value: T } | { ok: false; error: Error }

type RuleTable = { [M in AsyncApiMethod]?: Array<Rule<M>> }

/**
 * Per-method fault injection for the fake vault API. Rules for a method apply in the order
 * they were added; a rule that runs out of `times` is dropped.
 */
export class Faults {
  private rules: RuleTable = {}

  /** Every call rejects until {@link clear}. */
  fail<M extends AsyncApiMethod>(method: M, error?: FaultError): this {
    return this.addRule(method, { kind: 'fail', remaining: Infinity, error })
  }

  /** The next `times` calls reject, then the method recovers (an intermittent fault). */
  failTimes<M extends AsyncApiMethod>(method: M, times: number, error?: FaultError): this {
    return this.addRule(method, { kind: 'fail', remaining: times, error })
  }

  /** Only calls whose arguments match reject, e.g. one image id in a batch. */
  failWhen<M extends AsyncApiMethod>(
    method: M,
    when: (...args: ApiArgs<M>) => boolean,
    error?: FaultError
  ): this {
    return this.addRule(method, { kind: 'fail', remaining: Infinity, when, error })
  }

  /** Adds latency to calls. Prefer {@link hold} for ordering-sensitive tests. */
  delay<M extends AsyncApiMethod>(method: M, ms: number, times = Infinity): this {
    return this.addRule(method, { kind: 'delay', remaining: times, ms })
  }

  /** Parks matching calls until the test settles them through the returned handle. */
  hold<M extends AsyncApiMethod>(method: M, options: HoldOptions<M> = {}): Hold<M> {
    const calls: HeldCall<M>[] = []
    const waiters: Array<(call: HeldCall<M>) => void> = []
    let handedOut = 0
    const snapshot = options.snapshot ?? false

    const park = (args: ApiArgs<M>, proceed: () => Promise<ApiResult<M>>): Promise<ApiResult<M>> =>
      new Promise<ApiResult<M>>((resolve, reject) => {
        let settled = false
        const early = snapshot ? settle(proceed()) : null
        const call: HeldCall<M> = {
          args,
          get settled() {
            return settled
          },
          release() {
            if (settled) return
            settled = true
            if (early) {
              void early.then((outcome) =>
                outcome.ok ? resolve(outcome.value) : reject(outcome.error)
              )
              return
            }
            proceed().then(resolve, reject)
          },
          resolveWith(value) {
            if (settled) return
            settled = true
            resolve(value)
          },
          reject(error) {
            if (settled) return
            settled = true
            reject(toError(error, method))
          }
        }
        calls.push(call)
        const waiter = waiters.shift()
        if (waiter) {
          handedOut += 1
          waiter(call)
        }
      })

    const rule: HoldRule<M> = {
      kind: 'hold',
      remaining: options.times ?? Infinity,
      when: options.when,
      park
    }
    this.addRule(method, rule)

    return {
      calls,
      get pending() {
        return calls.filter((call) => !call.settled)
      },
      next() {
        if (handedOut < calls.length) {
          const call = calls[handedOut]
          handedOut += 1
          return Promise.resolve(call)
        }
        return new Promise((resolve) => waiters.push(resolve))
      },
      releaseAll() {
        for (const call of calls) call.release()
      },
      rejectAll(error) {
        for (const call of calls) call.reject(error)
      },
      stop() {
        rule.remaining = 0
      }
    }
  }

  clear(method?: AsyncApiMethod): void {
    if (method) delete this.rules[method]
    else this.rules = {}
  }

  /** Runs `proceed` (the fake's real behaviour) through every active rule for `method`. */
  async run<M extends AsyncApiMethod>(
    method: M,
    args: ApiArgs<M>,
    proceed: () => Promise<ApiResult<M>>
  ): Promise<ApiResult<M>> {
    const rules: Array<Rule<M>> | undefined = this.rules[method]
    if (!rules || rules.length === 0) return proceed()

    // Copy first: rules that run out remove themselves while we iterate.
    for (const rule of rules.slice()) {
      if (rule.remaining <= 0) continue
      if (rule.when && !rule.when(...args)) continue
      rule.remaining -= 1
      if (rule.remaining <= 0) rules.splice(rules.indexOf(rule), 1)

      if (rule.kind === 'delay') {
        await new Promise((resolve) => setTimeout(resolve, rule.ms))
      } else if (rule.kind === 'fail') {
        throw toError(rule.error, method)
      } else {
        // A held call settles through its handle; later rules do not apply to it.
        return rule.park(args, proceed)
      }
    }
    return proceed()
  }

  private addRule<M extends AsyncApiMethod>(method: M, rule: Rule<M>): this {
    const rules: Array<Rule<M>> | undefined = this.rules[method]
    if (rules) rules.push(rule)
    else Object.assign(this.rules, { [method]: [rule] })
    return this
  }
}

function settle<T>(promise: Promise<T>): Promise<Outcome<T>> {
  return promise.then(
    (value): Outcome<T> => ({ ok: true, value }),
    (error: Error): Outcome<T> => ({ ok: false, error })
  )
}
