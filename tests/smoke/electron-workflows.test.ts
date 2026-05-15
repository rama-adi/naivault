import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import {
  cleanupBulkIngestFolder,
  createBulkIngestFolder,
  previewImportFile,
  scanBulkIngestFolder
} from '../../src/main/naivault/import-support'
import {
  createLocalVaultFixture,
  type LocalVaultFixture,
  writeNovelAiPngFixture
} from '../fixtures/local-vault-fixtures'

const fixtures: LocalVaultFixture[] = []

afterEach(async () => {
  while (fixtures.length > 0) {
    const fixture = fixtures.pop()
    if (fixture) await fixture.cleanup()
  }
})

describe('Electron smoke workflows against deterministic local fixtures', () => {
  it('opens, browses, filters, loads, categorizes, deletes, and reopens a seeded vault', async () => {
    const fixture = await createLocalVaultFixture({ imageCount: 48, name: 'smoke-vault' })
    fixtures.push(fixture)

    const firstPage = await fixture.backend.loadThumbnailPage({
      sessionId: fixture.session.id,
      limit: 12,
      filters: { sort: 'newest' }
    })
    expect(firstPage.items).toHaveLength(12)
    expect(firstPage.total).toBe(48)

    const filtered = await fixture.backend.loadThumbnailPage({
      sessionId: fixture.session.id,
      limit: 10,
      filters: { search: 'benchmark-special', sort: 'newest' }
    })
    expect(filtered.items.map((item) => item.imageId)).toEqual(['fixture-image-0037'])

    const categoryPage = await fixture.backend.loadThumbnailPage({
      sessionId: fixture.session.id,
      limit: 10,
      categoryId: fixture.categories.landscapes.id
    })
    expect(categoryPage.items.length).toBeGreaterThan(0)

    const fullImage = await fixture.backend.loadFullImage({
      sessionId: fixture.session.id,
      imageId: fixture.imageIds[0]
    })
    expect(fullImage.mimeType).toBe('image/png')
    expect(fullImage.data.byteLength).toBeGreaterThan(100)

    const category = await fixture.backend.addCategory({
      sessionId: fixture.session.id,
      title: 'Smoke Assigned'
    })
    await expect(
      fixture.backend.assignCategory({
        sessionId: fixture.session.id,
        imageId: fixture.imageIds[1],
        categoryId: category.categoryId
      })
    ).resolves.toEqual({ assigned: true })

    await expect(
      fixture.backend.deleteImage({ sessionId: fixture.session.id, imageId: fixture.imageIds[2] })
    ).resolves.toEqual({ deleted: true })
    await expect(
      fixture.backend.loadThumbnailPage({ sessionId: fixture.session.id, limit: 100 })
    ).resolves.toMatchObject({ total: 47 })

    await fixture.backend.closeVault(fixture.session)
    const reopened = await fixture.backend.openVault({ vaultPath: fixture.vaultPath })
    await expect(
      fixture.backend.loadThumbnailPage({ sessionId: reopened.id, limit: 100 })
    ).resolves.toMatchObject({ total: 47 })
  })

  it('previews NovelAI PNG imports and scans a temp bulk ingest folder without repo writes', async () => {
    const fixture = await createLocalVaultFixture({ imageCount: 4, name: 'smoke-import' })
    fixtures.push(fixture)

    const folder = await createBulkIngestFolder()
    try {
      await mkdir(join(folder.uploadPath, 'nested'), { recursive: true })
      const importPath = join(folder.uploadPath, 'nested', 'novelai-fixture.png')
      await writeNovelAiPngFixture(importPath, 7)

      const preview = await previewImportFile(importPath)
      expect(preview.canImport).toBe(true)
      expect(preview.metadata?.prompt).toContain('fixture-7')
      expect(preview.thumbnail?.byteLength).toBeGreaterThan(0)

      const scan = await scanBulkIngestFolder({ folderPath: folder.folderPath })
      expect(scan.rows).toMatchObject([
        {
          relativePath: 'nested/novelai-fixture.png',
          supported: true,
          canImport: true
        }
      ])
    } finally {
      await expect(cleanupBulkIngestFolder({ folderPath: folder.folderPath })).resolves.toEqual({
        cleaned: true
      })
    }
  })
})
