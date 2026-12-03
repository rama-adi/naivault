import { mkdir, stat, writeFile } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { performance } from 'node:perf_hooks'
import { afterEach, describe, expect, it } from 'vitest'
import {
  createLocalVaultFixture,
  deterministicImageId,
  metadataCommentJson,
  type LocalVaultFixture,
  writeNovelAiPngFixture
} from '../fixtures/local-vault-fixtures'
import { readImportImageForInsert } from '../../src/main/naivault/import-support'

interface Measurement {
  name: string
  iterations: number
  meanMs: number
  minMs: number
  maxMs: number
}

const fixtures: LocalVaultFixture[] = []
const artifactPath = join(
  process.cwd(),
  'docs/goals/electron-rewrite-port/notes/artifacts/T010-performance-results.json'
)

afterEach(async () => {
  while (fixtures.length > 0) {
    const fixture = fixtures.pop()
    if (fixture) await fixture.cleanup()
  }
})

describe('NaiVault local performance baseline harness', () => {
  it('records backend workflow timings for benchmarkable Electron rewrite operations', async () => {
    const fixture = await createLocalVaultFixture({ imageCount: 160, name: 'perf-vault' })
    fixtures.push(fixture)
    const measurements: Measurement[] = []

    measurements.push(
      await measure('thumbnail_page_50', 8, async () => {
        await fixture.backend.loadThumbnailPage({
          sessionId: fixture.session.id,
          limit: 50,
          offset: 0,
          filters: { sort: 'newest' }
        })
      })
    )
    measurements.push(
      await measure('filter_caption_search_full_result_set', 6, async () => {
        await fixture.backend.loadThumbnailPage({
          sessionId: fixture.session.id,
          limit: 20,
          filters: { search: 'benchmark-special', sort: 'newest' }
        })
      })
    )
    measurements.push(
      await measure('tag_selection_caption_detail', 6, async () => {
        await fixture.backend.loadThumbnailPage({
          sessionId: fixture.session.id,
          limit: 20,
          filters: {
            captionType: 'generic',
            captionText: 'benchmark-special',
            sort: 'caption_asc'
          }
        })
      })
    )
    measurements.push(
      await measure('category_thumbnail_page_50', 8, async () => {
        await fixture.backend.loadThumbnailPage({
          sessionId: fixture.session.id,
          categoryId: fixture.categories.favorites.id,
          limit: 50
        })
      })
    )
    measurements.push(
      await measure('full_image_load', 8, async () => {
        await fixture.backend.loadFullImage({
          sessionId: fixture.session.id,
          imageId: fixture.imageIds[0]
        })
      })
    )
    measurements.push(
      await measure('category_assignment_loop_20', 1, async () => {
        const category = await fixture.backend.addCategory({
          sessionId: fixture.session.id,
          title: 'Perf Assignment'
        })
        for (const imageId of fixture.imageIds.slice(0, 20)) {
          await fixture.backend.assignCategory({
            sessionId: fixture.session.id,
            imageId,
            categoryId: category.categoryId
          })
        }
      })
    )
    measurements.push(
      await measure('insert_delete_loop_20', 1, async () => {
        for (let index = 0; index < 20; index += 1) {
          const imageId = `perf-loop-${deterministicImageId(index)}`
          await fixture.backend.insertImage({
            sessionId: fixture.session.id,
            imageId,
            metadataCommentJson: metadataCommentJson(index),
            imageType: 'image/png',
            image: new Uint8Array([137, 80, 78, 71, index]),
            thumbnail: new Uint8Array([index]),
            createdAt: 1_768_478_400 + index
          })
          await fixture.backend.deleteImage({ sessionId: fixture.session.id, imageId })
        }
      })
    )

    const importPath = join(fixture.tempDir, 'single-import.png')
    await writeNovelAiPngFixture(importPath, 9)
    let importIteration = 0
    measurements.push(
      await measure('single_import_preview_and_insert', 4, async () => {
        const importPayload = await readImportImageForInsert(importPath)
        const imageId = `single-import-${importIteration}`
        importIteration += 1
        await fixture.backend.insertImage({
          sessionId: fixture.session.id,
          imageId,
          metadataCommentJson: importPayload.metadataCommentJson,
          imageType: importPayload.imageType,
          image: importPayload.image,
          thumbnail: importPayload.thumbnail,
          createdAt: importPayload.createdAt
        })
        await fixture.backend.deleteImage({ sessionId: fixture.session.id, imageId })
      })
    )

    const startup = await measure('native_backend_create_open_close_temp_vault', 3, async () => {
      const temp = await createLocalVaultFixture({ imageCount: 1, name: 'perf-startup' })
      await temp.cleanup()
    })
    measurements.push(startup)

    for (const measurement of measurements) {
      expect(measurement.meanMs).toBeGreaterThanOrEqual(0)
      expect(measurement.maxMs).toBeLessThan(5_000)
    }

    await writeResults({
      generatedAt: new Date().toISOString(),
      fixture: {
        imageCount: fixture.imageIds.length,
        lockMode: fixture.session.lockMode,
        vaultPathKind: 'tempdir',
        destructiveWrites: false
      },
      swiftBaseline: {
        status: 'unavailable',
        note: 'No Swift baseline was produced in T010 because NaiVaultSwift/** is outside this Worker scope.'
      },
      storageAudit: await storageAudit(fixture),
      electronBaseline: {
        runner: 'vitest node performance.now',
        measurements
      }
    })
  })
})

async function measure(
  name: string,
  iterations: number,
  callback: () => Promise<void>
): Promise<Measurement> {
  const samples: number[] = []
  for (let index = 0; index < iterations; index += 1) {
    const started = performance.now()
    await callback()
    samples.push(performance.now() - started)
  }
  return {
    name,
    iterations,
    meanMs: round(samples.reduce((sum, value) => sum + value, 0) / samples.length),
    minMs: round(Math.min(...samples)),
    maxMs: round(Math.max(...samples))
  }
}

interface BenchmarkReport {
  generatedAt: string
  fixture: {
    imageCount: number
    lockMode: string
    vaultPathKind: 'tempdir'
    destructiveWrites: false
  }
  swiftBaseline: { status: string; note: string }
  storageAudit: {
    vaultFileBytes: number
    meanVaultBytesPerImage: number
  }
  electronBaseline: {
    runner: string
    measurements: Measurement[]
  }
}

async function writeResults(results: BenchmarkReport): Promise<void> {
  await mkdir(dirname(artifactPath), { recursive: true })
  await writeFile(artifactPath, `${JSON.stringify(results, null, 2)}\n`)
}

async function storageAudit(fixture: LocalVaultFixture): Promise<{
  vaultFileBytes: number
  meanVaultBytesPerImage: number
}> {
  const vault = await stat(fixture.vaultPath)
  return {
    vaultFileBytes: vault.size,
    meanVaultBytesPerImage: round(vault.size / fixture.imageIds.length)
  }
}

function round(value: number): number {
  return Math.round(value * 1000) / 1000
}
