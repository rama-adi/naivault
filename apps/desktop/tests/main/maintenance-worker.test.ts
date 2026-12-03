import { describe, expect, it } from 'vitest'
import { runMaintenanceWorker } from '../../src/main/naivault/backend/maintenance-worker'

const request = { vaultPath: '', nativeModuleCandidates: [], batchSize: 42 }

describe('maintenance worker lifecycle', () => {
  it('forwards progress and resolves the terminal result', async () => {
    const progress: Array<{ kind: 'opened' }> = []
    const result = await runMaintenanceWorker<number, { kind: 'opened' }>(
      `const { parentPort, workerData } = require('node:worker_threads')
       parentPort.postMessage({ kind: 'opened' })
       parentPort.postMessage({ kind: 'done', result: workerData.batchSize })`,
      request,
      (message) => progress.push(message)
    )
    expect(result).toBe(42)
    expect(progress).toEqual([{ kind: 'opened' }])
  })

  it.each([0, 2])('rejects exit code %i without a terminal result', async (code) => {
    await expect(runMaintenanceWorker(`process.exit(${code})`, request, () => {})).rejects.toThrow(
      `Maintenance worker exited with code ${code} before completing`
    )
  })

  it('rejects worker failures', async () => {
    await expect(
      runMaintenanceWorker(`throw new Error('conversion failed')`, request, () => {})
    ).rejects.toThrow('conversion failed')
  })

  it('rejects progress callback failures and terminates the worker', async () => {
    await expect(
      runMaintenanceWorker(
        `const { parentPort } = require('node:worker_threads')
         parentPort.postMessage({ kind: 'opened' })
         setInterval(() => {}, 1000)`,
        request,
        () => {
          throw new Error('progress failed')
        }
      )
    ).rejects.toThrow('progress failed')
  })
})
