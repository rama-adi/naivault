import { EventEmitter } from 'node:events'
import { existsSync } from 'node:fs'
import { mkdtemp, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { Buffer } from 'node:buffer'
import { deflateSync } from 'node:zlib'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createNaiVaultError } from '../../src/shared/errors'
import type {
  InsertImageRequest,
  NovelAiDownload,
  ThumbnailPage,
  VaultSession
} from '../../src/shared'
import { NovelAiConfigStore } from '../../src/main/naivault/novelai/config-store'
import {
  NovelAiDownloadManager,
  type DownloadDoneEvent,
  type DownloadDoneState,
  type DownloadItemPort
} from '../../src/main/naivault/novelai/download-manager'
import { hardenWebviewAttach } from '../../src/main/naivault/novelai/guest-policy'
import {
  decideNovelAiNavigation,
  isNovelAiDownloadUrl,
  novelAiPageForUrl
} from '../../src/main/naivault/novelai/navigation-policy'
import {
  activeImportTarget,
  captureImportTarget,
  contentImageId,
  createVaultImporter,
  type ImportTarget,
  type ImportedImage,
  type NovelAiVaultPort
} from '../../src/main/naivault/novelai/vault-importer'

const BLOB_URL = 'blob:https://novelai.net/9d1f7c9e-5a2b-4c1d-8e3f-0a1b2c3d4e5f'

let tempRoot: string

beforeEach(async () => {
  tempRoot = await mkdtemp(join(tmpdir(), 'naivault-novelai-test-'))
})

afterEach(async () => {
  await rm(tempRoot, { recursive: true, force: true })
})

describe('NovelAI navigation policy', () => {
  it('confines the guest to image generation and login', () => {
    expect(decideNovelAiNavigation('https://novelai.net/image')).toBe('allow')
    expect(decideNovelAiNavigation('https://novelai.net/image?tab=history')).toBe('allow')
    expect(decideNovelAiNavigation('https://novelai.net/login')).toBe('allow')
    expect(decideNovelAiNavigation('https://novelai.net/stories')).toBe('redirect-home')
    expect(decideNovelAiNavigation('https://novelai.net/imagery')).toBe('redirect-home')
    expect(decideNovelAiNavigation('https://docs.novelai.net/')).toBe('open-external')
    expect(decideNovelAiNavigation('http://novelai.net/image')).toBe('open-external')
    expect(decideNovelAiNavigation('javascript:alert(1)')).toBe('block')
    expect(decideNovelAiNavigation('file:///etc/passwd')).toBe('block')
    expect(decideNovelAiNavigation('not a url')).toBe('block')
  })

  it('keeps each guest on the tool it embeds once that is known', () => {
    expect(decideNovelAiNavigation('https://novelai.net/inspect')).toBe('allow')
    expect(decideNovelAiNavigation('https://novelai.net/inspect', 'inspect')).toBe('allow')
    expect(decideNovelAiNavigation('https://novelai.net/image', 'inspect')).toBe('redirect-home')
    expect(decideNovelAiNavigation('https://novelai.net/inspect', 'image')).toBe('redirect-home')
    expect(decideNovelAiNavigation('https://novelai.net/login', 'inspect')).toBe('allow')
    expect(decideNovelAiNavigation('https://novelai.net/inspector', 'inspect')).toBe(
      'redirect-home'
    )
    expect(novelAiPageForUrl('https://novelai.net/inspect?x=1')).toBe('inspect')
    expect(novelAiPageForUrl('https://novelai.net/login')).toBeNull()
    expect(novelAiPageForUrl('https://novelai.net.evil.example/image')).toBeNull()
  })

  it('only claims downloads NovelAI itself produced', () => {
    expect(isNovelAiDownloadUrl(BLOB_URL)).toBe(true)
    expect(isNovelAiDownloadUrl('https://image.novelai.net/ai/generate-image')).toBe(true)
    expect(isNovelAiDownloadUrl('blob:https://evil.example/1')).toBe(false)
    expect(isNovelAiDownloadUrl('https://novelai.net.evil.example/x.png')).toBe(false)
    expect(isNovelAiDownloadUrl('http://novelai.net/x.png')).toBe(false)
  })
})

describe('webview attach gate', () => {
  interface AttachResult {
    prevented: boolean
    preferences: Record<string, boolean | string>
  }
  const attach = (
    params: Record<string, string>,
    preferences: Record<string, boolean | string> = { preload: '/evil.js', nodeIntegration: true }
  ): AttachResult => {
    let prevented = false
    const event = { preventDefault: () => void (prevented = true) }
    // SAFETY: the gate only calls preventDefault and writes plain webPreferences fields.
    hardenWebviewAttach(event as never, preferences as never, params)
    return { prevented, preferences }
  }

  it('refuses anything but NovelAI in its own partition', () => {
    expect(attach({ partition: 'persist:other', src: 'https://novelai.net/image' }).prevented).toBe(
      true
    )
    expect(attach({ partition: 'persist:novelai', src: 'https://evil.example' }).prevented).toBe(
      true
    )
    expect(
      attach({ partition: 'persist:novelai', src: 'https://novelai.net/stories' }).prevented
    ).toBe(true)
    expect(
      attach({ partition: 'persist:novelai', src: 'https://novelai.net/inspect' }).prevented
    ).toBe(false)
  })

  it('strips preload and forces an isolated, sandboxed guest', () => {
    const { prevented, preferences } = attach({
      partition: 'persist:novelai',
      src: 'https://novelai.net/image'
    })
    expect(prevented).toBe(false)
    expect(preferences).not.toHaveProperty('preload')
    expect(preferences).toMatchObject({
      nodeIntegration: false,
      nodeIntegrationInSubFrames: false,
      contextIsolation: true,
      sandbox: true
    })
  })
})

describe('NovelAI download capture', () => {
  it('saves a NovelAI PNG to a private temp path, imports it, and removes the temp file', async () => {
    const importer = vi.fn(async (): Promise<ImportedImage> => ({
      status: 'imported',
      imageId: 'nai_1'
    }))
    const { manager, updates } = createManager(importer)
    const item = new FakeDownloadItem('image.png', BLOB_URL)

    expect(manager.handle(item)).toBe(true)
    expect(item.savePath?.startsWith(tempRoot)).toBe(true)
    await item.finish(png('first image'))
    await settle(updates, 'image.png')

    expect(importer).toHaveBeenCalledWith(item.savePath, TARGET)
    expect(latest(updates, 'image.png')).toMatchObject({
      state: 'imported',
      sessionId: 'session-1',
      vaultName: 'a.naivl',
      found: 1,
      imported: 1,
      imageIds: ['nai_1']
    })
    expect(await readdir(tempRoot)).toEqual([])
  })

  it('leaves downloads it does not recognise to Chromium', () => {
    const { manager } = createManager(vi.fn())
    const foreign = new FakeDownloadItem('image.png', 'https://evil.example/image.png')
    const document = new FakeDownloadItem('notes.txt', BLOB_URL)

    expect(manager.handle(foreign)).toBe(false)
    expect(manager.handle(document)).toBe(false)
    expect(foreign.savePath).toBeUndefined()
    expect(document.savePath).toBeUndefined()
  })

  it('reports a cancelled download without importing and cleans up', async () => {
    const importer = vi.fn()
    const { manager, updates } = createManager(importer)
    const item = new FakeDownloadItem('image.png', BLOB_URL)
    manager.handle(item)

    await item.finish(null, 'cancelled')
    await vi.waitFor(() => expect(latest(updates, 'image.png')?.state).toBe('cancelled'))
    expect(importer).not.toHaveBeenCalled()
    await vi.waitFor(async () => expect(await readdir(tempRoot)).toEqual([]))
  })

  it('unpacks a bulk ZIP, imports each PNG once, and skips everything else', async () => {
    const seen = new Set<string>()
    const importer = vi.fn(async (filePath: string): Promise<ImportedImage> => {
      const { readFile } = await import('node:fs/promises')
      const id = contentImageId(await readFile(filePath))
      if (seen.has(id)) return { status: 'duplicate', imageId: id }
      seen.add(id)
      return { status: 'imported', imageId: id }
    })
    const { manager, updates } = createManager(importer)
    const item = new FakeDownloadItem('images.zip', BLOB_URL)
    manager.handle(item)

    await item.finish(
      zip([
        ['batch/', Buffer.alloc(0)],
        ['batch/a.png', png('a')],
        ['batch/b.png', png('b')],
        ['batch/a-again.png', png('a')],
        ['readme.txt', Buffer.from('not an image')]
      ])
    )
    await settle(updates, 'images.zip')

    expect(latest(updates, 'images.zip')).toMatchObject({
      kind: 'archive',
      state: 'imported',
      found: 3,
      imported: 2,
      duplicates: 1,
      failed: 0
    })
    expect(await readdir(tempRoot)).toEqual([])
  })

  it('rejects an archive entry that tries to escape the extraction folder', async () => {
    const importer = vi.fn(async (): Promise<ImportedImage> => ({
      status: 'imported',
      imageId: 'x'
    }))
    const { manager, updates } = createManager(importer)
    const item = new FakeDownloadItem('evil.zip', BLOB_URL)
    manager.handle(item)

    await item.finish(zip([['../../escaped.png', png('evil')]]))
    await settle(updates, 'evil.zip')

    expect(latest(updates, 'evil.zip')?.state).toBe('failed')
    expect(importer).not.toHaveBeenCalled()
    expect(existsSync(join(dirname(tempRoot), 'escaped.png'))).toBe(false)
  })

  it('fails an archive without images with an explanation', async () => {
    const { manager, updates } = createManager(vi.fn())
    const item = new FakeDownloadItem('empty.zip', BLOB_URL)
    manager.handle(item)

    await item.finish(zip([['readme.txt', Buffer.from('hi')]]))
    await settle(updates, 'empty.zip')

    expect(latest(updates, 'empty.zip')).toMatchObject({
      state: 'failed',
      error: 'The archive contains no PNG images.'
    })
  })

  it('shows the vault reason when an import is refused', async () => {
    const importer = vi.fn(async (): Promise<ImportedImage> => {
      throw createNaiVaultError('missing_metadata')
    })
    const { manager, updates } = createManager(importer)
    const item = new FakeDownloadItem('plain.png', BLOB_URL)
    manager.handle(item)

    await item.finish(png('no metadata'))
    await settle(updates, 'plain.png')

    expect(latest(updates, 'plain.png')).toMatchObject({
      state: 'failed',
      failed: 1,
      error: 'This PNG has no NovelAI metadata to import.'
    })
    expect(await readdir(tempRoot)).toEqual([])
  })

  it('imports one file at a time even when downloads finish together', async () => {
    let running = 0
    let peak = 0
    const importer = vi.fn(async (): Promise<ImportedImage> => {
      running += 1
      peak = Math.max(peak, running)
      await new Promise((resolve) => setTimeout(resolve, 10))
      running -= 1
      return { status: 'imported', imageId: `id-${importer.mock.calls.length}` }
    })
    const { manager, updates } = createManager(importer)
    const items = ['a.png', 'b.png', 'c.png'].map((name) => new FakeDownloadItem(name, BLOB_URL))
    for (const item of items) manager.handle(item)

    await Promise.all(items.map((item, index) => item.finish(png(`image ${index}`))))
    for (const item of items) await settle(updates, item.getFilename())

    expect(importer).toHaveBeenCalledTimes(3)
    expect(peak).toBe(1)
  })

  it('clears finished entries but keeps in-flight ones', async () => {
    const { manager, updates } = createManager(
      vi.fn(async (): Promise<ImportedImage> => ({ status: 'imported', imageId: 'x' }))
    )
    const done = new FakeDownloadItem('done.png', BLOB_URL)
    const pending = new FakeDownloadItem('pending.png', BLOB_URL)
    manager.handle(done)
    manager.handle(pending)
    await done.finish(png('done'))
    await settle(updates, 'done.png')

    expect(manager.clearFinished().map((download) => download.fileName)).toEqual(['pending.png'])
  })
})

describe('NovelAI vault importer', () => {
  it('imports each distinct image once, applying the configured categories', async () => {
    const vault = new FakeVault()
    const importer = createVaultImporter(vault, () => ({ autoCategoryIds: ['c1', 'gone'] }))
    const file = join(tempRoot, 'a.png')
    await writeFile(file, png('masterpiece, forest'))

    const first = await importer(file, TARGET)
    const second = await importer(file, TARGET)

    expect(first.status).toBe('imported')
    expect(second).toEqual({ status: 'duplicate', imageId: first.imageId })
    expect(vault.inserted).toHaveLength(1)
    expect(first.imageId).toMatch(/^nai_[0-9a-f]{64}$/)
    // A missing category does not undo the import.
    expect(vault.assigned).toEqual([[first.imageId, 'c1']])
  })

  it('refuses to import into a vault that closed, even if another is open now', async () => {
    const vault = new FakeVault()
    vault.sessions = [OTHER_SESSION]
    vault.session = OTHER_SESSION
    const importer = createVaultImporter(vault, () => ({ autoCategoryIds: [] }))
    const file = join(tempRoot, 'a.png')
    await writeFile(file, png('prompt'))

    await expect(importer(file, TARGET)).rejects.toThrow(
      'a.naivl was closed or locked before this image could be saved.'
    )
    expect(vault.inserted).toHaveLength(0)
  })
})

describe('NovelAI downloads across vault switches', () => {
  it('imports into the vault that was active when the download started', async () => {
    const vault = new FakeVault()
    vault.sessions = [vault.session ?? OTHER_SESSION, OTHER_SESSION]
    const updates: NovelAiDownload[] = []
    const manager = new NovelAiDownloadManager({
      tempRoot,
      importer: createVaultImporter(vault, () => ({ autoCategoryIds: [] })),
      resolveTarget: () => activeImportTarget(vault),
      emit: (download) => updates.push(download)
    })
    const item = new FakeDownloadItem('switch.png', BLOB_URL)
    manager.handle(item)
    expect(latest(updates, 'switch.png')).toMatchObject({
      sessionId: 'session-1',
      vaultName: 'a.naivl'
    })

    // The user switches vaults while the file is still downloading.
    vault.session = OTHER_SESSION
    await item.finish(png('started in a'))
    await settle(updates, 'switch.png')

    expect(latest(updates, 'switch.png')).toMatchObject({ state: 'imported', imported: 1 })
    expect(vault.inserted.map((insert) => insert.sessionId)).toEqual(['session-1'])
  })

  it('imports into the chosen capture vault, even when another vault is active', async () => {
    const vault = new FakeVault()
    vault.sessions = [vault.session ?? OTHER_SESSION, OTHER_SESSION]
    const updates: NovelAiDownload[] = []
    const manager = new NovelAiDownloadManager({
      tempRoot,
      importer: createVaultImporter(vault, () => ({ autoCategoryIds: [] })),
      resolveTarget: () => captureImportTarget(vault, OTHER_SESSION.id),
      emit: (download) => updates.push(download)
    })
    const item = new FakeDownloadItem('chosen.png', BLOB_URL)
    manager.handle(item)
    await item.finish(png('chosen vault'))
    await settle(updates, 'chosen.png')

    expect(latest(updates, 'chosen.png')).toMatchObject({
      state: 'imported',
      sessionId: OTHER_SESSION.id
    })
    expect(vault.inserted.map((insert) => insert.sessionId)).toEqual([OTHER_SESSION.id])
  })

  it('falls back to the active vault when the chosen capture vault is not open', () => {
    const vault = new FakeVault()
    expect(captureImportTarget(vault, OTHER_SESSION.id)).toEqual(activeImportTarget(vault))
    expect(captureImportTarget(vault, null)).toEqual(activeImportTarget(vault))
  })

  it('fails the download with a clear reason when its vault closed before import', async () => {
    const vault = new FakeVault()
    vault.sessions = [vault.session ?? OTHER_SESSION, OTHER_SESSION]
    const updates: NovelAiDownload[] = []
    const manager = new NovelAiDownloadManager({
      tempRoot,
      importer: createVaultImporter(vault, () => ({ autoCategoryIds: [] })),
      resolveTarget: () => activeImportTarget(vault),
      emit: (download) => updates.push(download)
    })
    const item = new FakeDownloadItem('closed.png', BLOB_URL)
    manager.handle(item)

    vault.sessions = [OTHER_SESSION]
    vault.session = OTHER_SESSION
    await item.finish(png('orphaned'))
    await settle(updates, 'closed.png')

    expect(latest(updates, 'closed.png')).toMatchObject({
      state: 'failed',
      sessionId: 'session-1',
      error: 'a.naivl was closed or locked before this image could be saved.'
    })
    expect(vault.inserted).toHaveLength(0)
  })

  it('with no vault open at the start, uses the one open when the file arrives', async () => {
    const vault = new FakeVault()
    const active = vault.session
    vault.session = null
    const updates: NovelAiDownload[] = []
    const manager = new NovelAiDownloadManager({
      tempRoot,
      importer: createVaultImporter(vault, () => ({ autoCategoryIds: [] })),
      resolveTarget: () => activeImportTarget(vault),
      emit: (download) => updates.push(download)
    })
    const item = new FakeDownloadItem('late.png', BLOB_URL)
    manager.handle(item)
    vault.session = active
    await item.finish(png('late vault'))
    await settle(updates, 'late.png')

    expect(latest(updates, 'late.png')).toMatchObject({
      state: 'imported',
      sessionId: 'session-1'
    })
  })

  it('refuses to import with no vault open', async () => {
    const vault = new FakeVault()
    vault.session = null
    const updates: NovelAiDownload[] = []
    const importer = vi.fn()
    const manager = new NovelAiDownloadManager({
      tempRoot,
      importer,
      resolveTarget: () => activeImportTarget(vault),
      emit: (download) => updates.push(download)
    })
    const item = new FakeDownloadItem('nowhere.png', BLOB_URL)
    manager.handle(item)
    await item.finish(png('prompt'))
    await settle(updates, 'nowhere.png')

    expect(latest(updates, 'nowhere.png')).toMatchObject({ state: 'failed' })
    expect(importer).not.toHaveBeenCalled()
  })
})

describe('NovelAI config store', () => {
  it('persists per-vault settings across restarts', async () => {
    const path = join(tempRoot, 'novelai.json')
    const store = new NovelAiConfigStore(path)
    await store.set('local:/a.naivl', { autoCategoryIds: ['c1', 'c1', 'c2'] })

    const reopened = new NovelAiConfigStore(path)
    expect(reopened.get('local:/a.naivl')).toEqual({ autoCategoryIds: ['c1', 'c2'] })
    expect(reopened.get('local:/b.naivl')).toEqual({ autoCategoryIds: [] })
  })

  it('treats a corrupt or foreign file as defaults instead of crashing', async () => {
    const path = join(tempRoot, 'novelai.json')
    await writeFile(path, '{"local:/a.naivl": {"autoCategoryIds": [1, "c1", null]}, "bad": 3')
    expect(new NovelAiConfigStore(path).get('local:/a.naivl')).toEqual({ autoCategoryIds: [] })

    await writeFile(path, '{"local:/a.naivl": {"autoCategoryIds": [1, "c1", null]}}')
    expect(new NovelAiConfigStore(path).get('local:/a.naivl')).toEqual({ autoCategoryIds: ['c1'] })
  })
})

interface ManagerUnderTest {
  manager: NovelAiDownloadManager
  updates: NovelAiDownload[]
}

const TARGET: ImportTarget = { sessionId: 'session-1', vaultName: 'a.naivl' }

const OTHER_SESSION: VaultSession = {
  id: 'session-2',
  vaultPath: '/vaults/b.naivl',
  lockMode: 'open',
  openedAt: '2026-10-01T00:00:00.000Z',
  displayName: 'b.naivl'
}

function createManager(
  importer: (filePath: string, target: ImportTarget) => Promise<ImportedImage>
): ManagerUnderTest {
  const updates: NovelAiDownload[] = []
  const manager = new NovelAiDownloadManager({
    tempRoot,
    importer,
    resolveTarget: () => TARGET,
    emit: (download) => updates.push(download)
  })
  return { manager, updates }
}

function latest(updates: NovelAiDownload[], fileName: string): NovelAiDownload | undefined {
  return updates.findLast((download) => download.fileName === fileName)
}

/** Waits until the download settles and its temp folder is gone. */
async function settle(updates: NovelAiDownload[], fileName: string): Promise<void> {
  await vi.waitFor(
    async () => {
      const state = latest(updates, fileName)?.state
      expect(state === 'downloading' || state === 'importing' || state === undefined).toBe(false)
      expect(await readdir(tempRoot)).toEqual([])
    },
    { timeout: 5000 }
  )
}

/** Stands in for Electron's DownloadItem: the test writes the "downloaded" bytes. */
class FakeDownloadItem extends EventEmitter implements DownloadItemPort {
  savePath: string | undefined
  private received = 0

  constructor(
    private readonly fileName: string,
    private readonly url: string
  ) {
    super()
  }

  getFilename(): string {
    return this.fileName
  }

  getURL(): string {
    return this.url
  }

  getTotalBytes(): number {
    return 0
  }

  getReceivedBytes(): number {
    return this.received
  }

  setSavePath(path: string): void {
    this.savePath = path
  }

  async finish(bytes: Buffer | null, state: DownloadDoneState = 'completed'): Promise<void> {
    if (bytes && this.savePath) {
      const { mkdir } = await import('node:fs/promises')
      await mkdir(dirname(this.savePath), { recursive: true })
      await writeFile(this.savePath, bytes)
      this.received = bytes.length
    }
    const event: DownloadDoneEvent = { preventDefault: () => undefined }
    this.emit('done', event, state)
  }
}

class FakeVault implements NovelAiVaultPort {
  /** The active vault. */
  session: VaultSession | null = {
    id: 'session-1',
    vaultPath: '/vaults/a.naivl',
    lockMode: 'open',
    openedAt: '2026-10-01T00:00:00.000Z'
  }
  /** Every open vault; defaults to just the active one. */
  sessions: VaultSession[] | null = null
  readonly inserted: InsertImageRequest[] = []
  readonly assigned: Array<[string, string]> = []

  getSession(): VaultSession | null {
    return this.session
  }

  getOpenSession(sessionId: string): VaultSession | null {
    const open = this.sessions ?? (this.session ? [this.session] : [])
    return open.find((session) => session.id === sessionId) ?? null
  }

  async loadThumbnailPage(request: { imageIds?: string[] }): Promise<ThumbnailPage> {
    const ids = new Set(request.imageIds)
    const items = this.inserted
      .filter((insert) => insert.imageId && ids.has(insert.imageId))
      .map((insert) => ({ imageId: insert.imageId ?? '' }))
    // SAFETY: the importer only checks whether any item came back.
    return { items, limit: 1, offset: 0 } as never
  }

  async insertImage(request: InsertImageRequest): Promise<{ imageId: string }> {
    this.inserted.push(request)
    return { imageId: request.imageId ?? 'generated' }
  }

  async assignCategory(request: {
    imageId: string
    categoryId: string
  }): Promise<{ assigned: boolean }> {
    if (request.categoryId === 'gone') throw createNaiVaultError('native_failure', 'no category')
    this.assigned.push([request.imageId, request.categoryId])
    return { assigned: true }
  }
}

function png(prompt: string): Buffer {
  const width = 8
  const height = 8
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(width, 0)
  ihdr.writeUInt32BE(height, 4)
  ihdr[8] = 8
  ihdr[9] = 2
  const pixels = Buffer.alloc((1 + width * 3) * height, 90)
  for (let row = 0; row < height; row += 1) pixels[row * (1 + width * 3)] = 0
  const comment = JSON.stringify({ prompt, uc: 'lowres', seed: prompt.length })
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    pngChunk('IHDR', ihdr),
    pngChunk(
      'tEXt',
      Buffer.concat([Buffer.from('Comment', 'latin1'), Buffer.from([0]), Buffer.from(comment)])
    ),
    pngChunk('IDAT', deflateSync(pixels)),
    pngChunk('IEND', Buffer.alloc(0))
  ])
}

function pngChunk(type: string, data: Buffer): Buffer {
  const length = Buffer.alloc(4)
  length.writeUInt32BE(data.length, 0)
  const typeBytes = Buffer.from(type, 'latin1')
  const crc = Buffer.alloc(4)
  crc.writeUInt32BE(crc32(Buffer.concat([typeBytes, data])), 0)
  return Buffer.concat([length, typeBytes, data, crc])
}

/** A minimal ZIP writer (stored entries) so archive handling is tested against real files. */
function zip(entries: Array<[string, Buffer]>): Buffer {
  const locals: Buffer[] = []
  const centrals: Buffer[] = []
  let offset = 0
  for (const [name, data] of entries) {
    const nameBytes = Buffer.from(name, 'utf8')
    const crc = crc32(data)
    const local = Buffer.alloc(30)
    local.writeUInt32LE(0x04034b50, 0)
    local.writeUInt16LE(20, 4)
    local.writeUInt32LE(crc, 14)
    local.writeUInt32LE(data.length, 18)
    local.writeUInt32LE(data.length, 22)
    local.writeUInt16LE(nameBytes.length, 26)
    locals.push(local, nameBytes, data)

    const central = Buffer.alloc(46)
    central.writeUInt32LE(0x02014b50, 0)
    central.writeUInt16LE(20, 4)
    central.writeUInt16LE(20, 6)
    central.writeUInt32LE(crc, 16)
    central.writeUInt32LE(data.length, 20)
    central.writeUInt32LE(data.length, 24)
    central.writeUInt16LE(nameBytes.length, 28)
    central.writeUInt32LE(offset, 42)
    centrals.push(central, nameBytes)
    offset += local.length + nameBytes.length + data.length
  }
  const directory = Buffer.concat(centrals)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(entries.length, 8)
  end.writeUInt16LE(entries.length, 10)
  end.writeUInt32LE(directory.length, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...locals, directory, end])
}

function crc32(buffer: Buffer): number {
  let crc = 0xffffffff
  for (const byte of buffer) {
    crc ^= byte
    for (let bit = 0; bit < 8; bit += 1) crc = crc & 1 ? 0xedb88320 ^ (crc >>> 1) : crc >>> 1
  }
  return (crc ^ 0xffffffff) >>> 0
}
