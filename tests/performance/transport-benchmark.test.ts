import { randomBytes } from 'node:crypto'
import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { performance } from 'node:perf_hooks'
import { describe, expect, it } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import { RemoteVaultBackend } from '../../src/main/naivault/backend/remote-vault-backend'

/**
 * End-to-end transport benchmark over the real native server. Opt-in:
 *
 *   NAIVAULT_BENCH=1 npx vitest run tests/performance/transport-benchmark.test.ts
 *
 * NAIVAULT_BENCH_IMAGES sets the vault size (default 2000) and
 * NAIVAULT_BENCH_OUT a JSON file for the results, so runs can be compared.
 */
const enabled = Boolean(process.env.NAIVAULT_BENCH)
const imageCount = Number(process.env.NAIVAULT_BENCH_IMAGES ?? 2000)

interface Result {
  name: string
  medianMs: number
  p90Ms: number
  bytes: number
}

// Wire bytes per operation, read from each response's content-length.
let wireBytes = 0
const realFetch = globalThis.fetch
globalThis.fetch = async (...args: Parameters<typeof fetch>) => {
  const response = await realFetch(...args)
  wireBytes += Number(response.headers.get('content-length') ?? 0)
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
  action: () => Promise<unknown>
): Promise<Result> {
  await action() // warm-up
  const samples: number[] = []
  wireBytes = 0
  for (let run = 0; run < runs; run += 1) {
    const started = performance.now()
    await action()
    samples.push(performance.now() - started)
  }
  samples.sort((left, right) => left - right)
  return {
    name,
    medianMs: round(samples[Math.floor(samples.length / 2)]),
    p90Ms: round(samples[Math.floor(samples.length * 0.9)]),
    bytes: Math.round(wireBytes / runs)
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
        const { thumbnails } = await backend
          .loadThumbnailPage({ sessionId, limit: 1, includeThumbnailBytes: false })
          .then((page) => ({ thumbnails: page }))
        const sampleId = thumbnails.items[0].imageId

        const server = await backend.getVaultServer()
        const address = server.localAddress
        expect(address).toBeTruthy()

        const results: Result[] = [
          { name: 'seed_insert_per_image', medianMs: round(insertMs), p90Ms: 0, bytes: 0 }
        ]
        for (const compress of [false, true]) {
          const reader = new RemoteVaultBackend(String(address), { compress })
          await reader.connect()
          const suffix = compress ? ':zstd' : ':loopback'
          const page = (
            limit: number,
            offset = 0,
            includeThumbnailBytes = true
          ): ReturnType<typeof reader.loadThumbnailPage> =>
            reader.loadThumbnailPage({ sessionId, limit, offset, includeThumbnailBytes })

          results.push(await measure(`first_page_100${suffix}`, 15, () => page(100)))
          results.push(
            await measure(`all_summaries${suffix}`, 5, async () => {
              for (let offset = 0; offset < imageCount; offset += 1000) {
                await page(1000, offset, false)
              }
            })
          )
          results.push(
            await measure(`all_thumbnails_x4${suffix}`, 3, async () => {
              const offsets: number[] = []
              for (let offset = 0; offset < imageCount; offset += 100) offsets.push(offset)
              const workers = Array.from({ length: 4 }, async () => {
                for (let offset = offsets.shift(); offset !== undefined; offset = offsets.shift()) {
                  await page(100, offset)
                }
              })
              await Promise.all(workers)
            })
          )
          results.push(
            await measure(`filtered_category${suffix}`, 10, () =>
              reader.loadThumbnailPage({
                sessionId,
                limit: 100,
                filters: { categoryMode: 'selected_any', categoryIds: [categoryIds[0]] }
              })
            )
          )
          results.push(
            await measure(`search_text${suffix}`, 5, () =>
              reader.loadThumbnailPage({
                sessionId,
                limit: 100,
                filters: { search: 'tag_1_word' }
              })
            )
          )
          results.push(await measure(`tags${suffix}`, 5, () => reader.loadTagSummaries()))
          results.push(await measure(`captions${suffix}`, 5, () => reader.loadCaptions()))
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
        const watcher = new RemoteVaultBackend(String(address))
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
        await watcher.closeVault()
        const median = (values: number[]): number =>
          round([...values].sort((left, right) => left - right)[Math.floor(values.length / 2)])
        results.push({ name: 'host_write', medianMs: median(writes), p90Ms: 0, bytes: 0 })
        results.push({
          name: 'change_notify_after_write_start',
          medianMs: median(latencies),
          p90Ms: 0,
          bytes: 0
        })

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
