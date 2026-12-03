import { vi, type Mock } from 'vitest'
import {
  NaiVaultApiError,
  naivaultErrorMessages,
  type BulkIngestFolder,
  type BulkIngestScanRow,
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
  type OpenVaultsState,
  type PairedDevice,
  type PairingStatus,
  type RemoteHost,
  type ServerAuthMode,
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

/** Another vault file the fake main process knows about, with its own contents. */
export interface FakeVaultFile {
  vaultPath: string
  /** The session id main hands out when this vault opens. */
  sessionId: string
  displayName?: string
  /** `remote` models a LAN host's vault; `vaultPath` is then the host's endpoint. */
  source?: 'local' | 'remote'
  /** For `remote`: which of the host's vaults. */
  remoteVaultId?: string
  images?: DummyImage[]
  categories?: Array<{ id: string; title: string }>
  /** Already open, in the background, when the app starts. */
  open?: boolean
  /** Open but app-locked ("Lock this app"): listed, while data calls reject. */
  locked?: boolean
}

export interface FakeVaultSeed {
  /**
   * The primary vault's session. `null` starts on the locked splash (unless another vault in
   * `vaults` is open). Defaults to an unlocked local session.
   */
  session?: VaultSession | null
  images?: DummyImage[]
  categories?: Array<{ id: string; title: string }>
  /** Overrides the tag index derived from image captions (e.g. a 20k tag stress list). */
  tags?: TagSummary[]
  /** Files the import dialogs and bulk ingest can "see" on disk. */
  files?: DummyFile[]
  /** When set, opening a vault requires this password. */
  vaultPassword?: string
  /** The hosted vault's server; `authMode` defaults from `vaultPassword`. */
  server?: Partial<VaultServerInfo>
  /** The hosted vault's "Require pairing code" switch, current code and paired devices. */
  pairing?: FakePairingSeed
  /** More vaults besides the primary one, for multi-vault tests. */
  vaults?: FakeVaultFile[]
  /** Vault servers the LAN scan finds (and verify/connect answer for). */
  lan?: FakeLanVault[]
}

export interface FakePairingSeed {
  required?: boolean
  /** The code shown while pairing is on and the server runs. Defaults to `482915`. */
  code?: string
  /** Defaults to 60 s. */
  expiresInMs?: number
  devices?: PairedDevice[]
}

/**
 * A vault shared on the fake LAN. Entries with the same `instanceId` are one host sharing
 * several vaults (give them the same addresses and computer name).
 */
export interface FakeLanVault {
  /** The host's. */
  instanceId: string
  /** Which of the host's vaults; defaults to `instanceId`. */
  vaultId?: string
  addresses: string[]
  computerName: string
  fileName?: string
  /** When set, verify and connect require exactly this password. */
  password?: string
  /**
   * An open vault with pairing on: until this device has paired, verify and connect answer
   * `pairing_required`, and accept exactly this code once.
   */
  pairingCode?: string
  /** This device already holds a device key for the vault (main remembers it). */
  paired?: boolean
  /** Addresses that never answer (`unreachable_host`), like a VPN or VM-bridge address. */
  unreachable?: string[]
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
  /** The primary vault's images (see {@link FakeVault.vaultState} for the others). */
  imageIds(): string[]
  image(imageId: string): DummyImage | undefined
  categoryIdsOf(imageId: string): string[]
  categories(): Category[]
  filePaths(): string[]
  /** The active session, or null when no vault is active. */
  readonly session: VaultSession | null
  /** Every open session, in the order they were opened. */
  readonly openSessions: VaultSession[]
  readonly activeSessionId: string | null
  readonly cleanedFolders: string[]
  readonly trashedPaths: string[]
}

/** The hosted vault's pairing state, as the host's native server would change it. */
export interface FakePairingControls {
  readonly required: boolean
  /** The server rotated its code (a minute passed, a device paired, or too many wrong tries). */
  setCode(code: string, expiresInMs?: number): void
  /** The countdown moved on without a new code. */
  setExpiresInMs(expiresInMs: number): void
  /** A LAN device paired with the code. */
  addDevice(device: PairedDevice): void
  devices(): PairedDevice[]
  /** LAN vaults this device has paired with, by vault id (device keys stay in main). */
  readonly pairedLanVaults: string[]
}

export interface FakeExternalEdits {
  addImage(image: DummyImage): void
  deleteImage(imageId: string): void
  assignCategory(imageId: string, categoryId: string): void
  addFile(file: DummyFile): void
}

export interface FakeVault {
  api: FakeNaiVaultApi
  faults: Faults
  state: FakeVaultInspector
  /** Direct edits to the primary vault, as another device (a LAN client) would make them. */
  external: FakeExternalEdits
  /** The same edits applied to another vault, by its path or session id. */
  externalFor(vault: string): FakeExternalEdits
  /** Image ids of any vault by path or session id, newest first. */
  vaultState(vault: string): { imageIds(): string[]; categories(): Category[] }
  pairing: FakePairingControls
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
    /** A vault's engine died under the renderer (not a user lock); defaults to the active one. */
    sessionLost(reason?: string, sessionId?: string): void
    /** Re-broadcasts the open-vault list, as main does after any change. */
    openVaultsChanged(): void
    /** Main pushed a NovelAI download update. */
    novelAiDownload(download: NovelAiDownload): void
    /** A NovelAI page opened a file chooser. */
    novelAiFileChooser(chooser: NovelAiFileChooser): void
  }
}

/** One vault file's contents plus the session template main uses when it opens. */
interface VaultData {
  template: VaultSession
  images: Map<string, DummyImage>
  categories: Category[]
  tags?: TagSummary[]
  novelAiConfig: NovelAiConfig
  nextCategoryId: number
  /** Only the primary vault honours `seed.vaultPassword`. */
  primary: boolean
}

function vaultData(
  template: VaultSession,
  images: DummyImage[] = [],
  categories: Array<{ id: string; title: string }> = [],
  primary = false
): VaultData {
  const byId = new Map<string, DummyImage>()
  for (const image of images) byId.set(image.imageId, cloneImage(image))
  return {
    template,
    images: byId,
    categories: categories.map((category) => ({ ...category })),
    novelAiConfig: { autoCategoryIds: [] },
    nextCategoryId: 1,
    primary
  }
}

export function createFakeVault(seed: FakeVaultSeed = {}): FakeVault {
  const primarySession = seed.session === undefined ? activeSession : seed.session
  const primary = vaultData(primarySession ?? activeSession, seed.images, seed.categories, true)
  primary.tags = seed.tags
  const vaults: VaultData[] = [primary]
  for (const file of seed.vaults ?? []) {
    const template: VaultSession = {
      id: file.sessionId,
      vaultPath: file.vaultPath,
      lockMode: 'open',
      openedAt: '2026-05-15T10:00:00.000Z',
      displayName: file.displayName
    }
    if (file.source === 'remote') {
      template.source = 'remote'
      template.remoteHost = file.vaultPath
      template.remoteVaultId = file.remoteVaultId
      template.remoteAccess = 'write'
    }
    vaults.push(vaultData(template, file.images, file.categories))
  }
  /** Open sessions in open order; `dataById` maps each to the vault it opened. */
  let openSessions: VaultSession[] = []
  const dataById = new Map<string, VaultData>()
  let activeId: string | null = null
  /** Most recently active last; main re-activates from the end when the active one closes. */
  let activationOrder: string[] = []
  let nextFreshVault = 2
  const openVaultsListeners = new Set<(event: OpenVaultsState) => void>()

  const listState = (): OpenVaultsState => ({
    sessions: openSessions.map((session) => ({ ...session })),
    activeSessionId: activeId
  })
  const broadcast = (): void => {
    const state = listState()
    // IPC events arrive asynchronously, like main's `webContents.send`.
    queueMicrotask(() => notify(openVaultsListeners, state))
  }
  const activate = (sessionId: string): void => {
    activeId = sessionId
    activationOrder = [...activationOrder.filter((id) => id !== sessionId), sessionId]
  }
  /** The most recently active unlocked vault, else the newest unlocked one never activated. */
  const activateMostRecent = (): void => {
    const usable = (id: string): boolean =>
      openSessions.some((session) => session.id === id && !session.locked)
    const next =
      activationOrder.findLast(usable) ?? openSessions.findLast((session) => usable(session.id))?.id
    if (next) activate(next)
    else activeId = null
  }
  const addOpenSession = (data: VaultData, session: VaultSession, makeActive: boolean): void => {
    openSessions = [...openSessions.filter((open) => open.id !== session.id), session]
    dataById.set(session.id, data)
    if (makeActive) activate(session.id)
  }
  const removeOpenSession = (sessionId: string): void => {
    openSessions = openSessions.filter((session) => session.id !== sessionId)
    dataById.delete(sessionId)
    activationOrder = activationOrder.filter((id) => id !== sessionId)
    if (activeId === sessionId) activateMostRecent()
  }
  const openSessionFor = (data: VaultData): VaultSession | undefined =>
    openSessions.find((session) => dataById.get(session.id) === data)
  /** The vault a path opens: a known file, else the primary one (fresh if it is open elsewhere). */
  const vaultForPath = (vaultPath: string, remote = false): VaultData => {
    const known = vaults.find((data) => data.template.vaultPath === vaultPath)
    if (known) return known
    const primaryOpen = openSessionFor(primary)
    if (!primaryOpen || primaryOpen.vaultPath === vaultPath) return primary
    const fresh = vaultData({
      id: `session-${nextFreshVault++}`,
      vaultPath,
      lockMode: 'open',
      openedAt: '2026-05-15T10:00:00.000Z'
    })
    if (remote) fresh.template.source = 'remote'
    vaults.push(fresh)
    return fresh
  }

  if (primarySession) addOpenSession(primary, { ...primarySession }, true)
  for (const [index, file] of (seed.vaults ?? []).entries()) {
    if (!file.open && !file.locked) continue
    const data = vaults[index + 1]
    const session: VaultSession = { ...data.template }
    if (file.locked) session.locked = true
    addOpenSession(data, session, activeId === null && !file.locked)
  }

  const files = new Map<string, DummyFile>()
  for (const file of seed.files ?? []) files.set(file.path, file)
  const folders = new Map<string, BulkIngestFolder>()
  const cleanedFolders: string[] = []
  const trashedPaths: string[] = []
  const passwordMode = seed.vaultPassword !== undefined
  let server: VaultServerInfo = {
    state: 'stopped',
    networkAddresses: [],
    lanEnabled: false,
    requiresPassword: passwordMode,
    authMode: passwordMode ? 'password' : seed.pairing?.required ? 'pairing' : 'open',
    defaultAccess: 'read',
    itemRules: [],
    protocolVersion: 5,
    ...seed.server
  }
  const pairing = {
    required: seed.pairing?.required ?? false,
    code: seed.pairing?.code ?? '482915',
    expiresInMs: seed.pairing?.expiresInMs ?? 60_000,
    devices: [...(seed.pairing?.devices ?? [])]
  }
  const pairingStatus = (): PairingStatus => {
    const available = server.authMode !== 'password'
    const status: PairingStatus = { required: available && pairing.required, available }
    if (status.required && server.state === 'running') {
      status.code = pairing.code
      status.expiresInMs = pairing.expiresInMs
    }
    return status
  }
  /** LAN vaults this device holds a device key for, by vault id. */
  const pairedLanVaults = new Set(
    (seed.lan ?? []).filter((lanVault) => lanVault.paired).map(lanVaultId)
  )
  let nextImportId = 1
  let nextFolderId = 1
  const faults = new Faults()
  const compressionListeners = new Set<(event: CompressionProgressEvent) => void>()
  const migrationListeners = new Set<(event: MigrationProgressEvent) => void>()
  const tagRebuildListeners = new Set<(event: TagRebuildProgressEvent) => void>()
  const sessionLostListeners = new Set<(event: SessionLostEvent) => void>()
  const novelAiDownloads = new Map<string, NovelAiDownload>()
  let novelAiCaptureSessionId: string | null = null
  const dialogs: FakeVault['dialogs'] = {
    selectImportFiles: [],
    selectBulkIngestFolder: [],
    selectOpenVaultPath: [],
    selectCreateVaultPath: []
  }

  const categoryTitle = (data: VaultData, id: string): string =>
    data.categories.find((category) => category.id === id)?.title ?? id

  /** A list row as the vault server builds it: captions only as a title and a search blob. */
  const toThumbnail = (data: VaultData, image: DummyImage): Thumbnail => {
    const categories = image.categoryIds.map((id) => ({ id, title: categoryTitle(data, id) }))
    const primary =
      image.captions.find((caption) => caption.type === 'generic') ?? image.captions[0]
    return {
      imageId: image.imageId,
      createdAt: image.createdAt,
      primaryCaption: primary?.text,
      searchText: [
        ...image.captions.map((caption) => caption.text.toLowerCase()),
        ...categories.map((category) => category.title.toLowerCase())
      ].join('\n'),
      categories
    }
  }

  const sortedImages = (data: VaultData = primary): DummyImage[] =>
    [...data.images.values()].sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt))

  const thumbnailPage = (request: ThumbnailPageRequest): ThumbnailPage => {
    const data = requireSession(request.sessionId)
    const wanted = request.imageIds ? new Set(request.imageIds) : null
    const matching = sortedImages(data).filter(
      (image) =>
        (!wanted || wanted.has(image.imageId)) &&
        (!request.categoryId || image.categoryIds.includes(request.categoryId))
    )
    const offset = request.offset ?? 0
    const limit = request.limit
    const items = matching.slice(offset, offset + limit).map((image) => toThumbnail(data, image))
    const nextOffset = offset + limit < matching.length ? offset + limit : undefined
    return { items, limit, offset, total: matching.length, nextOffset }
  }

  const tagSummaries = (data: VaultData = primary): TagSummary[] => {
    if (data.tags) return data.tags
    const byKey = new Map<string, TagSummary>()
    for (const image of sortedImages(data)) {
      for (const caption of image.captions) {
        const normalizedText = caption.text.trim().toLowerCase()
        const key = `${caption.type}:${normalizedText}`
        if (!byKey.has(key)) {
          byKey.set(key, { type: caption.type, text: caption.text, normalizedText, imageCount: 0 })
        }
      }
    }
    return [...byKey.values()].map((tag) => ({ ...tag, imageCount: tagImageIds(data, tag).length }))
  }

  /** A tag's images, newest first: exact caption text and type, as the vault matches them. */
  const tagImageIds = (data: VaultData, tag: Pick<TagSummary, 'type' | 'text'>): string[] =>
    sortedImages(data)
      .filter((image) =>
        image.captions.some((caption) => caption.type === tag.type && caption.text === tag.text)
      )
      .map((image) => image.imageId)

  const categoryList = (data: VaultData = primary): Category[] =>
    data.categories.map((category) => ({
      ...category,
      imageCount: [...data.images.values()].filter((image) =>
        image.categoryIds.includes(category.id)
      ).length
    }))

  /** The vault behind an open, unlocked session (the active one when no id is given). */
  const requireSession = (sessionId: string | undefined): VaultData => {
    const id = sessionId ?? activeId
    const open = openSessions.find((session) => session.id === id)
    const data = id ? dataById.get(id) : undefined
    if (!open || open.locked || !data) throw vaultError('closed_session')
    return data
  }
  const vaultByRef = (ref: string): VaultData => {
    const data =
      dataById.get(ref) ??
      vaults.find(
        (candidate) => candidate.template.vaultPath === ref || candidate.template.id === ref
      )
    if (!data) throw new Error(`No fake vault ${ref}`)
    return data
  }
  const externalEdits = (data: VaultData): FakeExternalEdits => ({
    addImage(image) {
      data.images.set(image.imageId, cloneImage(image))
    },
    deleteImage(imageId) {
      data.images.delete(imageId)
    },
    assignCategory(imageId, categoryId) {
      const image = data.images.get(imageId)
      if (image && !image.categoryIds.includes(categoryId)) image.categoryIds.push(categoryId)
    },
    addFile(file) {
      files.set(file.path, file)
    }
  })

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

  /** Opens (or returns the already open session of) a vault, like main's open handlers. */
  const openData = (
    data: VaultData,
    session: VaultSession,
    activateIt: boolean | undefined
  ): VaultSession => {
    const existing = openSessionFor(data)
    if (existing && !existing.locked) {
      if (activateIt !== false) activate(existing.id)
      broadcast()
      return { ...existing }
    }
    addOpenSession(data, session, activateIt !== false || activeId === null)
    broadcast()
    return { ...session }
  }

  /**
   * The LAN vault at `host`, after checking it answers and accepts the login. A correct
   * pairing code pairs this device, so later logins need no code.
   */
  /** The LAN vaults shared at `host`, if it is a LAN host; throws for an address that never answers. */
  const lanVaultsAt = (host: string): FakeLanVault[] => {
    const endpoint = fakeEndpoint(host)
    const shared = (seed.lan ?? []).filter((candidate) =>
      candidate.addresses.some((address) => fakeEndpoint(address) === endpoint)
    )
    if (
      shared.some((lanVault) =>
        lanVault.unreachable?.some((address) => fakeEndpoint(address) === endpoint)
      )
    ) {
      throw vaultError('unreachable_host')
    }
    return shared
  }

  const checkLanVault = (
    host: string,
    vaultId: string,
    login: { password?: string; pairingCode?: string }
  ): FakeLanVault | undefined => {
    const { password, pairingCode } = login
    const shared = lanVaultsAt(host)
    if (shared.length === 0) return undefined
    const lanVault = shared.find((candidate) => lanVaultId(candidate) === vaultId)
    if (!lanVault) throw vaultError('invalid_vault')
    if (lanVault.password !== undefined && password !== lanVault.password) {
      throw vaultError(password ? 'wrong_password' : 'missing_password')
    }
    if (lanVault.pairingCode !== undefined && !pairedLanVaults.has(lanVaultId(lanVault))) {
      if (!pairingCode) throw vaultError('pairing_required')
      if (pairingCode !== lanVault.pairingCode) throw vaultError('wrong_code')
      pairedLanVaults.add(lanVaultId(lanVault))
    }
    return lanVault
  }

  const impl: Pick<NaiVaultApi, AsyncApiMethod> = {
    async createVault(request) {
      const data = vaultForPath(request.vaultPath)
      return openData(
        data,
        {
          ...(data.primary ? activeSession : data.template),
          id: data.template.id,
          vaultPath: request.vaultPath,
          lockMode: request.lockMode
        },
        request.activate
      )
    },
    async openVault(request) {
      const data = vaultForPath(request.vaultPath)
      const passwordProtected = data.primary && seed.vaultPassword !== undefined
      if (passwordProtected && !openSessionFor(data)) {
        if (!request.password) throw vaultError('missing_password')
        if (request.password !== seed.vaultPassword) throw vaultError('wrong_password')
      }
      return openData(
        data,
        {
          ...(data.primary ? activeSession : data.template),
          id: data.template.id,
          vaultPath: request.vaultPath,
          lockMode: passwordProtected ? 'password' : 'open'
        },
        request.activate
      )
    },
    async closeVault(request) {
      const sessionId = request?.sessionId ?? activeId
      if (sessionId) removeOpenSession(sessionId)
      broadcast()
      return { closed: true }
    },
    async closeAllVaults() {
      openSessions = []
      dataById.clear()
      activationOrder = []
      activeId = null
      broadcast()
      return { closed: true }
    },
    async getSession() {
      const active = openSessions.find((session) => session.id === activeId)
      return active ? { ...active } : null
    },
    async listOpenVaults() {
      return listState()
    },
    async setActiveVault(request) {
      const target = openSessions.find((session) => session.id === request.sessionId)
      if (!target || target.locked) throw vaultError('closed_session')
      activate(target.id)
      broadcast()
      return listState()
    },
    async connectRemoteVault(request) {
      checkLanVault(request.host, request.vaultId, request)
      const vaultPath = `remote://${request.host}#${request.vaultId}`
      const data = vaultForPath(vaultPath, true)
      const session: VaultSession = {
        ...(data.primary ? activeSession : data.template),
        id: data.template.id,
        vaultPath,
        source: 'remote',
        remoteHost: request.host,
        remoteVaultId: request.vaultId,
        remoteAccess: 'read'
      }
      if (request.displayName) session.displayName = request.displayName
      if (request.computerName) session.remoteComputerName = request.computerName
      return openData(data, session, request.activate)
    },
    async verifyRemoteVault(request) {
      const endpoint = fakeEndpoint(request.host)
      const lanVault = checkLanVault(request.host, request.vaultId, request)
      if (lanVault) {
        return {
          endpoint,
          vaultId: request.vaultId,
          authRequired: lanVault.password !== undefined,
          authMode: lanAuthMode(lanVault),
          mode: 'read',
          fileName: lanVault.fileName,
          computerName: lanVault.computerName
        }
      }
      if (seed.vaultPassword !== undefined && request.password !== seed.vaultPassword) {
        throw vaultError(request.password ? 'wrong_password' : 'missing_password')
      }
      return {
        endpoint,
        vaultId: request.vaultId,
        authRequired: seed.vaultPassword !== undefined,
        authMode: seed.vaultPassword !== undefined ? 'password' : 'open',
        mode: 'read'
      }
    },
    async scanRemoteVaults() {
      const hosts = new Map<string, FakeLanVault[]>()
      for (const lanVault of seed.lan ?? []) {
        hosts.set(lanVault.instanceId, [...(hosts.get(lanVault.instanceId) ?? []), lanVault])
      }
      return [...hosts.values()].map((shared) => lanHost(shared))
    },
    async listRemoteVaults(request) {
      const shared = lanVaultsAt(request.host)
      if (shared.length > 0) return lanHost(shared, [fakeEndpoint(request.host)])
      // Any other address answers as a host sharing one vault, guarded by the seed's password.
      return {
        addresses: [fakeEndpoint(request.host)],
        instanceId: `manual-${fakeEndpoint(request.host)}`,
        computerName: 'Server',
        vaults: [
          {
            vaultId: 'vault-manual',
            fileName: 'remote.naivl',
            authMode: seed.vaultPassword !== undefined ? 'password' : 'open',
            authRequired: seed.vaultPassword !== undefined,
            mode: 'read'
          }
        ]
      }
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
    async getPairingStatus(request) {
      requireSession(request?.sessionId)
      return pairingStatus()
    },
    async setPairingRequired(request) {
      requireSession(request.sessionId)
      if (server.authMode === 'password') throw vaultError('not_implemented')
      pairing.required = request.required
      server = { ...server, authMode: request.required ? 'pairing' : 'open' }
      return pairingStatus()
    },
    async listPairedDevices(request) {
      requireSession(request?.sessionId)
      return pairing.devices.map((device) => ({ ...device }))
    },
    async removePairedDevice(request) {
      requireSession(request.sessionId)
      const before = pairing.devices.length
      pairing.devices = pairing.devices.filter((device) => device.id !== request.deviceId)
      return { removed: pairing.devices.length < before }
    },
    async lockVaultServer(request) {
      requireSession(request.sessionId)
      openSessions = openSessions.map((session) =>
        session.id === request.sessionId ? { ...session, locked: true } : session
      )
      if (activeId === request.sessionId) activateMostRecent()
      broadcast()
    },
    async unlockVaultServer(request) {
      if (seed.vaultPassword !== undefined && request.password !== seed.vaultPassword) {
        throw vaultError(request.password ? 'wrong_password' : 'missing_password')
      }
      const locked = openSessions.filter((session) => session.locked)
      const target = request.sessionId
        ? locked.find((session) => session.id === request.sessionId)
        : locked.length === 1
          ? locked[0]
          : undefined
      if (!target) {
        // No locked session is listed: model the pre-multi-vault hosted unlock of the primary.
        return openData(primary, { ...activeSession }, true)
      }
      const unlocked: VaultSession = { ...target, locked: false }
      openSessions = openSessions.map((session) => (session.id === target.id ? unlocked : session))
      activate(target.id)
      broadcast()
      return { ...unlocked }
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
      const data = requireSession(request.sessionId)
      return {
        algorithm: request.algorithm,
        originalVaultSize: 10 * 1024 * 1024,
        currentVaultSize: 6 * 1024 * 1024,
        originalPayloadBytes: 8 * 1024 * 1024,
        storedPayloadBytes: 4 * 1024 * 1024,
        processed: data.images.size,
        remaining: 0,
        total: data.images.size,
        finalized: true
      }
    },
    async migrateVaultSchema(request) {
      return { schemaVersion: 3, backcompatTarget: request.backcompatTarget, migrated: true }
    },
    async rebuildTags(request) {
      return { rebuiltCount: tagSummaries(requireSession(request.sessionId)).length }
    },
    async loadThumbnailPage(request) {
      return thumbnailPage(request)
    },
    async loadImageCaptions(request) {
      const image = requireSession(request.sessionId).images.get(request.imageId)
      return image ? image.captions.map(({ type, text }) => ({ type, text })) : []
    },
    async loadTagSummaries(sessionId) {
      return tagSummaries(requireSession(sessionId)).map((tag) => ({ ...tag }))
    },
    async loadTagImageIds(request) {
      return tagImageIds(requireSession(request.sessionId), request)
    },
    async loadCategories(sessionId) {
      return categoryList(requireSession(sessionId))
    },
    async loadFullImage(request) {
      const image = requireSession(request.sessionId).images.get(request.imageId)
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
      return requireSession(request.sessionId).images.get(request.imageId)?.metadata ?? null
    },
    async copyFullImage(request) {
      if (!requireSession(request.sessionId).images.has(request.imageId)) {
        throw vaultError('missing_file')
      }
      return { copied: true }
    },
    async insertImage(request) {
      const data = requireSession(request.sessionId)
      const imageId = request.imageId ?? `inserted-${nextImportId++}`
      data.images.set(imageId, {
        imageId,
        createdAt: new Date(request.createdAt ?? Date.now()).toISOString(),
        captions: [],
        categoryIds: []
      })
      return { imageId }
    },
    async deleteImage(request) {
      return { deleted: requireSession(request.sessionId).images.delete(request.imageId) }
    },
    async addCategory(request) {
      const data = requireSession(request.sessionId)
      const categoryId = `category-${data.nextCategoryId++}`
      data.categories.push({ id: categoryId, title: request.title })
      return { categoryId }
    },
    async deleteCategory(request) {
      const data = requireSession(request.sessionId)
      const before = data.categories.length
      data.categories = data.categories.filter((category) => category.id !== request.categoryId)
      for (const image of data.images.values()) {
        image.categoryIds = image.categoryIds.filter((id) => id !== request.categoryId)
      }
      return { deleted: data.categories.length < before }
    },
    async assignCategory(request) {
      const data = requireSession(request.sessionId)
      const image = data.images.get(request.imageId)
      if (!image) throw vaultError('missing_file')
      if (!data.categories.some((category) => category.id === request.categoryId)) {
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
      const data = requireSession(request.sessionId)
      const file = files.get(request.filePath)
      if (!file) throw vaultError('missing_file')
      if (!file.metadata) throw vaultError('missing_metadata')
      const imageId = `imported-${nextImportId++}`
      data.images.set(imageId, {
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
      return { autoCategoryIds: [...requireSession(sessionId).novelAiConfig.autoCategoryIds] }
    },
    async setNovelAiConfig(request) {
      const data = requireSession(request.sessionId)
      data.novelAiConfig = { autoCategoryIds: [...request.config.autoCategoryIds] }
      return { autoCategoryIds: [...data.novelAiConfig.autoCategoryIds] }
    },
    async getNovelAiCaptureVault() {
      const open = openSessions.find((session) => session.id === novelAiCaptureSessionId)
      if (!open || open.locked) novelAiCaptureSessionId = null
      return { sessionId: novelAiCaptureSessionId }
    },
    async setNovelAiCaptureVault(request) {
      if (request.sessionId !== null) requireSession(request.sessionId)
      novelAiCaptureSessionId = request.sessionId
      return { sessionId: novelAiCaptureSessionId }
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
    closeAllVaults: wrap('closeAllVaults'),
    getSession: wrap('getSession'),
    listOpenVaults: wrap('listOpenVaults'),
    setActiveVault: wrap('setActiveVault'),
    onOpenVaultsChanged: vi.fn<NaiVaultApi['onOpenVaultsChanged']>((listener) =>
      subscribe(openVaultsListeners, listener)
    ),
    connectRemoteVault: wrap('connectRemoteVault'),
    verifyRemoteVault: wrap('verifyRemoteVault'),
    scanRemoteVaults: wrap('scanRemoteVaults'),
    listRemoteVaults: wrap('listRemoteVaults'),
    getVaultServer: wrap('getVaultServer'),
    startVaultServer: wrap('startVaultServer'),
    stopVaultServer: wrap('stopVaultServer'),
    updateVaultServerAccess: wrap('updateVaultServerAccess'),
    lockVaultServer: wrap('lockVaultServer'),
    unlockVaultServer: wrap('unlockVaultServer'),
    getPairingStatus: wrap('getPairingStatus'),
    setPairingRequired: wrap('setPairingRequired'),
    listPairedDevices: wrap('listPairedDevices'),
    removePairedDevice: wrap('removePairedDevice'),
    getVaultCompression: wrap('getVaultCompression'),
    compressVault: wrap('compressVault'),
    migrateVaultSchema: wrap('migrateVaultSchema'),
    rebuildTags: wrap('rebuildTags'),
    loadThumbnailPage: wrap('loadThumbnailPage'),
    loadImageCaptions: wrap('loadImageCaptions'),
    loadTagSummaries: wrap('loadTagSummaries'),
    loadTagImageIds: wrap('loadTagImageIds'),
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
    getNovelAiCaptureVault: wrap('getNovelAiCaptureVault'),
    setNovelAiCaptureVault: wrap('setNovelAiCaptureVault'),
    resolveNovelAiFileChooser: wrap('resolveNovelAiFileChooser'),
    onNovelAiFileChooser: vi.fn<NaiVaultApi['onNovelAiFileChooser']>(subscribeNovelAiFileChooser)
  }

  return {
    api,
    faults,
    dialogs,
    pairing: {
      get required() {
        return pairing.required
      },
      setCode(code, expiresInMs = 60_000) {
        pairing.code = code
        pairing.expiresInMs = expiresInMs
      },
      setExpiresInMs(expiresInMs) {
        pairing.expiresInMs = expiresInMs
      },
      addDevice(device) {
        pairing.devices.push({ ...device })
      },
      devices: () => pairing.devices.map((device) => ({ ...device })),
      get pairedLanVaults() {
        return [...pairedLanVaults]
      }
    },
    state: {
      imageIds: () => sortedImages().map((image) => image.imageId),
      image: (imageId) => {
        const image = primary.images.get(imageId)
        return image ? cloneImage(image) : undefined
      },
      categoryIdsOf: (imageId) => [...(primary.images.get(imageId)?.categoryIds ?? [])],
      categories: () => categoryList(),
      filePaths: () => [...files.keys()].sort(),
      get session() {
        const active = openSessions.find((session) => session.id === activeId)
        return active ? { ...active } : null
      },
      get openSessions() {
        return openSessions.map((session) => ({ ...session }))
      },
      get activeSessionId() {
        return activeId
      },
      cleanedFolders,
      trashedPaths
    },
    external: externalEdits(primary),
    externalFor: (ref) => externalEdits(vaultByRef(ref)),
    vaultState: (ref) => ({
      imageIds: () => sortedImages(vaultByRef(ref)).map((image) => image.imageId),
      categories: () => categoryList(vaultByRef(ref))
    }),
    emit: {
      vaultChanged(sessionId = activeId ?? activeSession.id) {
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
      sessionLost(reason = 'native worker exited', sessionId = activeId ?? undefined) {
        if (!sessionId || !openSessions.some((session) => session.id === sessionId)) return
        removeOpenSession(sessionId)
        notify(sessionLostListeners, { sessionId, reason })
        broadcast()
      },
      openVaultsChanged: broadcast
    }
  }
}

function lanVaultId(lanVault: FakeLanVault): string {
  return lanVault.vaultId ?? lanVault.instanceId
}

/** What a scan or an address lists for one host: its addresses and the vaults it shares. */
function lanHost(shared: FakeLanVault[], addresses?: string[]): RemoteHost {
  const [first] = shared
  return {
    addresses: addresses ?? [...first.addresses],
    instanceId: first.instanceId,
    computerName: first.computerName,
    vaults: shared.map((lanVault) => ({
      vaultId: lanVaultId(lanVault),
      fileName: lanVault.fileName,
      authMode: lanAuthMode(lanVault),
      authRequired: lanVault.password !== undefined,
      mode: 'read'
    }))
  }
}

function lanAuthMode(lanVault: FakeLanVault): ServerAuthMode {
  if (lanVault.password !== undefined) return 'password'
  return lanVault.pairingCode !== undefined ? 'pairing' : 'open'
}

/** `http://host:port` for a typed or announced address, the way main normalizes endpoints. */
function fakeEndpoint(host: string): string {
  const trimmed = host.trim().replace(/\/+$/, '')
  return /^[a-z][a-z\d+.-]*:\/\//i.test(trimmed) ? trimmed : `http://${trimmed}`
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
