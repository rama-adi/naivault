import { deflateSync } from 'node:zlib'

export type Rgb = [number, number, number]

export interface PngSpec {
  width: number
  height: number
  rgb: Rgb
  /** PNG tEXt chunks, e.g. `{ Comment: novelAiComment(3) }`. */
  text?: Record<string, string>
}

/** A small palette so seeded galleries are visibly varied without shipping one PNG per image. */
export const DUMMY_PALETTE: Rgb[] = [
  [106, 156, 255],
  [226, 102, 104],
  [92, 196, 140],
  [240, 190, 80],
  [160, 110, 220],
  [70, 70, 90]
]

const SUBJECTS = ['forest', 'harbor', 'castle', 'desert', 'library', 'rooftop', 'meadow', 'arcade']
const CHARACTERS = ['alice', 'bob', 'carol', 'dave']

/** Deterministic NovelAI-style caption for image `index`. */
export function dummyPrompt(index: number): string {
  const subject = SUBJECTS[index % SUBJECTS.length]
  return `dummy scene ${index}, ${subject}, masterpiece`
}

/** The JSON NovelAI writes into the PNG `Comment` chunk. */
export function novelAiComment(index: number, prompt = dummyPrompt(index)): string {
  return JSON.stringify({
    prompt,
    uc: 'lowres, blurry',
    seed: 1000 + index,
    steps: 28,
    width: 32,
    height: 32,
    sampler: 'k_euler',
    cfg_scale: 6,
    v4_prompt: {
      caption: {
        base_caption: prompt,
        char_captions: [{ char_caption: CHARACTERS[index % CHARACTERS.length] }]
      },
      use_coords: false,
      use_order: true
    }
  })
}

export function createPng(spec: PngSpec): Buffer {
  const { width, height, rgb } = spec
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])
  const rowLength = width * 3 + 1
  const rawRows = Buffer.alloc(rowLength * height)
  for (let row = 0; row < height; row += 1) {
    for (let column = 0; column < width; column += 1) {
      const offset = row * rowLength + 1 + column * 3
      rawRows[offset] = rgb[0]
      rawRows[offset + 1] = rgb[1]
      rawRows[offset + 2] = rgb[2]
    }
  }
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8
  ihdr[9] = 2
  return Buffer.concat([
    signature,
    pngChunk('IHDR', ihdr),
    ...Object.entries(spec.text ?? {}).map(([key, value]) =>
      pngChunk(
        'tEXt',
        Buffer.concat([Buffer.from(key, 'latin1'), Buffer.from([0]), Buffer.from(value)])
      )
    ),
    pngChunk('IDAT', deflateSync(rawRows)),
    pngChunk('IEND', Buffer.alloc(0))
  ])
}

/** A NovelAI export as it would land on disk for bulk import. */
export function novelAiPng(index: number, prompt?: string): Buffer {
  return createPng({
    width: 32,
    height: 32,
    rgb: DUMMY_PALETTE[index % DUMMY_PALETTE.length],
    text: { Comment: novelAiComment(index, prompt) }
  })
}

/** Valid PNG signature and header, then garbage: decoders must reject it. */
export function corruptPng(): Buffer {
  const valid = novelAiPng(0)
  const corrupt = Buffer.from(valid)
  corrupt.fill(0x7f, 33)
  return corrupt
}

function pngChunk(type: string, data: Buffer): Buffer {
  const typeBytes = Buffer.from(type, 'latin1')
  const length = Buffer.alloc(4)
  length.writeUInt32BE(data.length, 0)
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(Buffer.concat([typeBytes, data])), 0)
  return Buffer.concat([length, typeBytes, data, crc])
}

function crc32(buffer: Buffer): number {
  let crc = 0xffffffff
  for (const byte of buffer) {
    crc ^= byte
    for (let bit = 0; bit < 8; bit += 1) crc = crc & 1 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1
  }
  return (crc ^ 0xffffffff) >>> 0
}
