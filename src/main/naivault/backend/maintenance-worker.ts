import { Worker } from 'node:worker_threads'
import type {
  WorkerCompressionRequest,
  WorkerMigrationRequest,
  WorkerTagRebuildRequest,
  WorkerUpgradeRequest
} from './types'

/** Run one maintenance job, forwarding progress until its terminal result. */
export function runMaintenanceWorker<
  Result,
  Progress extends { kind: 'opened' | 'batch' | 'batch_started' }
>(
  source: string,
  request:
    | WorkerCompressionRequest
    | WorkerMigrationRequest
    | WorkerTagRebuildRequest
    | WorkerUpgradeRequest,
  onProgress: (message: Progress) => void
): Promise<Result> {
  return new Promise((resolve, reject) => {
    const worker = new Worker(source, { eval: true, workerData: request })
    let settled = false
    worker.on('message', (message: Progress | { kind: 'done'; result: Result }) => {
      if (settled) return
      if (message.kind === 'done') {
        settled = true
        resolve(message.result)
      } else {
        try {
          onProgress(message)
        } catch (error) {
          settled = true
          reject(error)
          void worker.terminate()
        }
      }
    })
    worker.once('error', (error) => {
      settled = true
      reject(error)
    })
    worker.once('exit', (code) => {
      if (!settled) {
        settled = true
        reject(new Error(`Maintenance worker exited with code ${code} before completing`))
      }
    })
  })
}
