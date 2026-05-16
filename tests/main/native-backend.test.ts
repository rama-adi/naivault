import { mkdtemp, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { afterEach, describe, expect, it } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'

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

async function tempVaultPath(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-test-'))
  tempDirs.push(dir)
  return join(dir, 'vault.naivl')
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) await rm(dir, { recursive: true, force: true })
  }
})

describe('NativeVaultBackend temp vault slice', () => {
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
    expect(page.items[0]?.thumbnail).toEqual(new Uint8Array([9, 8, 7]))
    expect(page.items[0]?.captions.map((caption) => caption.text).sort()).toEqual([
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
    await expect(backend.loadCaptions(session.id)).resolves.toHaveLength(3)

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
})
