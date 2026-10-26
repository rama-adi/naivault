import { chmod, mkdtemp, rm, stat } from 'node:fs/promises'
import { Buffer } from 'node:buffer'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { DatabaseSync } from 'node:sqlite'
import { deflateSync } from 'node:zlib'
import { afterEach, describe, expect, it } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import { RemoteVaultBackend } from '../../src/main/naivault/backend/remote-vault-backend'
import { naivaultErrorMessages, type InsertImageRequest } from '../../src/shared'
import { extractNovelAiMetadataJson, parsePng } from '../../src/main/naivault/import-support'

const tempDirs: string[] = []

function metadata(baseCaption = 'cat, blue sky', charCaption = 'white dress'): string {
  return JSON.stringify({
    prompt: 'fallback prompt',
    prompt_structure: {
      caption: {
        base_caption: baseCaption,
        char_captions: [{ char_caption: charCaption }]
      }
    }
  })
}

function v2Metadata(): string {
  return JSON.stringify({
    prompt: '2boys, park, ice cream cart',
    uc: 'blurry, lowres',
    seed: 1799647653,
    steps: 23,
    v4_prompt: {
      caption: {
        base_caption: '2boys, park, ice cream cart',
        char_captions: [
          { char_caption: 'kagamine len, mutual#hand holding' },
          { char_caption: 'kaito (vocaloid), holding ice cream, mutual#hand holding' }
        ]
      },
      use_coords: false,
      use_order: true,
      legacy_uc: false
    },
    v4_negative_prompt: {
      caption: {
        base_caption: 'blurry, lowres',
        char_captions: [{ char_caption: '' }, { char_caption: 'melted ice cream' }]
      },
      use_coords: false,
      use_order: false,
      legacy_uc: false
    }
  })
}

async function tempVaultPath(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-test-'))
  tempDirs.push(dir)
  return join(dir, 'vault.naivl')
}

/**
 * Rewrites a closed schema 3 vault into the schema 2 layout: thumbnails back
 * in `images.thumbnail`, no `image_thumbnails` table or v3 index, and the
 * indexes v3 dropped recreated (like the engine's `downgrade_to_v2_layout`).
 */
function downgradeToSchema2(vaultPath: string): void {
  const db = new DatabaseSync(vaultPath)
  try {
    db.exec(`
      UPDATE images SET
        thumbnail = (SELECT t.thumbnail FROM image_thumbnails t WHERE t.image_id = images.id),
        thumbnail_codec = (SELECT t.codec FROM image_thumbnails t WHERE t.image_id = images.id),
        thumbnail_original_size =
          (SELECT t.original_size FROM image_thumbnails t WHERE t.image_id = images.id);
      DROP TABLE image_thumbnails;
      DROP INDEX idx_images_id_created_at;
      CREATE INDEX idx_images_created_at ON images(created_at DESC);
      CREATE INDEX idx_captions_created_at ON captions(created_at DESC);
      CREATE INDEX idx_v2_captions_created_at ON v2_captions(created_at DESC);
      CREATE INDEX idx_v2_image_captions_image_id ON v2_image_captions(image_id);
      CREATE INDEX idx_categories_created_at ON categories(created_at DESC);
      UPDATE vault_metadata SET value = CAST('2' AS BLOB) WHERE key = 'schema_version';
    `)
  } finally {
    db.close()
  }
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) await rm(dir, { recursive: true, force: true })
  }
})

describe('NativeVaultBackend temp vault slice', () => {
  it('keeps the main event loop responsive while password KDF runs in the store worker', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    let settled = false
    const create = backend
      .createVault({ vaultPath, lockMode: 'password', password: 'worker-kdf' })
      .finally(() => {
        settled = true
      })
    const timerFiredWhilePending = await new Promise<boolean>((resolve) => {
      setTimeout(() => resolve(!settled), 5)
    })

    await create
    expect(timerFiredWhilePending).toBe(true)
  })

  it('creates, opens, rejects wrong passwords, and closes vaults', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'password', password: 'pw' })

    expect(session.lockMode).toBe('password')
    await backend.closeVault(session)

    await expect(backend.openVault({ vaultPath, password: 'bad' })).rejects.toMatchObject({
      code: 'wrong_password'
    })
    await expect(backend.openVault({ vaultPath, password: 'pw' })).resolves.toMatchObject({
      vaultPath
    })
  })

  it('inserts, pages, categorizes, loads, and deletes images with binary payloads', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    expect(session).toMatchObject({ schemaVersion: 3, needsMigration: false })

    const inserted = await backend.insertImage({
      sessionId: session.id,
      imageId: 'image-1',
      metadataCommentJson: metadata(),
      imageType: 'image/png',
      image: new Uint8Array([1, 2, 3, 4]),
      thumbnail: new Uint8Array([9, 8, 7]),
      createdAt: 10
    })
    expect(inserted.imageId).toBe('image-1')

    const category = await backend.addCategory({ sessionId: session.id, title: 'Favorites' })
    await expect(
      backend.assignCategory({
        sessionId: session.id,
        imageId: inserted.imageId,
        categoryId: category.categoryId
      })
    ).resolves.toEqual({ assigned: true })

    const page = await backend.loadThumbnailPage({ sessionId: session.id, limit: 1 })
    expect(page.total).toBe(1)
    await expect(
      backend.loadThumbnail({ sessionId: session.id, imageId: 'image-1' })
    ).resolves.toEqual({ mimeType: 'application/octet-stream', data: new Uint8Array([9, 8, 7]) })
    const captions = await backend.loadImageCaptions({ sessionId: session.id, imageId: 'image-1' })
    expect(captions.map((caption) => caption.text).sort()).toEqual([
      'blue sky',
      'cat',
      'white dress'
    ])
    expect(page.items[0]?.categories[0]?.title).toBe('Favorites')

    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        limit: 10,
        categoryId: category.categoryId
      })
    ).resolves.toMatchObject({ total: 1 })
    await expect(
      backend.loadFullImage({ sessionId: session.id, imageId: inserted.imageId })
    ).resolves.toMatchObject({
      imageId: inserted.imageId,
      mimeType: 'image/png',
      data: new Uint8Array([1, 2, 3, 4])
    })

    await expect(
      backend.deleteCategory({ sessionId: session.id, categoryId: category.categoryId })
    ).resolves.toEqual({ deleted: true })
    await expect(backend.loadCategories(session.id)).resolves.toEqual([])
    await expect(
      backend.deleteImage({ sessionId: session.id, imageId: inserted.imageId })
    ).resolves.toEqual({ deleted: true })
    await expect(
      backend.loadFullImage({ sessionId: session.id, imageId: inserted.imageId })
    ).rejects.toMatchObject({ code: 'native_failure' })
    await expect(
      backend.loadThumbnailPage({ sessionId: session.id, limit: 10 })
    ).resolves.toMatchObject({
      total: 0
    })
  })

  it('loads v2 NovelAI metadata on demand without flattening character prompts', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'v2-metadata',
      metadataCommentJson: v2Metadata(),
      imageType: 'image/png',
      image: new Uint8Array([1, 2, 3, 4]),
      thumbnail: new Uint8Array([9, 8, 7]),
      createdAt: 10
    })

    await expect(
      backend.loadImageMetadata({ sessionId: session.id, imageId: 'v2-metadata' })
    ).resolves.toMatchObject({
      prompt: '2boys, park, ice cream cart',
      undesiredContent: 'blurry, lowres',
      characterPrompts: [
        {
          index: 0,
          prompt: 'kagamine len, mutual#hand holding'
        },
        {
          index: 1,
          prompt: 'kaito (vocaloid), holding ice cream, mutual#hand holding',
          undesiredContent: 'melted ice cream'
        }
      ]
    })

    const captions = await backend.loadImageCaptions({
      sessionId: session.id,
      imageId: 'v2-metadata'
    })
    expect(captions.some((caption) => caption.type === 'undesired')).toBe(true)
  })

  it('keeps full-image preview loads metadata-free unless explicitly requested', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    const metadataJson = v2Metadata()
    const png = createPngWithComment(metadataJson)

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'preview-fast-path',
      metadataCommentJson: metadataJson,
      imageType: 'image/png',
      image: png,
      thumbnail: png,
      createdAt: 10
    })

    const thumbnail = await backend.loadThumbnail({
      sessionId: session.id,
      imageId: 'preview-fast-path'
    })
    expect(thumbnail.mimeType).toBe('image/png')
    expect(extractNovelAiMetadataJson(parsePng(thumbnail.data).text)).toBeNull()

    const preview = await backend.loadFullImage({
      sessionId: session.id,
      imageId: 'preview-fast-path'
    })
    expect(extractNovelAiMetadataJson(parsePng(preview.data).text)).toBeNull()

    const withMetadata = await backend.loadFullImage({
      sessionId: session.id,
      imageId: 'preview-fast-path',
      includeMetadata: true
    })
    expect(extractNovelAiMetadataJson(parsePng(withMetadata.data).text)).toBe(metadataJson)
  })

  it('lists gallery rows with a title and search text but no captions or thumbnail bytes', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'metadata-only',
      metadataCommentJson: metadata(),
      imageType: 'image/png',
      image: new Uint8Array([1]),
      thumbnail: new Uint8Array([2, 3, 4]),
      createdAt: 10
    })

    const metadataPage = await backend.loadThumbnailPage({ sessionId: session.id, limit: 1 })
    expect(metadataPage.items[0]).toMatchObject({
      imageId: 'metadata-only',
      primaryCaption: 'blue sky',
      searchText: expect.stringContaining('blue sky')
    })
    expect(metadataPage.items[0]).not.toHaveProperty('captions')
    expect(metadataPage.items[0]).not.toHaveProperty('thumbnail')

    const thumbnail = await backend.loadThumbnail({
      sessionId: session.id,
      imageId: 'metadata-only'
    })
    expect(thumbnail.data).toEqual(new Uint8Array([2, 3, 4]))
  })

  it('searches on the server exactly as the client matched searchText before', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    const sessionId = session.id
    const prompts = ['Blue Sky, ÉCOLE, ΟΔΟΣ', 'İstanbul, Straße', 'black cat']
    for (const [index, prompt] of prompts.entries()) {
      await backend.insertImage({
        sessionId,
        imageId: `image-${index}`,
        metadataCommentJson: metadata(prompt, ''),
        imageType: 'image/png',
        image: new Uint8Array([index]),
        thumbnail: new Uint8Array([index]),
        createdAt: 10 + index
      })
    }
    const category = await backend.addCategory({ sessionId, title: 'Ünïcode CAT' })
    await backend.assignCategory({ sessionId, imageId: 'image-0', categoryId: category.categoryId })

    // The search text the client used to build itself: JavaScript-lowercased captions,
    // then category titles, one per line.
    const { items } = await backend.loadThumbnailPage({ sessionId, limit: 10 })
    const oldSearchText = new Map<string, string>()
    for (const item of items) {
      const captions = await backend.loadImageCaptions({ sessionId, imageId: item.imageId })
      const text = [
        ...captions.map((caption) => caption.text.toLowerCase()),
        ...item.categories.map((entry) => entry.title.toLowerCase())
      ].join('\n')
      oldSearchText.set(item.imageId, text)
      expect(item.searchText).toBe(text)
    }

    for (const search of [
      'CAT',
      ' cat ',
      'école',
      'ÉCOLE',
      'οδος',
      'ΟΔΟΣ',
      'i̇stanbul',
      'STRASSE',
      'ünï'
    ]) {
      const query = search.trim().toLowerCase()
      const expected = items
        .map((item) => item.imageId)
        .filter((imageId) => oldSearchText.get(imageId)?.includes(query))
      const page = await backend.loadThumbnailPage({ sessionId, limit: 10, filters: { search } })
      expect(
        page.items.map((item) => item.imageId),
        search
      ).toEqual(expected)
      expect(page.total, search).toBe(expected.length)
    }
  })

  it('lists tags with counts and loads one tag’s images newest first', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    const sessionId = session.id
    for (const [index, prompt] of ['cat, sky', 'cat', 'dog'].entries()) {
      await backend.insertImage({
        sessionId,
        imageId: `image-${index}`,
        metadataCommentJson: metadata(prompt, ''),
        imageType: 'image/png',
        image: new Uint8Array([index]),
        thumbnail: new Uint8Array([index]),
        createdAt: 10 + index
      })
    }

    const tags = await backend.loadTagSummaries(sessionId)
    expect(tags).toContainEqual({
      text: 'cat',
      normalizedText: 'cat',
      type: 'generic',
      imageCount: 2
    })
    expect(tags.every((tag) => !('imageIds' in tag))).toBe(true)
    await expect(
      backend.loadTagImageIds({ sessionId, type: 'generic', text: 'cat' })
    ).resolves.toEqual(['image-1', 'image-0'])
    await expect(
      backend.loadTagImageIds({ sessionId, type: 'chara', text: 'cat' })
    ).resolves.toEqual([])
  })

  it('does not serve stale cached category assignments for image-id thumbnail loads', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'cached-category-image',
      metadataCommentJson: metadata(),
      imageType: 'image/png',
      image: new Uint8Array([1]),
      thumbnail: new Uint8Array([2]),
      createdAt: 10
    })
    const category = await backend.addCategory({ sessionId: session.id, title: 'Favorites' })

    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        imageIds: ['cached-category-image'],
        limit: 1
      })
    ).resolves.toMatchObject({ items: [{ categories: [] }] })

    await backend.assignCategory({
      sessionId: session.id,
      imageId: 'cached-category-image',
      categoryId: category.categoryId
    })
    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        imageIds: ['cached-category-image'],
        limit: 1
      })
    ).resolves.toMatchObject({
      items: [{ categories: [{ id: category.categoryId, title: 'Favorites' }] }]
    })

    await backend.deleteCategory({ sessionId: session.id, categoryId: category.categoryId })
    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        imageIds: ['cached-category-image'],
        limit: 1
      })
    ).resolves.toMatchObject({ items: [{ categories: [] }] })
  })

  it('rebuilds tags in exclusive maintenance mode and lets a queued close win afterwards', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'rebuild-tags-image',
      metadataCommentJson: metadata('rebuildable tag'),
      imageType: 'image/png',
      image: new Uint8Array([1]),
      thumbnail: new Uint8Array([2]),
      createdAt: 10
    })

    const rebuild = backend.rebuildTags({ sessionId: session.id })
    await expect(backend.rebuildTags({ sessionId: session.id })).rejects.toMatchObject({
      code: 'native_failure'
    })
    await expect(
      backend.loadThumbnailPage({ sessionId: session.id, limit: 1 })
    ).resolves.toMatchObject({ total: 1 })
    const close = backend.closeVault(session)

    await expect(rebuild).resolves.toEqual({ rebuiltCount: 2 })
    await expect(close).resolves.toBeUndefined()
    await expect(
      backend.loadThumbnailPage({ sessionId: session.id, limit: 1 })
    ).rejects.toMatchObject({ code: 'closed_session' })
  })

  it('filters tag details and sorts across the full native result set before pagination', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'first-page',
      metadataCommentJson: metadata('zulu prompt', 'zulu character'),
      imageType: 'image/png',
      image: new Uint8Array([1]),
      thumbnail: new Uint8Array([11]),
      createdAt: 30
    })
    await backend.insertImage({
      sessionId: session.id,
      imageId: 'later-page',
      metadataCommentJson: metadata('alpha prompt, distant-match', 'alpha character'),
      imageType: 'image/png',
      image: new Uint8Array([2]),
      thumbnail: new Uint8Array([22]),
      createdAt: 10
    })

    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        limit: 1,
        offset: 0,
        filters: { search: 'distant-match', sort: 'newest' }
      })
    ).resolves.toMatchObject({
      total: 1,
      items: [{ imageId: 'later-page' }]
    })

    // A caption text only filters together with its type.
    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        limit: 1,
        offset: 0,
        filters: { captionText: 'distant-match', sort: 'newest' }
      })
    ).rejects.toMatchObject({ code: 'native_failure' })

    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        limit: 1,
        offset: 0,
        filters: {
          captionType: 'generic',
          captionText: 'distant-match',
          sort: 'newest'
        }
      })
    ).resolves.toMatchObject({
      total: 1,
      items: [{ imageId: 'later-page' }]
    })

    await expect(
      backend.loadThumbnailPage({
        sessionId: session.id,
        limit: 1,
        offset: 0,
        filters: { sort: 'caption_asc' }
      })
    ).resolves.toMatchObject({
      total: 2,
      items: [{ imageId: 'later-page' }],
      nextOffset: 1
    })
  })

  it('runs schema migration in a worker and reports real item counts', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'password', password: 'pw' })

    await backend.insertImage({
      sessionId: session.id,
      imageId: 'image-1',
      metadataCommentJson: metadata(),
      imageType: 'image/png',
      image: new Uint8Array([1]),
      thumbnail: new Uint8Array([2]),
      createdAt: 10
    })
    await backend.insertImage({
      sessionId: session.id,
      imageId: 'image-2',
      metadataCommentJson: metadata('park', 'hero'),
      imageType: 'image/png',
      image: new Uint8Array([3]),
      thumbnail: new Uint8Array([4]),
      createdAt: 20
    })

    const progress: string[] = []
    await expect(
      backend.migrateVaultSchema({ sessionId: session.id, backcompatTarget: null }, (event) => {
        if (event.detail) progress.push(event.detail)
      })
    ).resolves.toMatchObject({
      schemaVersion: 3,
      backcompatTarget: null,
      migrated: true
    })

    expect(progress).toContain('2 of 2 images migrated')
    await expect(
      backend.loadThumbnailPage({ sessionId: session.id, limit: 10 })
    ).resolves.toMatchObject({ total: 2 })
  })

  it('migrates a schema 2 vault to schema 3 and keeps its thumbnails', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const created = await backend.createVault({ vaultPath, lockMode: 'open' })
    const thumbnails = new Map<string, Uint8Array>()
    for (let index = 0; index < 3; index += 1) {
      const imageId = `v2-${index}`
      const thumbnail = new Uint8Array(200 + index).fill(0x40 + index)
      thumbnails.set(imageId, thumbnail)
      await backend.insertImage({
        sessionId: created.id,
        imageId,
        metadataCommentJson: metadata(`scene ${index}`, 'subject'),
        imageType: 'image/png',
        image: new Uint8Array([index, 1, 2]),
        thumbnail,
        createdAt: 10 + index
      })
    }
    await backend.closeVault(created)
    // A clean close leaves one file, so the downgrade sees every row.
    downgradeToSchema2(vaultPath)

    const opened = await backend.openVault({ vaultPath })
    expect(opened).toMatchObject({ schemaVersion: 2, needsMigration: true })
    const expectThumbnails = async (sessionId: string): Promise<void> => {
      const page = await backend.loadThumbnailPage({ sessionId, limit: 10 })
      expect(page.total).toBe(3)
      const loaded = new Map<string, Uint8Array>()
      for (const item of page.items) {
        const { data } = await backend.loadThumbnail({ sessionId, imageId: item.imageId })
        loaded.set(item.imageId, new Uint8Array(data))
      }
      expect(loaded).toEqual(thumbnails)
    }
    // Reads fall back to images.thumbnail until the migration moves them.
    await expectThumbnails(opened.id)

    await expect(
      backend.migrateVaultSchema({ sessionId: opened.id, backcompatTarget: null })
    ).resolves.toMatchObject({ schemaVersion: 3, migrated: true })
    await expectThumbnails(opened.id)
    await backend.closeVault(opened)

    const db = new DatabaseSync(vaultPath, { readOnly: true })
    try {
      expect(db.prepare('SELECT COUNT(*) AS n FROM image_thumbnails').get()).toEqual({ n: 3 })
      expect(
        db.prepare('SELECT COUNT(*) AS n FROM images WHERE length(thumbnail) > 0').get()
      ).toEqual({ n: 0 })
    } finally {
      db.close()
    }
    const reopened = await backend.openVault({ vaultPath })
    expect(reopened).toMatchObject({ schemaVersion: 3, needsMigration: false })
    await expectThumbnails(reopened.id)
    await backend.closeVault(reopened)
  })

  it.skipIf(process.platform === 'win32' || process.getuid?.() === 0)(
    'reports a read-only schema 2 vault as read_only_vault, not a native failure',
    async () => {
      const vaultPath = await tempVaultPath()
      const backend = new NativeVaultBackend()
      await backend.closeVault(await backend.createVault({ vaultPath, lockMode: 'open' }))
      downgradeToSchema2(vaultPath)
      await chmod(vaultPath, 0o444)

      await expect(backend.openVault({ vaultPath })).rejects.toMatchObject({
        code: 'read_only_vault',
        message: naivaultErrorMessages.read_only_vault
      })
      await chmod(vaultPath, 0o644)
      await expect(backend.openVault({ vaultPath })).resolves.toMatchObject({
        schemaVersion: 2,
        needsMigration: true
      })
      await backend.closeVault()
    }
  )

  it('counts commits still in the write-ahead log in the open vault size', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    const image = new Uint8Array(256 * 1024).fill(0x5a)
    for (let index = 0; index < 8; index += 1) {
      await backend.insertImage({
        sessionId: session.id,
        imageId: `wal-${index}`,
        metadataCommentJson: metadata(),
        imageType: 'application/octet-stream',
        image,
        thumbnail: new Uint8Array([index]),
        createdAt: index + 1
      })
    }

    // 2 MiB of commits stay in -wal, below the 32 MiB autocheckpoint.
    const wal = await stat(`${vaultPath}-wal`)
    expect(wal.size).toBeGreaterThan(8 * image.byteLength)
    const open = await backend.getVaultCompression({ sessionId: session.id })
    expect(open.currentVaultSize).toBe((await stat(vaultPath)).size + wal.size)
    expect(open.originalVaultSize).toBe(open.currentVaultSize)

    // The clean close folds the log into the main file, which then holds it all.
    await backend.closeVault(session)
    await expect(stat(`${vaultPath}-wal`)).rejects.toMatchObject({ code: 'ENOENT' })
    const closedSize = (await stat(vaultPath)).size
    expect(closedSize).toBeGreaterThan(8 * image.byteLength)
    expect(closedSize).toBeLessThanOrEqual(open.currentVaultSize)
  })

  it('rewrites vault payloads in a background worker and preserves exact bytes', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    const image = new Uint8Array(256 * 1024).fill(0x5a)
    const thumbnail = new Uint8Array(4 * 1024).fill(0x2a)

    for (let index = 0; index < 40; index += 1) {
      await backend.insertImage({
        sessionId: session.id,
        imageId: `compress-${index}`,
        metadataCommentJson: metadata('compressible scene', 'subject'),
        imageType: 'application/octet-stream',
        image,
        thumbnail,
        createdAt: index + 1
      })
    }

    const before = await backend.getVaultCompression({ sessionId: session.id })
    const progress: number[] = []
    let settled = false
    const rewrite = backend
      .compressVault({ sessionId: session.id, algorithm: 'zstd' }, (event) => {
        if (event.state === 'running' && event.processed > 0) progress.push(event.processed)
      })
      .finally(() => {
        settled = true
      })
    const timerFiredWhilePending = await new Promise<boolean>((resolve) => {
      setTimeout(() => resolve(!settled), 5)
    })
    const result = await rewrite

    expect(timerFiredWhilePending).toBe(true)
    expect(progress).toContain(40)
    expect(result).toMatchObject({
      algorithm: 'zstd',
      processed: 40,
      remaining: 0,
      total: 40,
      finalized: true,
      queuedItems: 40,
      originalVaultSize: before.currentVaultSize
    })
    expect(result.queuedBytes).toBeGreaterThan(0)
    expect(result.queueByteBudget).toBeGreaterThanOrEqual(result.queuedBytes ?? 0)
    expect(result.currentVaultSize).toBeLessThan(result.originalVaultSize)
    await expect(
      backend.loadFullImage({ sessionId: session.id, imageId: 'compress-0' })
    ).resolves.toMatchObject({ data: image })
    await expect(
      backend.loadThumbnail({ sessionId: session.id, imageId: 'compress-0' })
    ).resolves.toMatchObject({ data: thumbnail })
  })
})

describe('NativeVaultBackend as a client of its own server', () => {
  async function hostedVault(): Promise<{
    backend: NativeVaultBackend
    sessionId: string
    lan: RemoteVaultBackend
  }> {
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({
      vaultPath: await tempVaultPath(),
      lockMode: 'password',
      password: 'pw'
    })
    // A LAN-style client of the same vault: it authenticates with the vault
    // password and is held to the access policy (read-only by default). The
    // process serves every test's vaults on one port, so it names the vault.
    const { localAddress, mountId } = await backend.getVaultServer()
    const host = await new RemoteVaultBackend(String(localAddress)).describeHost()
    const vaultId = host.vaults.find((vault) => vault.mountId === mountId)?.vaultId
    const lan = new RemoteVaultBackend(String(localAddress), { vaultId })
    await lan.connect({ password: 'pw' })
    return { backend, sessionId: session.id, lan }
  }

  const image = (imageId: string): Omit<InsertImageRequest, 'sessionId'> => ({
    imageId,
    metadataCommentJson: metadata(),
    imageType: 'image/png',
    image: new Uint8Array([1, 2, 3]),
    thumbnail: new Uint8Array([4]),
    createdAt: 10
  })

  it('writes over HTTP and wakes a parked /v1/changes watcher', async () => {
    const { backend, sessionId, lan } = await hostedVault()
    const { cursor } = await lan.waitForChanges()
    const parked = lan.waitForChanges(cursor, 5_000)

    const started = Date.now()
    await backend.insertImage({ sessionId, ...image('woken') })

    await expect(parked).resolves.toMatchObject({ changed: true })
    expect(Date.now() - started).toBeLessThan(2_000)
    await expect(lan.loadThumbnailPage({ sessionId, limit: 10 })).resolves.toMatchObject({
      total: 1
    })
    await lan.closeVault()
    await backend.closeVault({ sessionId })
  })

  it('keeps full access under a restrictive policy that still binds LAN clients', async () => {
    const { backend, sessionId, lan } = await hostedVault()
    await backend.insertImage({ sessionId, ...image('kept') })

    // Read-only LAN default: the LAN client may read but not write.
    await expect(lan.addCategory({ sessionId, title: 'nope' })).rejects.toMatchObject({
      code: 'access_denied'
    })
    await backend.updateVaultServerAccess({ sessionId, defaultAccess: 'none', itemRules: [] })
    await expect(lan.loadThumbnailPage({ sessionId, limit: 10 })).resolves.toMatchObject({
      total: 0
    })

    // The host is the owner: the policy never applies to it.
    await expect(backend.loadThumbnailPage({ sessionId, limit: 10 })).resolves.toMatchObject({
      total: 1
    })
    const { categoryId } = await backend.addCategory({ sessionId, title: 'mine' })
    await expect(
      backend.assignCategory({ sessionId, imageId: 'kept', categoryId })
    ).resolves.toEqual({ assigned: true })
    await expect(backend.loadCategories(sessionId)).resolves.toMatchObject([
      { title: 'mine', imageCount: 1 }
    ])
    await expect(backend.deleteImage({ sessionId, imageId: 'kept' })).resolves.toEqual({
      deleted: true
    })
    await lan.closeVault()
    await backend.closeVault({ sessionId })
  })

  it('keeps its own session while the vault goes on and off the LAN', async () => {
    const { backend, sessionId, lan } = await hostedVault()
    const before = await backend.getVaultServer()

    // Sharing is switched in place: same port, same mount, and the app's own
    // calls never wait for a restart.
    const shared = backend.startVaultServer({ sessionId })
    const write = backend.insertImage({ sessionId, ...image('while-sharing') })
    await expect(shared).resolves.toMatchObject({
      lanEnabled: true,
      port: before.port,
      mountId: before.mountId
    })
    await expect(write).resolves.toEqual({ imageId: 'while-sharing' })

    // Off the LAN, LAN sessions end; the app keeps going.
    await expect(backend.stopVaultServer()).resolves.toMatchObject({
      lanEnabled: false,
      mountId: before.mountId
    })
    await expect(backend.loadThumbnailPage({ sessionId, limit: 10 })).resolves.toMatchObject({
      total: 1
    })
    await lan.closeVault()
    await backend.closeVault({ sessionId })
  })
})

function createPngWithComment(comment: string): Uint8Array {
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(1, 0)
  ihdr.writeUInt32BE(1, 4)
  ihdr[8] = 8
  ihdr[9] = 2

  return Buffer.concat([
    signature,
    chunk('IHDR', ihdr),
    chunk('tEXt', Buffer.from(`Comment\0${comment}`, 'utf8')),
    chunk('IDAT', deflateSync(Buffer.from([0, 0, 0, 0]))),
    chunk('IEND', Buffer.alloc(0))
  ])
}

function chunk(type: string, data: Buffer): Buffer {
  const length = Buffer.alloc(4)
  length.writeUInt32BE(data.length, 0)
  const chunkType = Buffer.from(type, 'latin1')
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(Buffer.concat([chunkType, data])), 0)
  return Buffer.concat([length, chunkType, data, crc])
}

function crc32(buffer: Buffer): number {
  let crc = 0xffffffff
  for (const byte of buffer) {
    crc ^= byte
    for (let index = 0; index < 8; index += 1) {
      crc = crc & 1 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1
    }
  }
  return (crc ^ 0xffffffff) >>> 0
}
