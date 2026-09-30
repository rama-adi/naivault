import { randomUUID } from 'node:crypto'
import { constants } from 'node:fs'
import { access, copyFile, mkdir, readdir, readFile, rm, stat } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { basename, dirname, extname, join, relative, resolve, sep } from 'node:path'
import { inflateSync } from 'node:zlib'
import { shell, type Shell } from 'electron'
import { createNaiVaultError } from '../../shared/errors'
import { loadNativeModule } from './native-module'
import type {
  BulkIngestCleanupResponse,
  BulkIngestDropFilesRequest,
  BulkIngestDropFilesResponse,
  BulkIngestFolder,
  BulkIngestScanResponse,
  BulkIngestScanRow,
  BulkIngestTrashSourcesRequest,
  BulkIngestTrashSourcesResponse,
  Caption,
  ImportPreview,
  NovelAIMetadata
} from '../../shared/types'

/**
 * A decoded JSON document: exactly the values `JSON.parse` can produce.
 * Field-level shapes are validated against this closed universe by the
 * json* decoders below instead of probing representations ad hoc.
 */
export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue }

const PNG_SIGNATURE = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10])
const temporaryBulkFolders = new Set<string>()
/** Folders the user picked in the native dialog; the only places sources may be trashed from. */
const selectedBulkFolders = new Set<string>()
const BULK_FOLDER_NAME = 'UPLOAD IMAGES HERE'
export const THUMBNAIL_MAX_EDGE = 384
export const THUMBNAIL_MAX_BYTES = 512 * 1024

interface NativeImageSupportModule {
  generateThumbnailPayloadAsync(
    image: Uint8Array,
    width: number,
    height: number,
    maxEdge: number,
    maxBytes: number
  ): Promise<Uint8Array>
}

export const supportedBulkExtensions = new Set([
  '.png',
  '.jpg',
  '.jpeg',
  '.webp',
  '.gif',
  '.bmp',
  '.tiff',
  '.tif',
  '.heic',
  '.heif'
])

export async function createBulkIngestFolder(): Promise<BulkIngestFolder> {
  const folderPath = join(tmpdir(), `naivault-bulk-${randomUUID()}`)
  const uploadPath = join(folderPath, BULK_FOLDER_NAME)
  await mkdir(uploadPath, { recursive: true })
  temporaryBulkFolders.add(resolve(folderPath))
  return { folderPath, uploadPath }
}

export async function openBulkIngestFolder(
  request: { folderPath: string },
  electronShell: Pick<Shell, 'openPath'> = shell
): Promise<void> {
  const uploadPath = await resolveUploadPath(request.folderPath)
  const failure = await electronShell.openPath(uploadPath)
  if (failure) throw createNaiVaultError('native_failure', failure)
}

export async function cleanupBulkIngestFolder(request: {
  folderPath: string
}): Promise<BulkIngestCleanupResponse> {
  const folderPath = resolve(request.folderPath)
  if (!temporaryBulkFolders.has(folderPath)) {
    throw createNaiVaultError(
      'invalid_import',
      'Bulk ingest cleanup is limited to NaiVault temp folders.'
    )
  }
  await rm(folderPath, { recursive: true, force: true })
  temporaryBulkFolders.delete(folderPath)
  return { cleaned: true }
}

export function rememberSelectedBulkFolder(folderPath: string): void {
  selectedBulkFolders.add(resolve(folderPath))
}

/**
 * Temp folders are scanned recursively (users drag whole folders into them); a
 * user-chosen import folder is scanned one level deep so sibling projects are never swept in.
 */
export async function scanBulkIngestFolder(request: {
  folderPath: string
}): Promise<BulkIngestScanResponse> {
  const uploadPath = await resolveUploadPath(request.folderPath)
  const recursive = temporaryBulkFolders.has(resolve(request.folderPath))
  const filePaths = await collectSupportedFiles(uploadPath, recursive)
  return {
    folderPath: request.folderPath,
    rows: await previewBulkRows(filePaths, (filePath) => relative(uploadPath, filePath))
  }
}

/** Previews individually picked files with the same row shape as a folder scan. */
export async function previewBulkIngestFiles(request: {
  filePaths: string[]
}): Promise<BulkIngestScanResponse> {
  const filePaths = [...new Set(request.filePaths.map((filePath) => resolve(filePath)))]
  return {
    folderPath: '',
    rows: await previewBulkRows(filePaths, (filePath) => basename(filePath))
  }
}

async function previewBulkRows(
  filePaths: string[],
  label: (filePath: string) => string
): Promise<BulkIngestScanRow[]> {
  const rows: BulkIngestScanRow[] = []
  let nextFile = 0
  // Bound concurrent reads and native decodes: folders can contain thousands
  // of images, and queuing them all retains every input buffer at once.
  const previewNextFile = async (): Promise<void> => {
    while (nextFile < filePaths.length) {
      const filePath = filePaths[nextFile++]
      const preview = await previewImportFile(filePath)
      rows.push({
        ...preview,
        relativePath: label(filePath),
        supported: supportedBulkExtensions.has(extname(filePath).toLowerCase())
      })
    }
  }
  await Promise.all(Array.from({ length: Math.min(4, filePaths.length) }, previewNextFile))
  return rows.sort((first, second) => first.relativePath.localeCompare(second.relativePath))
}

/**
 * Moves imported source images to the OS trash (recoverable, never a hard delete). Only
 * supported image files directly inside a folder the user picked in the native dialog
 * qualify; anything else is counted as failed and left untouched.
 */
export async function trashBulkIngestSources(
  request: BulkIngestTrashSourcesRequest,
  electronShell: Pick<Shell, 'trashItem'> = shell
): Promise<BulkIngestTrashSourcesResponse> {
  const folderPath = resolve(request.folderPath)
  if (!selectedBulkFolders.has(folderPath)) {
    throw createNaiVaultError(
      'invalid_import',
      'Source files can only be removed from a folder chosen for import.'
    )
  }
  const trashed: string[] = []
  let failed = 0
  for (const candidate of request.filePaths) {
    const filePath = resolve(candidate)
    try {
      const eligible =
        dirname(filePath) === folderPath &&
        supportedBulkExtensions.has(extname(filePath).toLowerCase()) &&
        (await stat(filePath)).isFile()
      if (!eligible) {
        failed += 1
        continue
      }
      await electronShell.trashItem(filePath)
      trashed.push(filePath)
    } catch {
      failed += 1
    }
  }
  return { trashed, failed }
}

export async function previewImportFile(filePath: string): Promise<ImportPreview> {
  const resolvedFilePath = resolve(filePath)
  const fileName = basename(resolvedFilePath)
  const extension = extname(resolvedFilePath).toLowerCase()

  try {
    const fileStats = await stat(resolvedFilePath)
    if (!fileStats.isFile()) {
      return invalidPreview(resolvedFilePath, fileName, 'Selected path is not a file.')
    }

    if (extension !== '.png') {
      const mimeType = mimeTypeForExtension(extension)
      return invalidPreview(
        resolvedFilePath,
        fileName,
        heicLimitation(extension) ??
          'Only PNG files with NovelAI metadata can be imported in this slice.',
        mimeType,
        fileStats.mtime
      )
    }

    const image = await readFile(resolvedFilePath)
    const png = parsePng(image)
    const metadataCommentJson = extractNovelAiMetadataJson(png.text)
    if (!metadataCommentJson) {
      return invalidPreview(
        resolvedFilePath,
        fileName,
        'PNG does not contain a NovelAI Comment or description JSON field.',
        'image/png',
        fileStats.mtime,
        png.width,
        png.height
      )
    }

    const metadata = parseNovelAiMetadata(metadataCommentJson)
    const captions = captionsFromMetadata(metadata)
    const thumbnail = await generateThumbnailPayload(image, 'image/png', png)

    return {
      filePath: resolvedFilePath,
      fileName,
      mimeType: 'image/png',
      width: png.width,
      height: png.height,
      createdAt: fileStats.mtime.toISOString(),
      metadataCommentJson,
      metadata,
      captions,
      thumbnail,
      canImport: true
    }
  } catch (error) {
    return invalidPreview(
      resolvedFilePath,
      fileName,
      error instanceof Error ? error.message : 'Unable to preview import.'
    )
  }
}

export async function readImportImageForInsert(filePath: string): Promise<{
  preview: ImportPreview
  image: Uint8Array
  thumbnail: Uint8Array
  imageType: string
  metadataCommentJson: string
  createdAt?: number
}> {
  const preview = await previewImportFile(filePath)
  if (
    !preview.canImport ||
    !preview.metadataCommentJson ||
    !preview.thumbnail ||
    !preview.mimeType
  ) {
    throw createNaiVaultError('missing_metadata', preview.error)
  }

  const image = new Uint8Array(await readFile(preview.filePath))
  return {
    preview,
    image,
    thumbnail: preview.thumbnail,
    imageType: preview.mimeType,
    metadataCommentJson: preview.metadataCommentJson,
    createdAt: preview.createdAt
      ? Math.floor(new Date(preview.createdAt).getTime() / 1000)
      : undefined
  }
}

export function parseNovelAiMetadata(commentJson: string): NovelAIMetadata {
  // SAFETY: the comment chunk is a NovelAI metadata JSON document and
  // JSON.parse yields exactly that data model; every field read below goes
  // through the json* decoders, which validate against the closed JsonValue
  // universe before use.
  const parsed = JSON.parse(commentJson) as Record<string, JsonValue>
  const camel = camelizeKeys(parsed)
  const promptStructure = objectValue(camel['promptStructure']) ?? objectValue(camel['v4Prompt'])
  const negativePromptStructure =
    objectValue(camel['negativePromptStructure']) ?? objectValue(camel['v4NegativePrompt'])
  const undesiredContent =
    baseCaptionFromStructure(negativePromptStructure) ?? stringValue(camel['uc'])
  const negativePrompt = stringValue(camel['negativePrompt']) ?? undesiredContent
  const cfgScale = numberValue(camel['cfgScale']) ?? numberValue(camel['scale'])

  return {
    prompt: stringValue(camel['prompt']),
    negativePrompt,
    uc: stringValue(camel['uc']),
    undesiredContent,
    characterPrompts: characterPromptsFromStructures(promptStructure, negativePromptStructure),
    seed: numberValue(camel['seed']) ?? stringValue(camel['seed']),
    steps: numberValue(camel['steps']),
    width: numberValue(camel['width']),
    height: numberValue(camel['height']),
    sampler: stringValue(camel['sampler']),
    scale: numberValue(camel['scale']),
    cfgScale,
    requestType: stringValue(camel['requestType']),
    signedHash: stringValue(camel['signedHash']),
    // SAFETY: promptStructure is the validated object decoder result for the
    // metadata's prompt-structure field; NovelAIPromptStructure models that
    // same field with permissive optional properties.
    promptStructure: promptStructure as NovelAIMetadata['promptStructure'],
    referenceInformationExtractedMultiple: arrayValue(
      camel['referenceInformationExtractedMultiple']
    ),
    referenceStrengthMultiple: arrayValue(camel['referenceStrengthMultiple']),
    directorReferenceStrength: numberValue(camel['directorReferenceStrength']),
    controlnetStrength: numberValue(camel['controlnetStrength']),
    loraUnetWeights: arrayValue(camel['loraUnetWeights']),
    loraClipWeights: arrayValue(camel['loraClipWeights']),
    version: numberValue(camel['version']) ?? stringValue(camel['version']),
    extra: parsed
  }
}

export interface ParsedPng {
  width: number
  height: number
  text: Map<string, string>
}

export function parsePng(buffer: Uint8Array): ParsedPng {
  const bytes = Buffer.from(buffer.buffer, buffer.byteOffset, buffer.byteLength)
  if (bytes.length < 24 || !bytes.subarray(0, PNG_SIGNATURE.length).equals(PNG_SIGNATURE)) {
    throw createNaiVaultError('invalid_import', 'File is not a PNG image.')
  }

  let offset = PNG_SIGNATURE.length
  let width = 0
  let height = 0
  const text = new Map<string, string>()

  while (offset + 12 <= bytes.length) {
    const length = bytes.readUInt32BE(offset)
    const type = bytes.toString('latin1', offset + 4, offset + 8)
    const dataStart = offset + 8
    const dataEnd = dataStart + length
    if (dataEnd + 4 > bytes.length) break
    const data = bytes.subarray(dataStart, dataEnd)

    if (type === 'IHDR') {
      width = data.readUInt32BE(0)
      height = data.readUInt32BE(4)
    } else if (type === 'tEXt') {
      const separator = data.indexOf(0)
      if (separator > 0) {
        text.set(data.toString('latin1', 0, separator), data.toString('utf8', separator + 1))
      }
    } else if (type === 'zTXt') {
      const separator = data.indexOf(0)
      if (separator > 0 && data[separator + 1] === 0) {
        text.set(
          data.toString('latin1', 0, separator),
          inflateSync(data.subarray(separator + 2)).toString('utf8')
        )
      }
    } else if (type === 'iTXt') {
      const entry = parseInternationalText(data)
      if (entry) text.set(entry.keyword, entry.value)
    } else if (type === 'IEND') {
      break
    }

    offset = dataEnd + 4
  }

  if (!width || !height) {
    throw createNaiVaultError('invalid_import', 'PNG is missing dimensions.')
  }

  return { width, height, text }
}

export function extractNovelAiMetadataJson(text: Map<string, string>): string | null {
  const candidates = ['Comment', 'comment', 'Description', 'description', 'parameters']
  for (const key of candidates) {
    const value = text.get(key)?.trim()
    if (value && looksLikeJsonObject(value)) return value
  }
  for (const value of text.values()) {
    const trimmed = value.trim()
    if (looksLikeJsonObject(trimmed) && /"prompt"|"prompt_structure"|"v4_prompt"/.test(trimmed)) {
      return trimmed
    }
  }
  return null
}

export function stripNovelAiMetadataFromPng(image: Uint8Array, metadataJson: string): Uint8Array {
  return rewritePngTextChunks(image, (type, data) => {
    if (!isPngTextChunk(type)) return data
    const entry = pngTextEntry(type, data)
    if (!entry) return data
    if (entry.value.trim() !== metadataJson.trim()) return data
    return null
  })
}

export function attachNovelAiMetadataToPng(image: Uint8Array, metadataJson: string): Uint8Array {
  try {
    const existing = extractNovelAiMetadataJson(parsePng(image).text)
    if (existing?.trim() === metadataJson.trim()) return image
  } catch {
    return image
  }

  const commentChunk = pngChunk(
    'tEXt',
    Buffer.concat([
      Buffer.from('Comment', 'latin1'),
      Buffer.from([0]),
      Buffer.from(metadataJson, 'utf8')
    ])
  )
  return rewritePngTextChunks(image, (type, data) => {
    if (type !== 'IEND') return data
    return Buffer.concat([commentChunk, pngChunk('IEND', data)])
  })
}

export async function generateThumbnailPayload(
  image: Uint8Array,
  mimeType: string,
  dimensions: { width: number; height: number }
): Promise<Uint8Array> {
  if (mimeType !== 'image/png') throw createNaiVaultError('invalid_import')
  if (dimensions.width <= 0 || dimensions.height <= 0) throw createNaiVaultError('invalid_import')

  return toUint8Array(
    await loadNativeModule<NativeImageSupportModule>().generateThumbnailPayloadAsync(
      image,
      dimensions.width,
      dimensions.height,
      THUMBNAIL_MAX_EDGE,
      THUMBNAIL_MAX_BYTES
    )
  )
}

function toUint8Array(value: Uint8Array): Uint8Array {
  return new Uint8Array(value.buffer, value.byteOffset, value.byteLength)
}

export async function dropFilesToBulkIngestFolder(
  request: BulkIngestDropFilesRequest
): Promise<BulkIngestDropFilesResponse> {
  const uploadPath = await resolveUploadPath(request.folderPath)
  let copied = 0
  let skipped = 0
  for (const sourcePath of request.filePaths) {
    try {
      const resolved = resolve(sourcePath)
      const fileStats = await stat(resolved)
      if (!fileStats.isFile()) {
        skipped += 1
        continue
      }
      if (!supportedBulkExtensions.has(extname(resolved).toLowerCase())) {
        skipped += 1
        continue
      }
      const destination = join(uploadPath, basename(resolved))
      await copyFile(resolved, destination)
      copied += 1
    } catch {
      skipped += 1
    }
  }
  return { copied, skipped }
}

async function resolveUploadPath(folderPath: string): Promise<string> {
  const resolved = resolve(folderPath)
  const uploadPath = temporaryBulkFolders.has(resolved)
    ? join(resolved, BULK_FOLDER_NAME)
    : resolved
  await access(uploadPath, constants.R_OK)
  return uploadPath
}

async function collectSupportedFiles(folderPath: string, recursive: boolean): Promise<string[]> {
  const entries = await readdir(folderPath, { withFileTypes: true })
  const files = await Promise.all(
    entries.map(async (entry): Promise<string[]> => {
      const childPath = join(folderPath, entry.name)
      if (entry.isDirectory()) return recursive ? collectSupportedFiles(childPath, true) : []
      if (entry.isFile() && supportedBulkExtensions.has(extname(entry.name).toLowerCase())) {
        return [childPath]
      }
      return []
    })
  )
  return files.flat().sort((first, second) => first.localeCompare(second))
}

function invalidPreview(
  filePath: string,
  fileName: string,
  error: string,
  mimeType?: string,
  modifiedAt?: Date,
  width?: number,
  height?: number
): ImportPreview {
  return {
    filePath,
    fileName,
    mimeType,
    width,
    height,
    createdAt: modifiedAt?.toISOString(),
    metadata: null,
    captions: [],
    canImport: false,
    error
  }
}

function mimeTypeForExtension(extension: string): string | undefined {
  switch (extension) {
    case '.png':
      return 'image/png'
    case '.jpg':
    case '.jpeg':
      return 'image/jpeg'
    case '.webp':
      return 'image/webp'
    case '.gif':
      return 'image/gif'
    case '.bmp':
      return 'image/bmp'
    case '.tiff':
    case '.tif':
      return 'image/tiff'
    case '.heic':
      return 'image/heic'
    case '.heif':
      return 'image/heif'
    default:
      return undefined
  }
}

function heicLimitation(extension: string): string | null {
  if (extension !== '.heic' && extension !== '.heif') return null
  return 'HEIC/HEIF files are discovered for parity, but metadata preview/import is platform-dependent and not enabled in deterministic tests.'
}

function parseInternationalText(data: Buffer): { keyword: string; value: string } | null {
  const keywordEnd = data.indexOf(0)
  if (keywordEnd <= 0 || keywordEnd + 5 > data.length) return null
  const compressionFlag = data[keywordEnd + 1]
  const compressionMethod = data[keywordEnd + 2]
  let cursor = keywordEnd + 3
  const languageEnd = data.indexOf(0, cursor)
  if (languageEnd < 0) return null
  cursor = languageEnd + 1
  const translatedEnd = data.indexOf(0, cursor)
  if (translatedEnd < 0) return null
  cursor = translatedEnd + 1
  const valueBytes = data.subarray(cursor)
  const value =
    compressionFlag === 1 && compressionMethod === 0
      ? inflateSync(valueBytes).toString('utf8')
      : valueBytes.toString('utf8')
  return { keyword: data.toString('latin1', 0, keywordEnd), value }
}

function rewritePngTextChunks(
  image: Uint8Array,
  visitor: (type: string, data: Buffer) => Buffer | null
): Uint8Array {
  const bytes = Buffer.from(image.buffer, image.byteOffset, image.byteLength)
  if (
    bytes.length < PNG_SIGNATURE.length ||
    !bytes.subarray(0, PNG_SIGNATURE.length).equals(PNG_SIGNATURE)
  ) {
    return image
  }

  const chunks: Buffer[] = [PNG_SIGNATURE]
  let offset = PNG_SIGNATURE.length
  while (offset + 12 <= bytes.length) {
    const length = bytes.readUInt32BE(offset)
    const type = bytes.toString('latin1', offset + 4, offset + 8)
    const dataStart = offset + 8
    const dataEnd = dataStart + length
    if (dataEnd + 4 > bytes.length) return image
    const data = bytes.subarray(dataStart, dataEnd)
    const next = visitor(type, data)
    if (next) {
      if (type === 'IEND' && next.length > data.length) {
        chunks.push(next)
      } else {
        chunks.push(pngChunk(type, next))
      }
    }
    offset = dataEnd + 4
    if (type === 'IEND') break
  }

  return toUint8Array(Buffer.concat(chunks))
}

function isPngTextChunk(type: string): boolean {
  return type === 'tEXt' || type === 'zTXt' || type === 'iTXt'
}

function pngTextEntry(type: string, data: Buffer): { keyword: string; value: string } | null {
  if (type === 'tEXt') {
    const separator = data.indexOf(0)
    if (separator <= 0) return null
    return {
      keyword: data.toString('latin1', 0, separator),
      value: data.toString('utf8', separator + 1)
    }
  }
  if (type === 'zTXt') {
    const separator = data.indexOf(0)
    if (separator <= 0 || data[separator + 1] !== 0) return null
    return {
      keyword: data.toString('latin1', 0, separator),
      value: inflateSync(data.subarray(separator + 2)).toString('utf8')
    }
  }
  if (type === 'iTXt') return parseInternationalText(data)
  return null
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

function looksLikeJsonObject(value: string): boolean {
  return value.startsWith('{') && value.endsWith('}')
}

function captionsFromMetadata(metadata: NovelAIMetadata): Caption[] {
  const captions: Caption[] = []
  const baseCaption =
    stringValue(metadata.promptStructure?.caption?.caption) ??
    stringValue(metadata.promptStructure?.caption?.base_caption) ??
    metadata.prompt
  if (baseCaption) captions.push(createCaption('generic', baseCaption))

  const characters = metadata.promptStructure?.caption?.characters
  if (Array.isArray(characters)) {
    for (const character of characters) {
      const caption = stringValue(character.charCaption) ?? stringValue(character.char_caption)
      if (caption) captions.push(createCaption('chara', caption))
    }
  }

  const charCaptions = metadata.promptStructure?.caption?.charCaptions
  if (Array.isArray(charCaptions)) {
    for (const character of charCaptions) {
      const caption = stringValue(character.charCaption) ?? stringValue(character.char_caption)
      if (caption) captions.push(createCaption('chara', caption))
    }
  }

  return captions
}

function baseCaptionFromStructure(
  structure: Record<string, JsonValue> | undefined
): string | undefined {
  const caption = objectValue(structure?.['caption'])
  return stringValue(caption?.['baseCaption']) ?? stringValue(caption?.['base_caption'])
}

function characterPromptsFromStructures(
  promptStructure: Record<string, JsonValue> | undefined,
  negativePromptStructure: Record<string, JsonValue> | undefined
): NovelAIMetadata['characterPrompts'] {
  const promptCharacters = characterRowsFromStructure(promptStructure)
  const negativeCharacters = characterRowsFromStructure(negativePromptStructure)
  return promptCharacters.map((character, index) => ({
    index,
    prompt: stringValue(character['charCaption']) ?? stringValue(character['char_caption']),
    undesiredContent:
      stringValue(negativeCharacters[index]?.['charCaption']) ??
      stringValue(negativeCharacters[index]?.['char_caption']),
    centers: character['centers']
  }))
}

function characterRowsFromStructure(
  structure: Record<string, JsonValue> | undefined
): Record<string, JsonValue>[] {
  const caption = objectValue(structure?.['caption'])
  const rows =
    arrayValue(caption?.['charCaptions']) ??
    arrayValue(caption?.['char_captions']) ??
    arrayValue(caption?.['characters'])
  return rows?.filter(isJsonObject) ?? []
}

/**
 * JSON decoders for the NovelAI metadata document. Each decoder accepts a
 * decoded `JsonValue` and narrows it to a concrete JSON kind without probing
 * representations: objects by their prototype, numbers via the non-coercing
 * Number.isFinite, arrays via Array.isArray.
 */

function isJsonObject(value: JsonValue | undefined): value is Record<string, JsonValue> {
  return (
    value !== null &&
    value !== undefined &&
    !Array.isArray(value) &&
    // JSON.parse only produces plain objects, so on this domain the prototype
    // separates objects from string/number/boolean primitives exactly; the
    // boxed wrappers those primitives auto-create have String/Number/Boolean
    // prototypes instead.
    Object.getPrototypeOf(value) === Object.prototype
  )
}

function isJsonString(value: JsonValue | undefined): value is string {
  return value !== null && value !== undefined && Object.getPrototypeOf(value) === String.prototype
}

function isJsonNumber(value: JsonValue | undefined): value is number {
  // Number.isFinite does not coerce, so on JSON-parsed input it is true
  // exactly for finite numbers (JSON cannot encode NaN or Infinity).
  return Number.isFinite(value)
}

function camelizeKeys(record: Record<string, JsonValue>): Record<string, JsonValue> {
  return Object.fromEntries(
    Object.entries(record).map(([key, entry]) => [snakeToCamel(key), camelizeValue(entry)])
  )
}

function camelizeValue(value: JsonValue): JsonValue {
  if (Array.isArray(value)) return value.map(camelizeValue)
  const record = isJsonObject(value) ? value : undefined
  return record ? camelizeKeys(record) : value
}

function snakeToCamel(value: string): string {
  return value.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase())
}

function stringValue(value: JsonValue | undefined): string | undefined {
  return isJsonString(value) ? value : undefined
}

function numberValue(value: JsonValue | undefined): number | undefined {
  return isJsonNumber(value) ? value : undefined
}

function arrayValue(value: JsonValue | undefined): JsonValue[] | undefined {
  return Array.isArray(value) ? value : undefined
}

function objectValue(value: JsonValue | undefined): Record<string, JsonValue> | undefined {
  return isJsonObject(value) ? value : undefined
}

function createCaption(type: string, text: string): Caption {
  return {
    id: `${type}:${text.trim().toLowerCase()}`,
    imageId: '',
    type,
    text,
    normalizedText: text.trim().toLowerCase()
  }
}

export function isInsideBulkFolder(folderPath: string, candidatePath: string): boolean {
  const parent = resolve(folderPath)
  const candidate = resolve(candidatePath)
  const pathRelative = relative(parent, candidate)
  return pathRelative !== '' && !pathRelative.startsWith(`..${sep}`) && pathRelative !== '..'
}
