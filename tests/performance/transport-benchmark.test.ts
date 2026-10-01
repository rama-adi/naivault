import { execFile } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { performance } from 'node:perf_hooks'
import { promisify } from 'node:util'
import { serialize } from 'node:v8'
import { describe, expect, it } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import {
  RemoteVaultBackend,
  type RemoteVaultBackendOptions
} from '../../src/main/naivault/backend/remote-vault-backend'
import type { ThumbnailPageRequest } from '../../src/shared/types'

/**
 * End-to-end transport benchmark over the real native server. Opt-in:
 *
 *   NAIVAULT_BENCH=1 npx vitest run tests/performance/transport-benchmark.test.ts
 *
 * NAIVAULT_BENCH_IMAGES sets the vault size (default 2000) and
 * NAIVAULT_BENCH_OUT a JSON file for the results, so runs can be compared.
 *
 * Everything runs in this one process, as in the app's main process: the
 * native store is a worker_thread, and the Rust server's accept loop,
 * per-connection threads and thread pools are threads of the same process.
 * So CPU time (process.cpuUsage covers every thread), RSS and the OS thread
 * count of this process cover the whole transport, client and server.
 */
const enabled = Boolean(process.env.NAIVAULT_BENCH)
const imageCount = Number(process.env.NAIVAULT_BENCH_IMAGES ?? 2000)

interface Result {
  name: string
  medianMs: number
  p90Ms: number
  bytes: number
  /** Process CPU time (user + system, all threads) per run. */
  cpuMs?: number
  /** Structured-clone size of one run's result: what main → renderer IPC carries. */
  ipcBytes?: number
  peakRssMb?: number
  peakThreads?: number
  childProcesses?: number
}

const run = promisify(execFile)

/** OS threads of this process: `ps -M` prints a header plus one line per thread. */
async function threadCount(): Promise<number> {
  const { stdout } = await run('ps', ['-M', '-p', String(process.pid)])
  return stdout.trim().split('\n').length - 1
}

/** Samples RSS and thread count every 20 ms until the returned stop function runs. */
function sampleResources(): () => Promise<{ peakRssMb: number; peakThreads: number }> {
  let peakRss = process.memoryUsage.rss()
  let peakThreads = 0
  let sampling: Promise<void> = Promise.resolve()
  const timer = setInterval(() => {
    peakRss = Math.max(peakRss, process.memoryUsage.rss())
    sampling = sampling.then(async () => {
      peakThreads = Math.max(peakThreads, await threadCount())
    })
  }, 20)
  return async () => {
    clearInterval(timer)
    await sampling
    peakThreads = Math.max(peakThreads, await threadCount())
    return { peakRssMb: round(peakRss / 2 ** 20), peakThreads }
  }
}

// Wire bytes per operation: every response body the readers receive.
let wireBytes = 0
const countBytes: RemoteVaultBackendOptions['http'] = (base) => async (request) => {
  const response = await base(request)
  wireBytes += response.body.byteLength
  return response
}

const vocabulary = Array.from({ length: 1500 }, (_, index) => `tag_${index.toString(36)}_word`)

function prompt(index: number): string {
  const tags: string[] = []
  const count = 30 + (index % 30)
  for (let tag = 0; tag < count; tag += 1) {
    // Zipf-ish: low tag ids are common, like real prompts.
    const pick = Math.floor(vocabulary.length * Math.pow(((index * 31 + tag * 17) % 997) / 997, 3))
    tags.push(vocabulary[pick])
  }
  return tags.join(', ')
}

function metadata(index: number): string {
  const base = prompt(index)
  return JSON.stringify({
    prompt: base,
    uc: 'lowres, bad anatomy, bad hands, text, error, missing fingers, cropped, worst quality',
    seed: 100_000 + index,
    steps: 28,
    width: 832,
    height: 1216,
    sampler: 'k_euler_ancestral',
    scale: 5,
    v4_prompt: {
      caption: { base_caption: base, char_captions: [{ char_caption: prompt(index + 7) }] },
      use_coords: false,
      use_order: true
    }
  })
}

async function measure(
  name: string,
  runs: number,
  action: () => Promise<unknown>,
  options: { ipc?: boolean; resources?: boolean } = {}
): Promise<Result> {
  const warm = await action()
  const samples: number[] = []
  wireBytes = 0
  const cpu = process.cpuUsage()
  for (let index = 0; index < runs; index += 1) {
    const started = performance.now()
    await action()
    samples.push(performance.now() - started)
  }
  const cpuUsed = process.cpuUsage(cpu)
  const bytes = Math.round(wireBytes / runs)
  samples.sort((left, right) => left - right)
  // Sampling spawns `ps`, which costs CPU here too, so it gets its own pass.
  let resources: { peakRssMb: number; peakThreads: number } | undefined
  if (options.resources) {
    const stopSampling = sampleResources()
    for (let index = 0; index < runs; index += 1) await action()
    resources = await stopSampling()
  }
  return {
    name,
    medianMs: round(samples[Math.floor(samples.length / 2)]),
    p90Ms: round(samples[Math.floor(samples.length * 0.9)]),
    bytes,
    cpuMs: round((cpuUsed.user + cpuUsed.system) / 1000 / runs),
    ...(options.ipc ? { ipcBytes: serialize(warm).byteLength } : {}),
    ...resources
  }
}

function round(value: number): number {
  return Math.round(value * 100) / 100
}

describe.skipIf(!enabled)('transport benchmark', () => {
  it(
    'measures reads, writes and change latency over loopback and zstd',
    async () => {
      const tempDir = await mkdtemp(join(tmpdir(), 'naivault-bench-'))
      const backend = new NativeVaultBackend()
      const session = await backend.createVault({
        vaultPath: join(tempDir, 'bench.naivl'),
        lockMode: 'open'
      })
      const sessionId = session.id
      try {
        const categoryIds: string[] = []
        for (const title of ['Favorites', 'Landscapes', 'Portraits', 'Characters', 'WIP']) {
          categoryIds.push((await backend.addCategory({ sessionId, title })).categoryId)
        }
        const seedStarted = performance.now()
        for (let index = 0; index < imageCount; index += 1) {
          const { imageId } = await backend.insertImage({
            sessionId,
            metadataCommentJson: metadata(index),
            imageType: 'image/webp',
            // Real thumbnails/images are already-compressed WebP: unique random bytes model that.
            image: randomBytes(96 * 1024),
            thumbnail: randomBytes(16 * 1024),
            createdAt: 1_760_000_000 - index * 60
          })
          if (index % 3 === 0) {
            await backend.assignCategory({
              sessionId,
              imageId,
              categoryId: categoryIds[index % 5]
            })
          }
        }
        const insertMs = (performance.now() - seedStarted) / imageCount
        // The ids the gallery shows first: what a scrolled-in grid asks tiles for.
        const tileIds = (await backend.loadThumbnailPage({ sessionId, limit: 200 })).items.map(
          (item) => item.imageId
        )
        const sampleId = tileIds[0]

        const server = await backend.getVaultServer()
        const address = server.localAddress
        expect(address).toBeTruthy()

        const results: Result[] = [
          { name: 'seed_insert_per_image', medianMs: round(insertMs), p90Ms: 0, bytes: 0 },
          {
            name: 'resident_after_seed',
            medianMs: 0,
            p90Ms: 0,
            bytes: 0,
            peakRssMb: round(process.memoryUsage.rss() / 2 ** 20),
            peakThreads: await threadCount(),
            // Everything above lives in this process; this stays 0 unless that changes.
            childProcesses: (
              await run('pgrep', ['-P', String(process.pid)]).catch(() => ({ stdout: '' }))
            ).stdout
              .trim()
              .split('\n')
              .filter(Boolean).length
          }
        ]
        // Tiles first, while RSS still reflects little more than the seeded vault.
        for (const compress of [false, true]) {
          const reader = new RemoteVaultBackend(String(address), { compress, http: countBytes })
          await reader.connect()
          // The call the naivault-image://thumbnail protocol makes for one tile.
          const tile = (imageId: string): Promise<unknown> =>
            reader.loadThumbnail({ sessionId, imageId })
          const tiles = async (): Promise<void> => {
            const queue = [...tileIds]
            const workers = Array.from({ length: 16 }, async () => {
              for (let id = queue.shift(); id !== undefined; id = queue.shift()) {
                await tile(id)
              }
            })
            await Promise.all(workers)
          }
          const suffix = compress ? ':zstd' : ':loopback'
          results.push(await measure(`tiles_200_x16${suffix}`, 5, tiles, { resources: true }))
          // The same tiles while another client pulls the tag index, which
          // holds the store lock for as long as the server works under it.
          results.push(
            await measure(`tiles_during_tags${suffix}`, 5, () =>
              Promise.all([reader.loadTagSummaries(), tiles()])
            )
          )
          await reader.closeVault()
        }
        for (const compress of [false, true]) {
          const reader = new RemoteVaultBackend(String(address), { compress, http: countBytes })
          await reader.connect()
          const suffix = compress ? ':zstd' : ':loopback'
          // How the renderer's gallery cache asks for list pages: no thumbnail bytes.
          const page = (
            limit: number,
            offset = 0,
            filters?: ThumbnailPageRequest['filters']
          ): ReturnType<typeof reader.loadThumbnailPage> =>
            reader.loadThumbnailPage({
              sessionId,
              limit,
              offset,
              filters
            })

          results.push(await measure(`first_page_100${suffix}`, 15, () => page(100), { ipc: true }))
          results.push(
            await measure(
              `all_summaries${suffix}`,
              5,
              async () => {
                const pages: unknown[] = []
                for (let offset = 0; offset < imageCount; offset += 1000) {
                  pages.push(await page(1000, offset))
                }
                return pages
              },
              { ipc: true }
            )
          )
          results.push(
            await measure(
              `filtered_category${suffix}`,
              10,
              () => page(100, 0, { categoryMode: 'selected_any', categoryIds: [categoryIds[0]] }),
              { ipc: true }
            )
          )
          results.push(
            await measure(`search_text${suffix}`, 5, () => page(100, 0, { search: 'tag_1_word' }), {
              ipc: true
            })
          )
          results.push(
            await measure(`tags${suffix}`, 5, () => reader.loadTagSummaries(), { ipc: true })
          )
          // What opening a tag costs: the ids of its images (the most common tag here).
          const [commonTag] = (await reader.loadTagSummaries()).sort(
            (left, right) => right.imageCount - left.imageCount
          )
          results.push(
            await measure(
              `tag_image_ids${suffix}`,
              15,
              () => reader.loadTagImageIds({ sessionId, ...commonTag }),
              { ipc: true }
            )
          )
          // What the inspector loads for an image without prompt metadata.
          results.push(
            await measure(
              `image_captions${suffix}`,
              15,
              () => reader.loadImageCaptions({ sessionId, imageId: sampleId }),
              { ipc: true }
            )
          )
          results.push(await measure(`categories${suffix}`, 15, () => reader.loadCategories()))
          results.push(
            await measure(`full_image_with_metadata${suffix}`, 15, () =>
              reader.loadFullImage({ sessionId, imageId: sampleId, includeMetadata: true })
            )
          )
          results.push(
            await measure(`tiny_request${suffix}`, 50, () => reader.waitForChanges(undefined, 0))
          )
          await reader.closeVault()
        }

        // Change latency: host write → a parked long-poll on another client wakes.
        const watcher = new RemoteVaultBackend(String(address), { http: countBytes })
        await watcher.connect()
        let { cursor } = await watcher.waitForChanges()
        const latencies: number[] = []
        const writes: number[] = []
        for (let run = 0; run < 30; run += 1) {
          const parked = watcher.waitForChanges(cursor, 5_000)
          await new Promise((resolve) => setTimeout(resolve, 5))
          const started = performance.now()
          let wrote = 0
          await backend
            .assignCategory({
              sessionId,
              imageId: sampleId,
              categoryId: categoryIds[run % 5]
            })
            .then(() => {
              wrote = performance.now() - started
            })
          const update = await parked
          latencies.push(performance.now() - started)
          writes.push(wrote)
          cursor = update.cursor
        }

        // Idle cost: one parked change watcher (as the app always has) and
        // whatever kept-alive server threads are still around from the work above.
        const idleCursor = cursor
        const parked = watcher.waitForChanges(idleCursor, 30_000).catch(() => undefined)
        const idle = async (name: string): Promise<void> => {
          const idleCpu = process.cpuUsage()
          await new Promise((resolve) => setTimeout(resolve, 3_000))
          const idleCpuUsed = process.cpuUsage(idleCpu)
          results.push({
            name,
            medianMs: 0,
            p90Ms: 0,
            bytes: 0,
            cpuMs: round((idleCpuUsed.user + idleCpuUsed.system) / 1000),
            peakRssMb: round(process.memoryUsage.rss() / 2 ** 20),
            peakThreads: await threadCount()
          })
        }
        await idle('idle_3s_parked_watcher')
        // The first window still pays V8's deferred collection of the garbage
        // the work above left (a `sample` of it shows only GC threads, no
        // vault or server thread), and V8's memory reducer runs a full GC
        // 6-9 s after allocation stops. This window starts after both.
        await new Promise((resolve) => setTimeout(resolve, 6_000))
        await idle('idle_3s_settled')
        await watcher.closeVault()
        await parked
        const median = (values: number[]): number =>
          round([...values].sort((left, right) => left - right)[Math.floor(values.length / 2)])
        results.push({ name: 'host_write', medianMs: median(writes), p90Ms: 0, bytes: 0 })
        results.push({
          name: 'change_notify_after_write_start',
          medianMs: median(latencies),
          p90Ms: 0,
          bytes: 0
        })

        const { stdout: children } = await run('pgrep', ['-P', String(process.pid)]).catch(() => ({
          stdout: ''
        }))
        console.log(`bench pid ${process.pid}; child processes: ${children.trim() || 'none'}`)
        console.table(results)
        if (process.env.NAIVAULT_BENCH_OUT) {
          await writeFile(process.env.NAIVAULT_BENCH_OUT, JSON.stringify(results, null, 2))
        }
      } finally {
        await backend.closeVault({ sessionId })
        await rm(tempDir, { recursive: true, force: true })
      }
    },
    20 * 60_000
  )
})
