import { vi, type Mock } from 'vitest'
import {
  NaiVaultApiError,
  naivaultErrorMessages,
  type BulkIngestFolder,
  type BulkIngestScanRow,
  type Caption,
  type Category,
  type CompressionProgressEvent,
  type ImportPreview,
  type MigrationProgressEvent,
  type NaiVaultApi,
  type NaiVaultErrorCode,
  type NovelAIMetadata,
  type NovelAiConfig,
  type NovelAiDownload,
  type NovelAiFileChooser,
  type SessionLostEvent,
  type TagRebuildProgressEvent,
  type TagSummary,
  type Thumbnail,
  type ThumbnailPage,
  type ThumbnailPageRequest,
  type VaultServerInfo,
  type VaultSession
} from '../../../src/shared'
import {
  emitNovelAiDownloadToHub,
  emitNovelAiFileChooserToHub,
  emitVaultChangedToHub,
  subscribeNovelAiDownload,
  subscribeNovelAiFileChooser,
  subscribeVaultChanged
} from './bridge'
import {
  Faults,
  type ApiArgs,
  type ApiResult,
  type AsyncApiMethod,
  type ListenerMethod
} from './faults'

/** The fake API: every method is a `vi.fn` so tests can assert on calls. */
export type FakeNaiVaultApi = {
  [K in AsyncApiMethod]: Mock<(...args: ApiArgs<K>) => Promise<ApiResult<K>>>
} & { [K in ListenerMethod]: Mock<NaiVaultApi[K]> }

export interface DummyImage {
  imageId: string
  createdAt: string
  captions: Array<{ type: string; text: string }>
  categoryIds: string[]
  metadata?: NovelAIMetadata | null
  width?: number
  height?: number
}

export interface DummyFile {
  path: string
  /** `null` models a PNG without NovelAI metadata; it previews but cannot be imported. */
  metadata: NovelAIMetadata | null
}

export interface FakeVaultSeed {
  /** `null` starts on the locked splash. Defaults to an unlocked local session. */
  session?: VaultSession | null
  images?: DummyImage[]
  categories?: Array<{ id: string; title: string }>
  /** Overrides the tag index derived from image captions (e.g. a 20k tag stress list). */
  tags?: TagSummary[]
  /** Files the import dialogs and bulk ingest can "see" on disk. */
  files?: DummyFile[]
  /** When set, opening a vault requires this password. */
  vaultPassword?: string
  server?: Partial<VaultServerInfo>
}

export const activeSession: VaultSession = {
  id: 'session-1',
  vaultPath: '/vaults/main.naivl',
  lockMode: 'open',
  openedAt: '2026-05-15T10:00:00.000Z'
}

const BASE_TIME = Date.UTC(2026, 4, 15, 10, 0, 0)

/**
 * Dummy images, newest first: `image-0` is the newest, so it is also the first tile in the
 * default "newest first" gallery order.
 */
export function dummyImages(
  count: number,
  customize: (index: number) => Partial<DummyImage> = () => ({})
): DummyImage[] {
  return Array.from({ length: count }, (_, index) => ({
    imageId: `image-${index}`,
    createdAt: new Date(BASE_TIME - index * 60_000).toISOString(),
    captions: [{ type: 'generic', text: `Prompt ${index}` }],
    categoryIds: [],
    ...customize(index)
  }))
}

export function dummyFile(
  path: string,
  prompt: string | null = `prompt for ${basename(path)}`
): DummyFile {
  return { path, metadata: prompt === null ? null : { prompt, extra: {} } }
}

/** Snapshot helpers the tests use to assert on the fake vault's durable state. */
export interface FakeVaultInspector {
  imageIds(): string[]
  image(imageId: string): DummyImage | undefined
  categoryIdsOf(imageId: string): string[]
  categories(): Category[]
  filePaths(): string[]
  readonly session: VaultSession | null
  readonly cleanedFolders: string[]
  readonly trashedPaths: string[]
}

export interface FakeVault {
  api: FakeNaiVaultApi
  faults: Faults
  state: FakeVaultInspector
  /** Direct vault edits, as another device (a LAN client) would make them. */
  external: {
    addImage(image: DummyImage): void
    deleteImage(imageId: string): void
    assignCategory(imageId: string, categoryId: string): void
    addFile(file: DummyFile): void
  }
  /** Queue results for native dialogs; an empty queue means the user cancelled. */
  dialogs: {
    selectImportFiles: string[][]
    selectBulkIngestFolder: Array<BulkIngestFolder | null>
    selectOpenVaultPath: string[]
    selectCreateVaultPath: string[]
  }
  emit: {
    vaultChanged(sessionId?: string): void
    compressionProgress(event: CompressionProgressEvent): void
    migrationProgress(event: MigrationProgressEvent): void
    tagRebuildProgress(event: TagRebuildProgressEvent): void
    /** The vault engine died under the renderer (not a user lock). */
    sessionLost(reason?: string): void
    /** Main pushed a NovelAI download update. */
    novelAiDownload(download: NovelAiDownload): void
    /** A NovelAI page opened a file chooser. */
    novelAiFileChooser(chooser: NovelAiFileChooser): void
  }
}

export function createFakeVault(seed: FakeVaultSeed = {}): FakeVault {
  let session: VaultSession | null = seed.session === undefined ? activeSession : seed.session
  const images = new Map<string, DummyImage>()
  for (const image of seed.images ?? []) images.set(image.imageId, cloneImage(image))
  let categories = (seed.categories ?? []).map((category) => ({ ...category }))
  const files = new Map<string, DummyFile>()
  for (const file of seed.files ?? []) files.set(file.path, file)
  const folders = new Map<string, BulkIngestFolder>()
  const cleanedFolders: string[] = []
  const trashedPaths: string[] = []
  let server: VaultServerInfo = {
    state: 'stopped',
    networkAddresses: [],
    lanEnabled: false,
    requiresPassword: false,
    defaultAccess: 'read',
    itemRules: [],
    protocolVersion: 1,
    ...seed.server
  }
  let nextCategoryId = 1
  let nextImportId = 1
  let nextFolderId = 1
  const faults = new Faults()
  const compressionListeners = new Set<(event: CompressionProgressEvent) => void>()
  const migrationListeners = new Set<(event: MigrationProgressEvent) => void>()
  const tagRebuildListeners = new Set<(event: TagRebuildProgressEvent) => void>()
  const sessionLostListeners = new Set<(event: SessionLostEvent) => void>()
  const novelAiDownloads = new Map<string, NovelAiDownload>()
  let novelAiConfig: NovelAiConfig = { autoCategoryIds: [] }
  const dialogs: FakeVault['dialogs'] = {
    selectImportFiles: [],
    selectBulkIngestFolder: [],
    selectOpenVaultPath: [],
    selectCreateVaultPath: []
  }

  const categoryTitle = (id: string): string =>
    categories.find((category) => category.id === id)?.title ?? id

  const toThumbnail = (image: DummyImage): Thumbnail => ({
    id: `thumb-${image.imageId}`,
    imageId: image.imageId,
    mimeType: 'image/png',
    width: image.width ?? 256,
    height: image.height ?? 256,
    thumbnail: new Uint8Array([137, 80, 78, 71]),
    createdAt: image.createdAt,
    captions: toCaptions(image),
    categories: image.categoryIds.map((id) => ({ id, title: categoryTitle(id) }))
  })

  const sortedImages = (): DummyImage[] =>
    [...images.values()].sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt))

  const thumbnailPage = (request: ThumbnailPageRequest): ThumbnailPage => {
    requireSession(request.sessionId)
    const wanted = request.imageIds ? new Set(request.imageIds) : null
    const matching = sortedImages().filter(
      (image) =>
        (!wanted || wanted.has(image.imageId)) &&
        (!request.categoryId || image.categoryIds.includes(request.categoryId))
    )
    const offset = request.offset ?? 0
    const limit = request.limit
    const items = matching.slice(offset, offset + limit).map(toThumbnail)
    const nextOffset = offset + limit < matching.length ? offset + limit : undefined
    return { items, limit, offset, total: matching.length, nextOffset }
  }

  const tagSummaries = (): TagSummary[] => {
    if (seed.tags) return seed.tags
    const byKey = new Map<string, TagSummary>()
    for (const image of sortedImages()) {
      for (const caption of image.captions) {
        const normalizedText = caption.text.trim().toLowerCase()
        const key = `${caption.type}:${normalizedText}`
        const summary = byKey.get(key) ?? {
          type: caption.type,
          text: caption.text,
          normalizedText,
          imageCount: 0,
          imageIds: []
        }
        if (!summary.imageIds.includes(image.imageId)) {
          summary.imageIds.push(image.imageId)
          summary.imageCount += 1
        }
        byKey.set(key, summary)
      }
    }
    return [...byKey.values()]
  }

  const categoryList = (): Category[] =>
    categories.map((category) => ({
      ...category,
      imageCount: [...images.values()].filter((image) => image.categoryIds.includes(category.id))
        .length
    }))

  const requireSession = (sessionId: string | undefined): void => {
    if (!session || (sessionId !== undefined && session.id !== sessionId)) {
      throw vaultError('closed_session')
    }
  }

  const previewFile = (filePath: string, relativeTo?: string): BulkIngestScanRow => {
    const file = files.get(filePath)
    const fileName = basename(filePath)
    const relativePath = relativeTo ? filePath.slice(relativeTo.length + 1) : fileName
    const metadata = file?.metadata ?? null
    return {
      filePath,
      fileName,
      relativePath,
      mimeType: 'image/png',
      width: 64,
      height: 64,
      metadata,
      captions: metadata?.prompt
        ? splitPrompt(metadata.prompt).map((text, index) => ({
            id: `preview-${index}`,
            imageId: '',
            type: 'generic',
            text,
            normalizedText: text.toLowerCase()
          }))
        : [],
      canImport: Boolean(file && metadata),
      supported: true,
      error: !file
        ? naivaultErrorMessages.missing_file
        : metadata
          ? undefined
          : naivaultErrorMessages.missing_metadata
    }
  }

  const folderRows = (folderPath: string): BulkIngestScanRow[] => {
    const folder = folders.get(folderPath)
    const root = folder?.uploadPath ?? folderPath
    return [...files.keys()]
      .filter((path) => path.startsWith(`${root}/`))
      .filter((path) => (folder?.external ? !path.slice(root.length + 1).includes('/') : true))
      .sort()
      .map((path) => previewFile(path, root))
  }

  const removeImage = (imageId: string): boolean => images.delete(imageId)

  const impl: Pick<NaiVaultApi, AsyncApiMethod> = {
    async createVault(request) {
      session = {
        ...activeSession,
        vaultPath: request.vaultPath,
        lockMode: request.lockMode
      }
      return session
    },
    async openVault(request) {
      if (seed.vaultPassword !== undefined) {
        if (!request.password) throw vaultError('missing_password')
        if (request.password !== seed.vaultPassword) throw vaultError('wrong_password')
      }
      session = {
        ...activeSession,
        vaultPath: request.vaultPath,
        lockMode: seed.vaultPassword !== undefined ? 'password' : 'open'
      }
      return session
    },
    async closeVault() {
      session = null
      return { closed: true }
    },
    async getSession() {
      return session
    },
    async connectRemoteVault(request) {
      session = {
        ...activeSession,
        vaultPath: `remote://${request.host}`,
        source: 'remote',
        remoteHost: request.host,
        remoteAccess: 'read'
      }
      return session
    },
    async scanRemoteVaults() {
      return []
    },
    async getVaultServer() {
      return server
    },
    async startVaultServer(request) {
      server = {
        ...server,
        state: 'running',
        lanEnabled: true,
        port: 45823,
        localAddress: 'http://127.0.0.1:45823',
        networkAddresses: ['http://192.168.1.10:45823'],
        defaultAccess: request.defaultAccess ?? server.defaultAccess
      }
      return server
    },
    async stopVaultServer() {
      server = { ...server, state: 'stopped', lanEnabled: false, networkAddresses: [] }
      return server
    },
    async updateVaultServerAccess(request) {
      server = { ...server, defaultAccess: request.defaultAccess, itemRules: request.itemRules }
      return server
    },
    async lockVaultServer(request) {
      requireSession(request.sessionId)
      session = null
    },
    async unlockVaultServer(request) {
      if (seed.vaultPassword !== undefined && request.password !== seed.vaultPassword) {
        throw vaultError(request.password ? 'wrong_password' : 'missing_password')
      }
      session = { ...activeSession }
      return session
    },
    async getVaultCompression() {
      return {
        algorithm: 'none',
        originalVaultSize: 10 * 1024 * 1024,
        currentVaultSize: 10 * 1024 * 1024,
        originalPayloadBytes: 8 * 1024 * 1024,
        storedPayloadBytes: 8 * 1024 * 1024
      }
    },
    async compressVault(request) {
      return {
        algorithm: request.algorithm,
        originalVaultSize: 10 * 1024 * 1024,
        currentVaultSize: 6 * 1024 * 1024,
        originalPayloadBytes: 8 * 1024 * 1024,
        storedPayloadBytes: 4 * 1024 * 1024,
        processed: images.size,
        remaining: 0,
        total: images.size,
        finalized: true
      }
    },
    async migrateVaultSchema(request) {
      return { schemaVersion: 2, backcompatTarget: request.backcompatTarget, migrated: true }
    },
    async rebuildTags(request) {
      requireSession(request.sessionId)
      return { rebuiltCount: tagSummaries().length }
    },
    async loadThumbnailPage(request) {
      return thumbnailPage(request)
    },
    async loadCaptions(sessionId) {
      requireSession(sessionId)
      return sortedImages().flatMap(toCaptions)
    },
    async loadTagSummaries(sessionId) {
      requireSession(sessionId)
      return tagSummaries().map((tag) => ({ ...tag, imageIds: [...tag.imageIds] }))
    },
    async loadCategories(sessionId) {
      requireSession(sessionId)
      return categoryList()
    },
    async loadFullImage(request) {
      requireSession(request.sessionId)
      const image = images.get(request.imageId)
      if (!image) throw vaultError('missing_file')
      return {
        imageId: image.imageId,
        mimeType: 'image/png',
        width: 1200,
        height: 900,
        data: new Uint8Array([137, 80, 78, 71])
      }
    },
    async loadImageMetadata(request) {
      requireSession(request.sessionId)
      return images.get(request.imageId)?.metadata ?? null
    },
    async copyFullImage(request) {
      requireSession(request.sessionId)
      if (!images.has(request.imageId)) throw vaultError('missing_file')
      return { copied: true }
    },
    async insertImage(request) {
      requireSession(request.sessionId)
      const imageId = request.imageId ?? `inserted-${nextImportId++}`
      images.set(imageId, {
        imageId,
        createdAt: new Date(request.createdAt ?? Date.now()).toISOString(),
        captions: [],
        categoryIds: []
      })
      return { imageId }
    },
    async deleteImage(request) {
      requireSession(request.sessionId)
      return { deleted: removeImage(request.imageId) }
    },
    async addCategory(request) {
      requireSession(request.sessionId)
      const categoryId = `category-${nextCategoryId++}`
      categories.push({ id: categoryId, title: request.title })
      return { categoryId }
    },
    async deleteCategory(request) {
      requireSession(request.sessionId)
      const before = categories.length
      categories = categories.filter((category) => category.id !== request.categoryId)
      for (const image of images.values()) {
        image.categoryIds = image.categoryIds.filter((id) => id !== request.categoryId)
      }
      return { deleted: categories.length < before }
    },
    async assignCategory(request) {
      requireSession(request.sessionId)
      const image = images.get(request.imageId)
      if (!image) throw vaultError('missing_file')
      if (!categories.some((category) => category.id === request.categoryId)) {
        throw new Error(`Unknown category ${request.categoryId}`)
      }
      if (!image.categoryIds.includes(request.categoryId))
        image.categoryIds.push(request.categoryId)
      return { assigned: true }
    },
    async selectCreateVaultPath() {
      return { vaultPath: dialogs.selectCreateVaultPath.shift() ?? null }
    },
    async selectOpenVaultPath() {
      return { vaultPath: dialogs.selectOpenVaultPath.shift() ?? null }
    },
    async checkVaultPathsExist(request) {
      return { existing: request.vaultPaths }
    },
    async selectImportFile() {
      return { filePath: dialogs.selectImportFiles.shift()?.[0] ?? null }
    },
    async previewImport(request) {
      return previewFile(request.filePath)
    },
    async importImageFile(request) {
      requireSession(request.sessionId)
      const file = files.get(request.filePath)
      if (!file) throw vaultError('missing_file')
      if (!file.metadata) throw vaultError('missing_metadata')
      const imageId = `imported-${nextImportId++}`
      images.set(imageId, {
        imageId,
        createdAt: new Date(BASE_TIME + nextImportId * 60_000).toISOString(),
        captions: splitPrompt(file.metadata.prompt ?? '').map((text) => ({
          type: 'generic',
          text
        })),
        categoryIds: [],
        metadata: file.metadata
      })
      const preview: ImportPreview = previewFile(request.filePath)
      return { imageId, preview }
    },
    async selectImportFiles() {
      return { filePaths: dialogs.selectImportFiles.shift() ?? [] }
    },
    async selectBulkIngestFolder() {
      const folder = dialogs.selectBulkIngestFolder.shift() ?? null
      if (folder) folders.set(folder.folderPath, folder)
      return folder
    },
    async previewBulkIngestFiles(request) {
      return { folderPath: '', rows: request.filePaths.map((path) => previewFile(path)) }
    },
    async listNovelAiDownloads() {
      return [...novelAiDownloads.values()]
    },
    async clearNovelAiDownloads() {
      for (const [id, download] of novelAiDownloads) {
        if (download.state !== 'downloading' && download.state !== 'importing') {
          novelAiDownloads.delete(id)
        }
      }
      return [...novelAiDownloads.values()]
    },
    async getNovelAiConfig(sessionId) {
      requireSession(sessionId)
      return { autoCategoryIds: [...novelAiConfig.autoCategoryIds] }
    },
    async setNovelAiConfig(request) {
      requireSession(request.sessionId)
      novelAiConfig = { autoCategoryIds: [...request.config.autoCategoryIds] }
      return { autoCategoryIds: [...novelAiConfig.autoCategoryIds] }
    },
    async insertNovelAiImages(request) {
      requireSession(request.sessionId)
      return { inserted: request.imageIds.length }
    },
    async resolveNovelAiFileChooser(request) {
      requireSession(request.sessionId)
    },
    async trashBulkIngestSources(request) {
      const trashed = request.filePaths.filter((path) => files.delete(path))
      trashedPaths.push(...trashed)
      return { trashed, failed: request.filePaths.length - trashed.length }
    },
    async createBulkIngestFolder() {
      const folderPath = `/tmp/naivault-bulk-${nextFolderId++}`
      const folder = { folderPath, uploadPath: `${folderPath}/UPLOAD IMAGES HERE` }
      folders.set(folderPath, folder)
      return folder
    },
    async openBulkIngestFolder() {
      return undefined
    },
    async scanBulkIngestFolder(request) {
      return { folderPath: request.folderPath, rows: folderRows(request.folderPath) }
    },
    async cleanupBulkIngestFolder(request) {
      for (const path of Array.from(files.keys())) {
        if (path.startsWith(`${request.folderPath}/`)) files.delete(path)
      }
      folders.delete(request.folderPath)
      cleanedFolders.push(request.folderPath)
      return { cleaned: true }
    },
    async dropFilesToBulkIngestFolder(request) {
      const folder = folders.get(request.folderPath)
      const root = folder?.uploadPath ?? request.folderPath
      let copied = 0
      let skipped = 0
      for (const path of request.filePaths) {
        const file = files.get(path)
        if (!file || !path.toLowerCase().endsWith('.png')) {
          skipped += 1
          continue
        }
        files.set(`${root}/${basename(path)}`, { ...file, path: `${root}/${basename(path)}` })
        copied += 1
      }
      return { copied, skipped }
    }
  }

  const wrap = <M extends AsyncApiMethod>(
    method: M
  ): Mock<(...args: ApiArgs<M>) => Promise<ApiResult<M>>> => {
    // SAFETY: impl[method] is the fake implementation of exactly this method; indexing with a
    // generic key widens it to a union TypeScript cannot call, so it is narrowed back here.
    const run = impl[method] as (...args: ApiArgs<M>) => Promise<ApiResult<M>>
    const forward = (...args: ApiArgs<M>): Promise<ApiResult<M>> =>
      faults.run(method, args, () => run(...args))
    return vi.fn(forward)
  }

  const api: FakeNaiVaultApi = {
    createVault: wrap('createVault'),
    openVault: wrap('openVault'),
    closeVault: wrap('closeVault'),
    getSession: wrap('getSession'),
    connectRemoteVault: wrap('connectRemoteVault'),
    scanRemoteVaults: wrap('scanRemoteVaults'),
    getVaultServer: wrap('getVaultServer'),
    startVaultServer: wrap('startVaultServer'),
    stopVaultServer: wrap('stopVaultServer'),
    updateVaultServerAccess: wrap('updateVaultServerAccess'),
    lockVaultServer: wrap('lockVaultServer'),
    unlockVaultServer: wrap('unlockVaultServer'),
    getVaultCompression: wrap('getVaultCompression'),
    compressVault: wrap('compressVault'),
    migrateVaultSchema: wrap('migrateVaultSchema'),
    rebuildTags: wrap('rebuildTags'),
    loadThumbnailPage: wrap('loadThumbnailPage'),
    loadCaptions: wrap('loadCaptions'),
    loadTagSummaries: wrap('loadTagSummaries'),
    loadCategories: wrap('loadCategories'),
    loadFullImage: wrap('loadFullImage'),
    loadImageMetadata: wrap('loadImageMetadata'),
    copyFullImage: wrap('copyFullImage'),
    insertImage: wrap('insertImage'),
    deleteImage: wrap('deleteImage'),
    addCategory: wrap('addCategory'),
    deleteCategory: wrap('deleteCategory'),
    assignCategory: wrap('assignCategory'),
    selectCreateVaultPath: wrap('selectCreateVaultPath'),
    selectOpenVaultPath: wrap('selectOpenVaultPath'),
    checkVaultPathsExist: wrap('checkVaultPathsExist'),
    selectImportFile: wrap('selectImportFile'),
    previewImport: wrap('previewImport'),
    importImageFile: wrap('importImageFile'),
    selectImportFiles: wrap('selectImportFiles'),
    selectBulkIngestFolder: wrap('selectBulkIngestFolder'),
    previewBulkIngestFiles: wrap('previewBulkIngestFiles'),
    trashBulkIngestSources: wrap('trashBulkIngestSources'),
    createBulkIngestFolder: wrap('createBulkIngestFolder'),
    openBulkIngestFolder: wrap('openBulkIngestFolder'),
    scanBulkIngestFolder: wrap('scanBulkIngestFolder'),
    cleanupBulkIngestFolder: wrap('cleanupBulkIngestFolder'),
    dropFilesToBulkIngestFolder: wrap('dropFilesToBulkIngestFolder'),
    onVaultChanged: vi.fn<NaiVaultApi['onVaultChanged']>(subscribeVaultChanged),
    onCompressionProgress: vi.fn<NaiVaultApi['onCompressionProgress']>((listener) =>
      subscribe(compressionListeners, listener)
    ),
    onMigrationProgress: vi.fn<NaiVaultApi['onMigrationProgress']>((listener) =>
      subscribe(migrationListeners, listener)
    ),
    onTagRebuildProgress: vi.fn<NaiVaultApi['onTagRebuildProgress']>((listener) =>
      subscribe(tagRebuildListeners, listener)
    ),
    onSessionLost: vi.fn<NaiVaultApi['onSessionLost']>((listener) =>
      subscribe(sessionLostListeners, listener)
    ),
    onNovelAiDownload: vi.fn<NaiVaultApi['onNovelAiDownload']>(subscribeNovelAiDownload),
    listNovelAiDownloads: wrap('listNovelAiDownloads'),
    clearNovelAiDownloads: wrap('clearNovelAiDownloads'),
    getNovelAiConfig: wrap('getNovelAiConfig'),
    setNovelAiConfig: wrap('setNovelAiConfig'),
    insertNovelAiImages: wrap('insertNovelAiImages'),
    resolveNovelAiFileChooser: wrap('resolveNovelAiFileChooser'),
    onNovelAiFileChooser: vi.fn<NaiVaultApi['onNovelAiFileChooser']>(subscribeNovelAiFileChooser)
  }

  return {
    api,
    faults,
    dialogs,
    state: {
      imageIds: () => sortedImages().map((image) => image.imageId),
      image: (imageId) => {
        const image = images.get(imageId)
        return image ? cloneImage(image) : undefined
      },
      categoryIdsOf: (imageId) => [...(images.get(imageId)?.categoryIds ?? [])],
      categories: categoryList,
      filePaths: () => [...files.keys()].sort(),
      get session() {
        return session
      },
      cleanedFolders,
      trashedPaths
    },
    external: {
      addImage(image) {
        images.set(image.imageId, cloneImage(image))
      },
      deleteImage(imageId) {
        removeImage(imageId)
      },
      assignCategory(imageId, categoryId) {
        const image = images.get(imageId)
        if (image && !image.categoryIds.includes(categoryId)) image.categoryIds.push(categoryId)
      },
      addFile(file) {
        files.set(file.path, file)
      }
    },
    emit: {
      vaultChanged(sessionId = session?.id ?? activeSession.id) {
        emitVaultChangedToHub({ sessionId })
      },
      compressionProgress: (event) => notify(compressionListeners, event),
      migrationProgress: (event) => notify(migrationListeners, event),
      tagRebuildProgress: (event) => notify(tagRebuildListeners, event),
      novelAiDownload(download) {
        novelAiDownloads.set(download.id, download)
        emitNovelAiDownloadToHub(download)
      },
      novelAiFileChooser: emitNovelAiFileChooserToHub,
      sessionLost(reason = 'native worker exited') {
        const lost = session
        if (!lost) return
        session = null
        notify(sessionLostListeners, { sessionId: lost.id, reason })
      }
    }
  }
}

export function vaultError(code: NaiVaultErrorCode): NaiVaultApiError {
  return new NaiVaultApiError({ code, message: naivaultErrorMessages[code] })
}

function notify<Event>(listeners: Set<(event: Event) => void>, event: Event): void {
  for (const listener of Array.from(listeners)) listener(event)
}

function subscribe<T>(listeners: Set<T>, listener: T): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

function toCaptions(image: DummyImage): Caption[] {
  return image.captions.map((caption, index) => ({
    id: `caption-${image.imageId}-${index}`,
    imageId: image.imageId,
    type: caption.type,
    text: caption.text,
    normalizedText: caption.text.trim().toLowerCase()
  }))
}

function cloneImage(image: DummyImage): DummyImage {
  return {
    ...image,
    captions: image.captions.map((caption) => ({ ...caption })),
    categoryIds: [...image.categoryIds]
  }
}

function splitPrompt(prompt: string): string[] {
  return prompt
    .split(',')
    .map((part) => part.trim())
    .filter(Boolean)
}

function basename(path: string): string {
  return path.split('/').filter(Boolean).at(-1) ?? path
}
