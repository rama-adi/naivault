import { mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { deflateSync } from 'node:zlib'
import { Buffer } from 'node:buffer'
import { describe, expect, it } from 'vitest'
import {
  cleanupBulkIngestFolder,
  attachNovelAiMetadataToPng,
  createBulkIngestFolder,
  extractNovelAiMetadataJson,
  generateThumbnailPayload,
  parseNovelAiMetadata,
  parsePng,
  previewBulkIngestFiles,
  previewImportFile,
  rememberSelectedBulkFolder,
  scanBulkIngestFolder,
  stripNovelAiMetadataFromPng,
  trashBulkIngestSources
} from '../../src/main/naivault/import-support'

describe('import metadata parsing', () => {
  it('scans a chosen folder one level deep and refuses to delete it even with a temp-like name', async () => {
    const folderPath = await mkdtemp(join(tmpdir(), 'naivault-bulk-user-'))
    const png = createPng({ width: 8, height: 8, text: { Comment: '{"prompt":"forest"}' } })
    try {
      await mkdir(join(folderPath, 'nested'))
      await writeFile(join(folderPath, 'root.png'), png)
      await writeFile(join(folderPath, 'nested', 'child.png'), png)
      const result = await scanBulkIngestFolder({ folderPath })
      expect(result.rows.map((row) => row.relativePath)).toEqual(['root.png'])
      await expect(cleanupBulkIngestFolder({ folderPath })).rejects.toBeDefined()
      expect(await readFile(join(folderPath, 'root.png'))).toEqual(png)
    } finally {
      await rm(folderPath, { recursive: true, force: true })
    }
  })

  it('scans temp folders recursively so dragged-in subfolders are included', async () => {
    const folder = await createBulkIngestFolder()
    const png = createPng({ width: 8, height: 8, text: { Comment: '{"prompt":"forest"}' } })
    try {
      await mkdir(join(folder.uploadPath, 'batch'))
      await writeFile(join(folder.uploadPath, 'batch', 'child.png'), png)
      const result = await scanBulkIngestFolder({ folderPath: folder.folderPath })
      expect(result.rows.map((row) => row.relativePath)).toEqual([join('batch', 'child.png')])
    } finally {
      await cleanupBulkIngestFolder({ folderPath: folder.folderPath })
    }
  })

  it('previews picked files once each, including unreadable ones as invalid rows', async () => {
    const folderPath = await mkdtemp(join(tmpdir(), 'naivault-bulk-files-'))
    const png = createPng({ width: 8, height: 8, text: { Comment: '{"prompt":"forest"}' } })
    try {
      await writeFile(join(folderPath, 'a.png'), png)
      await writeFile(join(folderPath, 'broken.png'), Buffer.from('not a png'))
      const result = await previewBulkIngestFiles({
        filePaths: [
          join(folderPath, 'a.png'),
          join(folderPath, 'a.png'),
          join(folderPath, 'broken.png')
        ]
      })
      expect(result.rows.map((row) => [row.relativePath, row.canImport])).toEqual([
        ['a.png', true],
        ['broken.png', false]
      ])
    } finally {
      await rm(folderPath, { recursive: true, force: true })
    }
  })

  it('trashes only supported files directly inside a folder the user chose', async () => {
    const folderPath = await mkdtemp(join(tmpdir(), 'naivault-bulk-trash-'))
    const outside = await mkdtemp(join(tmpdir(), 'naivault-bulk-outside-'))
    const trashed: string[] = []
    const shell = { trashItem: async (path: string) => void trashed.push(path) }
    try {
      await mkdir(join(folderPath, 'nested'))
      await writeFile(join(folderPath, 'a.png'), 'x')
      await writeFile(join(folderPath, 'notes.txt'), 'x')
      await writeFile(join(folderPath, 'nested', 'deep.png'), 'x')
      await writeFile(join(outside, 'b.png'), 'x')

      // A folder that never came from the picker is refused outright.
      await expect(
        trashBulkIngestSources({ folderPath, filePaths: [join(folderPath, 'a.png')] }, shell)
      ).rejects.toMatchObject({ code: 'invalid_import' })

      rememberSelectedBulkFolder(folderPath)
      const result = await trashBulkIngestSources(
        {
          folderPath,
          filePaths: [
            join(folderPath, 'a.png'),
            join(folderPath, 'notes.txt'),
            join(folderPath, 'nested', 'deep.png'),
            join(outside, 'b.png'),
            join(folderPath, 'missing.png')
          ]
        },
        shell
      )
      expect(trashed).toEqual([join(folderPath, 'a.png')])
      expect(result).toEqual({ trashed: [join(folderPath, 'a.png')], failed: 4 })
    } finally {
      await rm(folderPath, { recursive: true, force: true })
      await rm(outside, { recursive: true, force: true })
    }
  })

  it('extracts NovelAI Comment metadata and normalizes preview fields', async () => {
    const metadata = JSON.stringify({
      prompt: 'masterpiece, castle',
      uc: 'low quality',
      seed: 42,
      steps: 28,
      width: 64,
      height: 32,
      sampler: 'k_euler',
      cfg_scale: 6.5,
      prompt_structure: {
        caption: {
          base_caption: 'castle, sky',
          char_captions: [{ char_caption: 'hero, armor' }]
        }
      }
    })
    const png = createPng({ width: 64, height: 32, text: { Comment: metadata } })
    const parsed = parsePng(png)

    expect(parsed.width).toBe(64)
    expect(parsed.height).toBe(32)
    expect(extractNovelAiMetadataJson(parsed.text)).toBe(metadata)
    expect(parseNovelAiMetadata(metadata)).toMatchObject({
      prompt: 'masterpiece, castle',
      negativePrompt: 'low quality',
      seed: 42,
      steps: 28,
      sampler: 'k_euler',
      cfgScale: 6.5
    })
  })

  it('preserves NovelAI v4 per-character prompts and undesired content', () => {
    const metadata = JSON.stringify({
      prompt: '2boys, park, ice cream cart',
      uc: 'blurry, lowres',
      v4_prompt: {
        caption: {
          base_caption: '2boys, park, ice cream cart',
          char_captions: [
            {
              char_caption: 'kagamine len, mutual#hand holding',
              centers: [{ x: 0.5, y: 0.5 }]
            },
            {
              char_caption: 'kaito (vocaloid), holding ice cream, mutual#hand holding',
              centers: [{ x: 0.7, y: 0.5 }]
            }
          ]
        },
        use_coords: false,
        use_order: true,
        legacy_uc: false
      },
      v4_negative_prompt: {
        caption: {
          base_caption: 'blurry, lowres',
          char_captions: [
            { char_caption: 'bad hands', centers: [{ x: 0.5, y: 0.5 }] },
            { char_caption: 'melted ice cream', centers: [{ x: 0.7, y: 0.5 }] }
          ]
        },
        use_coords: false,
        use_order: false,
        legacy_uc: false
      }
    })

    expect(parseNovelAiMetadata(metadata)).toMatchObject({
      prompt: '2boys, park, ice cream cart',
      undesiredContent: 'blurry, lowres',
      characterPrompts: [
        {
          index: 0,
          prompt: 'kagamine len, mutual#hand holding',
          undesiredContent: 'bad hands'
        },
        {
          index: 1,
          prompt: 'kaito (vocaloid), holding ice cream, mutual#hand holding',
          undesiredContent: 'melted ice cream'
        }
      ]
    })
  })

  it('can strip and reattach PNG NovelAI metadata to avoid duplicate vault storage', () => {
    const metadata = JSON.stringify({ prompt: 'compact storage', uc: 'low quality' })
    const png = createPng({ width: 16, height: 16, text: { Comment: metadata } })

    const stripped = stripNovelAiMetadataFromPng(png, metadata)
    expect(stripped.byteLength).toBeLessThan(png.byteLength)
    expect(extractNovelAiMetadataJson(parsePng(stripped).text)).toBeNull()

    const restored = attachNovelAiMetadataToPng(stripped, metadata)
    expect(extractNovelAiMetadataJson(parsePng(restored).text)).toBe(metadata)
    expect(restored.byteLength).toBe(png.byteLength)
  })

  it('previews PNG description JSON and generates a deterministic thumbnail payload', async () => {
    const dir = await mkdir(join(tmpdir(), `naivault-import-${Date.now()}`), { recursive: true })
    const filePath = join(dir, 'description.png')
    const metadata = JSON.stringify({ prompt: 'forest, river', width: 8, height: 8, steps: 12 })
    const png = createPng({ width: 8, height: 8, text: { Description: metadata } })
    await writeFile(filePath, png)

    const preview = await previewImportFile(filePath)
    expect(preview.canImport).toBe(true)
    expect(preview.metadata?.prompt).toBe('forest, river')
    expect(preview.thumbnail).toEqual(
      await generateThumbnailPayload(png, 'image/png', { width: 8, height: 8 })
    )
    expect(preview.thumbnail?.byteLength).toBeLessThan(png.byteLength)
    expect(preview.metadataCommentJson).toBe(metadata)
  })

  it('keeps the event loop available while resizing a large PNG', async () => {
    const dimensions = { width: 4096, height: 4096 }
    const png = createPng({ ...dimensions, text: {} })
    const eventLoopTurn = new Promise<string>((resolve) =>
      setImmediate(() => resolve('event-loop'))
    )
    const thumbnail = generateThumbnailPayload(png, 'image/png', dimensions)
    expect(await Promise.race([thumbnail.then(() => 'thumbnail'), eventLoopTurn])).toBe(
      'event-loop'
    )
    expect(parsePng(await thumbnail)).toMatchObject({ width: 384, height: 384 })
  })

  it('owns image bytes while native thumbnail work is pending', async () => {
    const dimensions = { width: 64, height: 32 }
    const png = createPng({ ...dimensions, text: {} })
    const thumbnail = generateThumbnailPayload(png, 'image/png', dimensions)
    png.fill(0)
    expect(parsePng(await thumbnail)).toMatchObject(dimensions)
  })

  it('rejects invalid PNG bytes from the async native task', async () => {
    await expect(
      generateThumbnailPayload(new Uint8Array(32), 'image/png', { width: 8, height: 8 })
    ).rejects.toThrow('decode png failed')
  })

  it('rejects PNG images without NovelAI metadata', async () => {
    const dir = await mkdir(join(tmpdir(), `naivault-import-empty-${Date.now()}`), {
      recursive: true
    })
    const filePath = join(dir, 'empty.png')
    await writeFile(filePath, createPng({ width: 4, height: 4, text: {} }))

    const preview = await previewImportFile(filePath)
    expect(preview.canImport).toBe(false)
    expect(preview.error).toContain('NovelAI')
  })
})

describe('bulk ingest temp folder scanning', () => {
  it('scans supported extensions recursively sorted by relative path and marks HEIC limitation', async () => {
    const folder = await createBulkIngestFolder()
    await mkdir(join(folder.uploadPath, 'nested'), { recursive: true })
    await writeFile(
      join(folder.uploadPath, 'b.png'),
      createPng({ width: 4, height: 4, text: { Comment: JSON.stringify({ prompt: 'b' }) } })
    )
    await writeFile(join(folder.uploadPath, 'nested', 'a.heic'), new Uint8Array([1, 2, 3]))
    await writeFile(join(folder.uploadPath, 'ignore.txt'), 'ignore')

    const scan = await scanBulkIngestFolder({ folderPath: folder.folderPath })
    expect(scan.rows.map((row) => row.relativePath)).toEqual(['b.png', 'nested/a.heic'])
    expect(scan.rows[0]).toMatchObject({ canImport: true, supported: true })
    expect(scan.rows[1]).toMatchObject({
      canImport: false,
      supported: true,
      mimeType: 'image/heic'
    })
    expect(scan.rows[1].error).toContain('platform-dependent')

    await expect(cleanupBulkIngestFolder({ folderPath: folder.folderPath })).resolves.toEqual({
      cleaned: true
    })
  })

  it('records non-PNG formats as discovered but blocked from deterministic metadata import', async () => {
    const dir = await mkdir(join(tmpdir(), `naivault-import-formats-${Date.now()}`), {
      recursive: true
    })
    const files = [
      ['photo.jpg', 'image/jpeg', 'Only PNG files with NovelAI metadata can be imported'],
      ['photo.webp', 'image/webp', 'Only PNG files with NovelAI metadata can be imported'],
      ['photo.gif', 'image/gif', 'Only PNG files with NovelAI metadata can be imported'],
      ['photo.bmp', 'image/bmp', 'Only PNG files with NovelAI metadata can be imported'],
      ['photo.tiff', 'image/tiff', 'Only PNG files with NovelAI metadata can be imported'],
      ['photo.heif', 'image/heif', 'platform-dependent']
    ] as const

    for (const [fileName] of files) {
      await writeFile(join(dir, fileName), new Uint8Array([1, 2, 3, 4]))
    }

    for (const [fileName, mimeType, message] of files) {
      const preview = await previewImportFile(join(dir, fileName))
      expect(preview).toMatchObject({
        fileName,
        mimeType,
        canImport: false
      })
      expect(preview.error).toContain(message)
    }
  })
})

function createPng({
  width,
  height,
  text
}: {
  width: number
  height: number
  text: Record<string, string>
}): Buffer {
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8
  ihdr[9] = 2
  const scanlineLength = 1 + width * 3
  const pixels = Buffer.alloc(scanlineLength * height)
  for (let y = 0; y < height; y += 1) {
    const row = y * scanlineLength
    pixels[row] = 0
    for (let x = 0; x < width; x += 1) {
      const offset = row + 1 + x * 3
      pixels[offset] = 64
      pixels[offset + 1] = 128
      pixels[offset + 2] = 192
    }
  }
  const chunks = [
    chunk('IHDR', ihdr),
    ...Object.entries(text).map(([key, value]) =>
      chunk(
        'tEXt',
        Buffer.concat([Buffer.from(key, 'latin1'), Buffer.from([0]), Buffer.from(value)])
      )
    ),
    chunk('IDAT', deflateSync(pixels)),
    chunk('IEND', Buffer.alloc(0))
  ]
  return Buffer.concat([signature, ...chunks])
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
