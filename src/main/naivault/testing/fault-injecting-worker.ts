import {
  NativeStoreWorkerClient,
  NativeStoreWorkerError,
  type NativeStoreWorkerArgs,
  type NativeStoreWorkerOperation,
  type NativeStoreWorkerResult
} from '../backend/native-store-worker-client'
import type { FaultEngine, FaultErrorFactory } from './fault-engine'

// The backend maps worker rejections by `code` (or a `<code>:` message
// prefix), so injected worker errors carry both, exactly like the addon's.
const workerError: FaultErrorFactory = (code, cause) =>
  new NativeStoreWorkerError(`${code}: ${cause}`, code)

/**
 * A real native store worker whose RPCs pass through the fault engine as
 * `worker.<operation>`. `crash` rules terminate this very worker before the
 * call is posted, so the call rejects the way a native abort would.
 */
export class FaultInjectingWorkerClient extends NativeStoreWorkerClient {
  constructor(
    private readonly engine: FaultEngine,
    onFailure: (error: Error) => void
  ) {
    super(onFailure)
  }

  override call<Operation extends NativeStoreWorkerOperation>(
    operation: Operation,
    ...args: NativeStoreWorkerArgs<Operation>
  ): Promise<NativeStoreWorkerResult<Operation>> {
    return this.engine.run(
      `worker.${operation}`,
      undefined,
      () => super.call(operation, ...args),
      workerError,
      // Each vault gets a fresh client whose thread may not have started yet;
      // start it so the crash really kills the thread this call is posted to.
      () => void this.getWorker().terminate()
    )
  }
}
