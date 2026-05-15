import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { deflateSync } from 'node:zlib'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import type { Category, VaultSession } from '../../src/shared'

export const fixturePassword = 'fixture-password'

export interface LocalVaultFixtureOptions {
  imageCount: number
  name?: string
  lockMode?: 'open' | 'password'
}

export interface LocalVaultFixture {
  backend: NativeVaultBackend
  session: VaultSession
  vaultPath: string
  tempDir: string
  imageIds: string[]
  categories: {
    favorites: Category
    landscapes: Category
    portraits: Category
  }
  cleanup: () => Promise<void>
}

export async function createLocalVaultFixture(
  options: LocalVaultFixtureOptions
): Promise<LocalVaultFixture> {
  const name = options.name ?? 'fixture'
  const lockMode = options.lockMode ?? 'open'
  const tempDir = await mkdtemp(join(tmpdir(), `naivault-${name}-`))
  const vaultPath = join(tempDir, `${name}.naivl`)
  const backend = new NativeVaultBackend()
  const session = await backend.createVault({
    vaultPath,
    lockMode,
    password: lockMode === 'password' ? fixturePassword : undefined
  })

  const favoritesId = await backend.addCategory({ sessionId: session.id, title: 'Favorites' })
  const landscapesId = await backend.addCategory({ sessionId: session.id, title: 'Landscapes' })
  const portraitsId = await backend.addCategory({ sessionId: session.id, title: 'Portraits' })
  const categories = {
    favorites: { id: favoritesId.categoryId, title: 'Favorites' },
    landscapes: { id: landscapesId.categoryId, title: 'Landscapes' },
    portraits: { id: portraitsId.categoryId, title: 'Portraits' }
  }

  const imageIds: string[] = []
  const baseCreatedAt = Date.UTC(2026, 0, 15, 12, 0, 0) / 1000
  for (let index = 0; index < options.imageCount; index += 1) {
    const imageId = deterministicImageId(index)
    const png = createNovelAiPng(index, 48, 48)
    const thumbnail = createNovelAiPng(index, 16, 16)
    await backend.insertImage({
      sessionId: session.id,
      imageId,
      metadataCommentJson: metadataCommentJson(index),
      imageType: 'image/png',
      image: png,
      thumbnail,
      createdAt: baseCreatedAt - index * 60
    })
    imageIds.push(imageId)

    if (index % 2 === 0) {
      await backend.assignCategory({
        sessionId: session.id,
        imageId,
        categoryId: categories.favorites.id
      })
    }
    if (index % 3 === 0) {
      await backend.assignCategory({
        sessionId: session.id,
        imageId,
        categoryId: categories.landscapes.id
      })
    }
    if (index % 5 === 0) {
      await backend.assignCategory({
        sessionId: session.id,
        imageId,
        categoryId: categories.portraits.id
      })
    }
  }

  return {
    backend,
    session,
    vaultPath,
    tempDir,
    imageIds,
    categories,
    cleanup: async () => {
      await backend.closeVault(session)
      await rm(tempDir, { recursive: true, force: true })
    }
  }
}

export async function writeNovelAiPngFixture(filePath: string, index = 0): Promise<void> {
  await writeFile(filePath, createNovelAiPng(index, 32, 32))
}

export function deterministicImageId(index: number): string {
  return `fixture-image-${String(index).padStart(4, '0')}`
}

export function metadataCommentJson(index: number): string {
  const family = index % 2 === 0 ? 'aurora' : 'ember'
  const scene = index % 3 === 0 ? 'landscape' : 'studio'
  const marker = index === 37 ? 'benchmark-special' : `fixture-${index}`
  return JSON.stringify({
    prompt: `${family}, ${scene}, ${marker}`,
    uc: 'low quality, blurry',
    seed: 1000 + index,
    steps: 28,
    width: 48,
    height: 48,
    sampler: 'k_euler',
    scale: 5,
    prompt_structure: {
      caption: {
        base_caption: `${family}, ${scene}, ${marker}`,
        char_captions: [{ char_caption: index % 5 === 0 ? 'solo portrait' : 'background detail' }]
      }
    }
  })
}

function createNovelAiPng(index: number, width: number, height: number): Uint8Array {
  const rgba = Buffer.alloc(width * height * 4)
  for (let pixel = 0; pixel < width * height; pixel += 1) {
    rgba[pixel * 4] = (index * 17 + pixel) % 256
    rgba[pixel * 4 + 1] = (index * 31 + pixel * 2) % 256
    rgba[pixel * 4 + 2] = (index * 47 + pixel * 3) % 256
    rgba[pixel * 4 + 3] = 255
  }
  const scanlines = Buffer.alloc(height * (width * 4 + 1))
  for (let row = 0; row < height; row += 1) {
    const target = row * (width * 4 + 1)
    scanlines[target] = 0
    rgba.copy(scanlines, target + 1, row * width * 4, (row + 1) * width * 4)
  }

  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk('IHDR', ihdr(width, height)),
    pngChunk('tEXt', Buffer.from(`Comment\0${metadataCommentJson(index)}`, 'utf8')),
    pngChunk('IDAT', zlibDeflate(scanlines)),
    pngChunk('IEND', Buffer.alloc(0))
  ])
}

function ihdr(width: number, height: number): Buffer {
  const data = Buffer.alloc(13)
  data.writeUInt32BE(width, 0)
  data.writeUInt32BE(height, 4)
  data[8] = 8
  data[9] = 6
  data[10] = 0
  data[11] = 0
  data[12] = 0
  return data
}

function pngChunk(type: string, data: Buffer): Buffer {
  const typeBuffer = Buffer.from(type, 'latin1')
  const length = Buffer.alloc(4)
  length.writeUInt32BE(data.length, 0)
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(Buffer.concat([typeBuffer, data])), 0)
  return Buffer.concat([length, typeBuffer, data, crc])
}

function crc32(bytes: Buffer): number {
  let crc = 0xffffffff
  for (const byte of bytes) {
    crc ^= byte
    for (let bit = 0; bit < 8; bit += 1) {
      crc = crc & 1 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1
    }
  }
  return (crc ^ 0xffffffff) >>> 0
}

function zlibDeflate(data: Buffer): Buffer {
  return deflateSync(data)
}
