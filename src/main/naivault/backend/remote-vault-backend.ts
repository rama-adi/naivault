import {
  createCipheriv,
  createDecipheriv,
  createSecretKey,
  randomUUID,
  type KeyObject
} from 'node:crypto'
import { Agent as HttpAgent, request as httpRequest, type IncomingHttpHeaders } from 'node:http'
import { Agent as HttpsAgent, request as httpsRequest } from 'node:https'
import { hostname } from 'node:os'
import { zstdDecompressSync } from 'node:zlib'
import { Encoder, type Options } from 'cbor-x'
import { createNaiVaultError, type NaiVaultError } from '../../../shared/errors'
import {
  attachNovelAiMetadataToPng,
  parseNovelAiMetadata,
  stripNovelAiMetadataFromPng
} from '../import-support'
import type {
  AddCategoryResponse,
  AddCategoryRequest,
  AssignCategoryResponse,
  AssignCategoryRequest,
  Category,
  CompressVaultResponse,
  DeleteCategoryResponse,
  DeleteCategoryRequest,
  DeleteImageResponse,
  DeleteImageRequest,
  FullImage,
  FullImageRequest,
  GalleryFilters,
  ImageCaptionsRequest,
  ImageMetadataRequest,
  ImportPreview,
  InsertImageResponse,
  InsertImageRequest,
  MigrateVaultSchemaResponse,
  NovelAIMetadata,
  RebuildTagsResponse,
  ServerAuthMode,
  TagImageIdsRequest,
  TagSummary,
  ThumbnailCaption,
  ThumbnailImage,
  ThumbnailPage,
  ThumbnailPageRequest,
  ThumbnailRequest,
  VaultCompressionConfig,
  VaultSession,
  VerifyRemoteVaultResponse
} from '../../../shared/types'
import type { DeviceCredential, DeviceCredentialStore } from '../device-credentials'
import { loadNativeModule } from '../native-module'
import type { NativeSessionKeys, NativeTransportModule, VaultBackend } from './types'
import { parseLabel } from '../untrusted'

interface RemoteCategory {
  id: string
  title: string
  image_count?: number
}

/**
 * A `/v1/items` row: id, created_at (Unix seconds), primary caption, search
 * text (lowercase captions, then category titles, one per line) and category ids.
 */
type RemoteItem = [
  id: string,
  createdAt: number,
  primaryCaption: string | null,
  searchText: string,
  categoryIds: string[]
]

/** Captions in the store's order, as runs of one type. */
type RemoteCaptionRuns = Array<[type: string, texts: string[]]>

/** A `/v1/tags` row. */
type RemoteTag = [text: string, type: string, imageCount: number]

interface RemoteItemPage {
  items: RemoteItem[]
  total: number
  next_offset?: number | null
  /** Title of every category the rows reference, by id. */
  categories: Record<string, string>
}

/** One HTTP request as the transport sends it. */
export interface RemoteHttpRequest {
  url: URL
  method: 'GET' | 'POST'
  headers: Record<string, string>
  /** Sent with its `content-length` header set, never chunked. */
  body?: Uint8Array
  /** Aborted at the deadline or on close; the request must then reject with `signal.reason`. */
  signal: AbortSignal
}

/** One plain HTTP exchange, before any envelope is opened. */
export interface RemoteHttpResponse {
  status: number
  /** Lowercase names, as node:http reports them. */
  headers: IncomingHttpHeaders
  /** The whole body: the deadline covers it, not just the head. */
  body: Uint8Array<ArrayBuffer>
}

/** Sends one request; rejects when no HTTP answer arrives (refused, reset, aborted). */
export type RemoteHttpTransport = (request: RemoteHttpRequest) => Promise<RemoteHttpResponse>

/** An opened `/v1/x` reply: the status, type and body the inner route answered with. */
interface SealedReply {
  status: number
  contentType: string
  /** `body` is zstd-compressed (only for sessions that asked for it). */
  zstd: boolean
  body: Uint8Array<ArrayBuffer>
}

/** `GET /v1/info`. It is unauthenticated, so no field is trusted until parsed. */
interface RemoteInfoPayload {
  protocolVersion: number
  instanceId: string
  computerName: string
  vaults: unknown
}

/** One entry of `/v1/info`'s `vaults`. */
interface RemoteVaultPayload {
  id: string
  vaultId: string
  authMode: string
  mode: string
  fileName?: string
}

/** A host and the vaults it lets this client reach. */
export interface RemoteHostInfo {
  /** Random per run of the host's server. */
  instanceId: string
  computerName?: string
  vaults: RemoteVaultInfo[]
}

export interface RemoteVaultInfo {
  /**
   * Where the vault is mounted on the host, random per mount: the handshake
   * and every envelope name it, and the SPAKE2 server identity is bound to it.
   */
  mountId: string
  /** Stable for the vault; connects pick it and device credentials are stored under it. */
  vaultId: string
  authMode: ServerAuthMode
  mode: 'read' | 'write'
  fileName?: string
  /** The host's, repeated here for labels. */
  computerName?: string
}

/** `POST /v1/handshake` → 200. */
interface HandshakeAnswer {
  sessionId: string
  msg: Uint8Array
  confirm: Uint8Array
}

/** `POST /v1/handshake/confirm` → 200; `device` only for pairing logins. */
interface ConfirmAnswer {
  ok: boolean
  device?: Uint8Array
}

/** A plaintext error of the login routes. */
interface PlainErrorBody {
  error?: string
  authMode?: string
}

type HandshakeMode = 'password' | 'pairing' | 'device' | 'open'

/** One handshake: the mode, its SPAKE2 secret and, for device logins, the device id. */
interface HandshakeAttempt {
  mode: HandshakeMode
  secret: Uint8Array
  deviceId?: string
}

/** An established session: its vault's mount, its id and the two envelope keys. */
interface EnvelopeSession {
  /** Sessions belong to one mounted vault; every envelope names it in `x-vault`. */
  mountId: string
  id: string
  /** The session id as UTF-8: the AAD of every envelope in both directions. */
  aad: Buffer
  c2s: KeyObject
  s2c: KeyObject
  /** The host's own session. It never idles out and cannot re-handshake. */
  owner: boolean
}

/** What a connection logs in with again when its session is gone. */
interface RememberedLogin {
  /** A restarted server must still serve this vault. */
  vaultId: string
  password?: string
}

interface CallOptions {
  method?: 'GET' | 'POST' | 'DELETE'
  /** CBOR-encoded request body; `undefined` fields are left out. */
  body?: object
}

export interface RemoteVaultTransportOptions {
  /** Deadline for ordinary requests. Long polls get their requested timeout plus this margin. */
  requestTimeoutMs?: number
  /** Total attempts for idempotent reads, including the first request. */
  readAttempts?: number
  retryDelayMs?: number
  /** Ask for zstd replies. Defaults to true for every host except loopback. */
  compress?: boolean
  /**
   * Requests in flight at once (by default 4 on loopback, else 8); more wait
   * their turn. Change long polls never wait.
   */
  maxConcurrentRequests?: number
}

export type RemoteVaultBackendOptions = RemoteVaultTransportOptions & {
  /**
   * The vault to connect to among those the host shares. Without it, a host
   * sharing exactly one vault connects to that one.
   */
  vaultId?: string
  /** Where device keys from pairing are kept, by vault id. Without it they last for this connection. */
  credentials?: DeviceCredentialStore
  /** Sent once when pairing, so the host can list this device. Defaults to the computer name. */
  deviceName?: string
  /**
   * Wraps the node:http transport, e.g. to count bytes or to fake a server.
   * A seam for tests and benchmarks; the app leaves it out.
   */
  http?: (base: RemoteHttpTransport) => RemoteHttpTransport
}

/** What `connect` and `verify` log in with; which field is used depends on the server's auth mode. */
export interface RemoteLogin {
  password?: string
  /** The 6-digit code the host shows. Single use: once paired, the device key logs in. */
  pairingCode?: string
}

const PROTOCOL_VERSION = 4
/**
 * Default cap on requests in flight per backend. Each one holds a socket and
 * a server thread, and a scrolling gallery asks for dozens of tiles at once.
 * Over the network more requests in flight hide round trips; on loopback the
 * vault's single store lock serializes them anyway, and 4 loaded tiles as
 * fast as 8 with 8 fewer server threads.
 */
const MAX_CONCURRENT_REQUESTS = 8
const MAX_CONCURRENT_LOOPBACK_REQUESTS = 4
/**
 * Ids per `/v1/items?ids=` request. Content-hash ids are 68 characters, so
 * this keeps the query well inside the server's 64 KiB header limit.
 */
const IDS_PER_REQUEST = 400
const RETRYABLE_STATUSES = new Set([408, 425, 429, 502, 503, 504])
/**
 * Extra tries for a request whose connection was refused: it never reached
 * the server, so even a write is safe to send again. A host briefly refuses
 * connections while its server starts listening on the LAN or stops.
 */
const REFUSED_RETRIES = 3
/** Compressing loopback replies only costs CPU, so these never ask for zstd. */
const LOOPBACK_HOSTS = new Set(['127.0.0.1', 'localhost', '[::1]'])
const SERVER_AUTH_MODES = new Set<string>(['password', 'pairing', 'open'])

/** Envelope nonces: a direction prefix, then the u64 counter. */
const C2S_NONCE_PREFIX = 1
const S2C_NONCE_PREFIX = 2
/** Reserved for the pairing name and device credentials sealed during the handshake. */
const HANDSHAKE_COUNTER = 0
const TAG_BYTES = 16
const DEVICE_KEY_BYTES = 32
const ENVELOPE_CONTENT_TYPE = 'application/octet-stream'
/** Sockets beyond the request cap, for change long polls, which never wait for a slot. */
const LONG_POLL_SOCKETS = 8
/**
 * Idle keep-alive sockets close after this long, safely before the server
 * drops idle connections (15 s), so a request never goes out on a socket the
 * server is closing.
 */
const IDLE_SOCKET_MS = 10_000

/**
 * Plain CBOR as the Rust server's serde reads and writes it: maps instead of
 * cbor-x records, untagged byte strings for Uint8Arrays, and 64-bit integers
 * (cursors, timestamps, metadata numbers) as numbers rather than bigints.
 * Decoded byte strings are views into the decoded buffer, not copies.
 */
const cborOptions: Options & { int64AsNumber: boolean } = {
  useRecords: false,
  tagUint8Array: false,
  variableMapSize: true,
  // Honoured by the decoder but missing from cbor-x's Options typings.
  int64AsNumber: true
}
const cbor = new Encoder(cborOptions)

/** Body sent to `POST /v1/images`; image bytes travel as CBOR byte strings. */
interface RemoteInsertImagePayload {
  imageId?: string
  metadataCommentJson: string
  imageType: string
  image: Uint8Array
  thumbnail: Uint8Array
  createdAt?: number
}

/**
 * A client of one vault on a NaiVault host, protocol v4: the host serves all
 * its vaults on one port, `/v1/info` lists them, and this client picks one by
 * its vault id. A SPAKE2 login through the addon, then every request sealed
 * in an AES-256-GCM envelope (`/v1/x`) naming the vault's mount. The host app
 * uses the same client with its owner session, so local and network access
 * share one code path.
 */
export class RemoteVaultBackend implements VaultBackend {
  private session: EnvelopeSession | null = null
  /**
   * The last envelope counter spent. It never resets for the life of the
   * client, so no (key, nonce) pair can repeat even if a session is adopted
   * twice; counters are spent when a request is sent, not when it is queued,
   * so the server sees them within its 1024-counter replay window.
   */
  private counter = 0
  /** Null while closed and for owner sessions, which cannot log in again. */
  private remembered: RememberedLogin | null = null
  /** The device key this connection logs in with to a pairing vault. */
  private device: (DeviceCredential & { vaultId: string }) | undefined
  /** The re-handshake every request that hit the same lost session waits for. */
  private renewal: Promise<void> | null = null
  private connectionGeneration = 0
  private readonly activeRequests = new Set<AbortController>()
  private readonly requestSlots: RequestSlots
  private readonly envelopeUrl: URL
  /** Keep-alive sockets to this one server; idle ones never keep the process alive. */
  private readonly agent: HttpAgent
  private readonly http: RemoteHttpTransport
  private readonly compress: boolean
  private readonly transport: RemoteVaultTransportOptions
  private readonly credentials: DeviceCredentialStore | undefined
  private readonly deviceName: string
  private readonly vaultId: string | undefined

  constructor(
    private readonly endpoint: string,
    options: RemoteVaultBackendOptions = {}
  ) {
    const { credentials, deviceName, http, vaultId, ...transport } = options
    this.vaultId = vaultId
    this.transport = transport
    this.credentials = credentials
    this.deviceName = deviceName ?? hostname()
    this.envelopeUrl = new URL('/v1/x', `${endpoint}/`)
    const loopback = LOOPBACK_HOSTS.has(this.envelopeUrl.hostname)
    this.compress = transport.compress ?? !loopback
    const cap = Math.max(
      1,
      transport.maxConcurrentRequests ??
        (loopback ? MAX_CONCURRENT_LOOPBACK_REQUESTS : MAX_CONCURRENT_REQUESTS)
    )
    this.requestSlots = new RequestSlots(cap)
    const agentOptions = {
      keepAlive: true,
      maxSockets: cap + LONG_POLL_SOCKETS,
      timeout: IDLE_SOCKET_MS,
      noDelay: true
    }
    this.agent =
      this.envelopeUrl.protocol === 'https:'
        ? new HttpsAgent(agentOptions)
        : new HttpAgent(agentOptions)
    const base: RemoteHttpTransport = (request) => sendHttp(this.agent, request)
    this.http = http ? http(base) : base
  }

  async connect(login: RemoteLogin = {}): Promise<VaultSession> {
    const info = await this.login(login)
    return {
      id: randomUUID(),
      vaultPath: remoteVaultPath(this.endpoint, info.vaultId),
      lockMode: info.authMode === 'password' ? 'password' : 'open',
      openedAt: new Date().toISOString(),
      source: 'remote',
      remoteHost: this.endpoint,
      remoteVaultId: info.vaultId,
      remoteAccess: info.mode,
      displayName: info.fileName,
      remoteComputerName: info.computerName
    }
  }

  /**
   * Logs in the same way `connect` does, then drops the session so nothing
   * stays signed in. A pairing it did stays: the device key is stored, so a
   * following `connect` logs in without a code. Callers use a throwaway
   * instance per check.
   */
  async verify(login: RemoteLogin = {}): Promise<VerifyRemoteVaultResponse> {
    try {
      const info = await this.login(login)
      return {
        endpoint: this.endpoint,
        vaultId: info.vaultId,
        authRequired: info.authMode === 'password',
        authMode: info.authMode,
        mode: info.mode,
        fileName: info.fileName,
        computerName: info.computerName
      }
    } finally {
      await this.closeVault()
    }
  }

  /**
   * Lists the vaults the host lets this client reach, without logging in to
   * any. Callers use a throwaway instance per check.
   */
  async describeHost(): Promise<RemoteHostInfo> {
    try {
      return await this.readInfo(this.reset())
    } finally {
      await this.closeVault()
    }
  }

  /**
   * Adopts the owner session of the host's own vault instead of logging in:
   * the host has already unlocked the vault, so no secret is involved. The
   * credentials come from the `startServer` call that mounted the vault.
   */
  connectWithOwnerSession(mountId: string, sessionId: string, ownerKey: Uint8Array): void {
    this.reset()
    const keys = transportModule().ownerSessionKeys(asBuffer(ownerKey), sessionId)
    this.session = envelopeSession(mountId, sessionId, keys, true)
  }

  /** Forgets the session, the remembered login and everything in flight. */
  private reset(): number {
    this.abortActiveRequests()
    this.session = null
    this.remembered = null
    this.device = undefined
    this.renewal = null
    return ++this.connectionGeneration
  }

  private async login(login: RemoteLogin): Promise<RemoteVaultInfo> {
    return this.authenticate(this.reset(), login)
  }

  /**
   * Reads `/v1/info`, finds the vault, and logs in the way it asks. When the
   * mode changes in between (the host switched pairing on or off), the
   * handshake answers 409 `auth_mode` and the info is read once more.
   * `vaultId` is the vault a lost session belonged to: a connection never
   * moves to another vault silently.
   */
  private async authenticate(
    generation: number,
    login: RemoteLogin,
    vaultId?: string
  ): Promise<RemoteVaultInfo> {
    for (let attempt = 1; ; attempt += 1) {
      const info = pickVault(await this.readInfo(generation), vaultId ?? this.vaultId, {
        renewing: vaultId !== undefined
      })
      let session: EnvelopeSession
      try {
        session = await this.logIn(generation, info, login)
      } catch (error) {
        if (!(error instanceof AuthModeChangedError)) throw error
        if (attempt === 1) continue
        throw createNaiVaultError('native_failure', 'The server keeps changing how clients log in')
      }
      if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
      this.session = session
      this.remembered = { vaultId: info.vaultId, password: login.password }
      return info
    }
  }

  private async readInfo(generation: number): Promise<RemoteHostInfo> {
    const { response } = await this.send(
      generation,
      new URL('/v1/info', `${this.endpoint}/`),
      () => ({ request: { method: 'GET', headers: {} }, context: undefined })
    )
    if (response.status < 200 || response.status >= 300) {
      if (response.status === 429) throw createNaiVaultError('rate_limited')
      throw createNaiVaultError('invalid_vault', `Remote server returned ${response.status}`)
    }
    const info = parseRemoteInfo(decodeOrNull(response.body))
    if (!info) throw createNaiVaultError('invalid_vault', 'Protocol mismatch')
    return info
  }

  private async logIn(
    generation: number,
    info: RemoteVaultInfo,
    login: RemoteLogin
  ): Promise<EnvelopeSession> {
    if (info.authMode === 'password') {
      if (!login.password) throw createNaiVaultError('missing_password')
      const secret = Buffer.from(login.password)
      return (
        await this.handshake(generation, info, { mode: 'password', secret }, 'wrong_password')
      ).session
    }
    if (info.authMode === 'open') {
      // Open vaults run SPAKE2 with an empty secret; a password given anyway is ignored.
      const secret = new Uint8Array(0)
      return (await this.handshake(generation, info, { mode: 'open', secret }, 'native_failure'))
        .session
    }
    return this.logInPaired(generation, info, login.pairingCode)
  }

  /**
   * A pairing vault: the device key this device holds for the vault, else
   * the pairing code, which then yields a device key for every later login.
   */
  private async logInPaired(
    generation: number,
    info: RemoteVaultInfo,
    pairingCode: string | undefined
  ): Promise<EnvelopeSession> {
    const known =
      this.device?.vaultId === info.vaultId
        ? this.device
        : await this.credentials?.get(info.vaultId).catch(() => undefined)
    if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
    if (known) {
      const attempt: HandshakeAttempt = {
        mode: 'device',
        secret: known.deviceKey,
        deviceId: known.deviceId
      }
      try {
        const { session } = await this.handshake(generation, info, attempt)
        this.device = { vaultId: info.vaultId, ...known }
        return session
      } catch (error) {
        if (!(error instanceof WrongSecretError)) throw error
        // The host removed this device: its key is useless from now on.
        this.device = undefined
        await this.credentials?.delete(info.vaultId).catch(() => undefined)
      }
    }
    if (!pairingCode) throw createNaiVaultError('pairing_required')
    const secret = Buffer.from(pairingCode.trim())
    const { session, device } = await this.handshake(
      generation,
      info,
      { mode: 'pairing', secret },
      'wrong_code'
    )
    if (!device) throw createNaiVaultError('native_failure', 'The server sent no device key')
    // Codes are single use, so re-handshakes need the device key from here on.
    this.device = { vaultId: info.vaultId, ...device }
    // Best effort: a store that cannot write only means pairing again next run.
    await this.credentials?.set(info.vaultId, device).catch(() => undefined)
    return session
  }

  /**
   * One SPAKE2 login: `/v1/handshake`, then the server's key confirmation is
   * checked before this client confirms anything (`/v1/handshake/confirm`).
   * A different secret throws `wrongSecret` as a NaiVault error when given,
   * else a {@link WrongSecretError} for the caller to handle.
   */
  private async handshake(
    generation: number,
    info: RemoteVaultInfo,
    attempt: HandshakeAttempt,
    wrongSecret?: 'wrong_password' | 'wrong_code' | 'native_failure'
  ): Promise<{ session: EnvelopeSession; device?: DeviceCredential }> {
    const spake = transportModule().Spake2Client.start(asBuffer(attempt.secret), info.mountId)
    const zstd = this.compress
    const answer = await this.plainCall<Partial<HandshakeAnswer>>(generation, '/v1/handshake', {
      vault: info.mountId,
      mode: attempt.mode,
      deviceId: attempt.deviceId,
      msg: spake.message(),
      zstd
    })
    if (
      typeof answer?.sessionId !== 'string' ||
      !(answer.msg instanceof Uint8Array) ||
      !(answer.confirm instanceof Uint8Array)
    ) {
      throw createNaiVaultError('invalid_vault', 'Malformed handshake reply')
    }
    let keys: NativeSessionKeys
    try {
      keys = spake.finish(
        {
          mode: attempt.mode,
          deviceId: attempt.deviceId,
          zstd,
          instanceId: info.mountId,
          sessionId: answer.sessionId,
          serverMessage: asBuffer(answer.msg)
        },
        asBuffer(answer.confirm)
      )
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      if (!message.startsWith('wrong_secret')) throw createNaiVaultError('invalid_vault', message)
      if (wrongSecret) throw createNaiVaultError(wrongSecret)
      throw new WrongSecretError()
    }
    try {
      const confirm = keys.confirm
      if (!confirm) throw createNaiVaultError('native_failure', 'No key confirmation')
      const session = envelopeSession(info.mountId, answer.sessionId, keys, false)
      const pairing = attempt.mode === 'pairing'
      const confirmed = await this.plainCall<Partial<ConfirmAnswer>>(
        generation,
        '/v1/handshake/confirm',
        {
          vault: info.mountId,
          sessionId: answer.sessionId,
          confirm,
          name: pairing
            ? sealHandshakeSecret(keys.c2s, session.aad, Buffer.from(this.deviceName))
            : undefined
        }
      )
      const device = pairing
        ? openDeviceCredential(keys.s2c, session.aad, confirmed?.device)
        : undefined
      return { session, device }
    } finally {
      // The session imported its own copies of the keys.
      keys.c2s.fill(0)
      keys.s2c.fill(0)
    }
  }

  /** A plaintext login route: CBOR in, CBOR out, never retried (each attempt counts). */
  private async plainCall<T>(generation: number, path: string, body: object): Promise<T> {
    const bytes = encodeBody(body)
    const { response } = await this.send(
      generation,
      new URL(path, `${this.endpoint}/`),
      () => ({
        request: {
          method: 'POST',
          body: bytes,
          headers: {
            'content-type': 'application/cbor',
            'content-length': String(bytes.byteLength)
          }
        },
        context: undefined
      }),
      { attempts: 1 }
    )
    if (response.status >= 200 && response.status < 300) {
      // SAFETY: callers name the documented reply of each login route and
      // check every field they read before trusting it.
      return decodeOrNull(response.body) as T
    }
    throw loginError(response)
  }

  async createVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  async openVault(): Promise<VaultSession> {
    throw createNaiVaultError('not_implemented')
  }

  /**
   * Ends the connection and forgets its secret; a stored device key stays
   * stored. Its sockets close too; a later connect opens new ones.
   */
  async closeVault(): Promise<void> {
    this.reset()
    this.agent.destroy()
  }

  /**
   * One gallery page. `imageIds` pages through exactly those images (filters
   * then do not apply); otherwise the server filters, sorts and pages. A
   * caption type and text only filter together.
   */
  async loadThumbnailPage(request: ThumbnailPageRequest): Promise<ThumbnailPage> {
    if (request.imageIds) return this.loadThumbnailPageByIds(request, request.imageIds)
    const filters = request.filters ?? {}
    const offset = request.offset ?? 0
    const params = new URLSearchParams({
      limit: String(request.limit),
      offset: String(offset)
    })
    if (request.categoryId) params.set('categoryId', request.categoryId)
    if (filters.sort) params.set('sort', filters.sort)
    if (filters.categoryMode) params.set('categoryMode', filters.categoryMode)
    if (filters.categoryIds?.length) params.set('categoryIds', filters.categoryIds.join(','))
    const cutoff = createdWithinCutoff(filters.createdWithin)
    if (cutoff) params.set('minCreatedAt', String(Math.ceil(cutoff / 1000)))
    const captionType = filters.captionType?.trim()
    const captionText = filters.captionText?.trim()
    if (captionType) params.set('captionType', captionType)
    if (captionText) params.set('captionText', captionText)
    const search = filters.search?.trim()
    if (search) params.set('search', search)
    const page = await this.call<RemoteItemPage>(`/v1/items?${params}`)
    return {
      items: mapItems(page),
      limit: request.limit,
      offset,
      total: page.total,
      nextOffset: page.next_offset ?? undefined
    }
  }

  /** Pages through `imageIds` here, asking only for the current page's ids. */
  private async loadThumbnailPageByIds(
    request: ThumbnailPageRequest,
    imageIds: string[]
  ): Promise<ThumbnailPage> {
    const offset = request.offset ?? 0
    const pageIds = imageIds.slice(offset, offset + request.limit)
    const chunks: string[][] = []
    for (let start = 0; start < pageIds.length; start += IDS_PER_REQUEST) {
      chunks.push(pageIds.slice(start, start + IDS_PER_REQUEST))
    }
    const pages = await Promise.all(
      chunks.map((ids) =>
        this.call<RemoteItemPage>(
          `/v1/items?${new URLSearchParams({ limit: String(ids.length), ids: ids.join(',') })}`
        )
      )
    )
    const nextOffset = offset + pageIds.length
    return {
      items: pages.flatMap(mapItems),
      limit: request.limit,
      offset,
      total: imageIds.length,
      nextOffset: nextOffset < imageIds.length ? nextOffset : undefined
    }
  }

  /** Raw thumbnail bytes; the server types them and never zstd-compresses images. */
  async loadThumbnail(request: ThumbnailRequest): Promise<ThumbnailImage> {
    const reply = await this.exchange(
      'GET',
      `/v1/images/${encodeURIComponent(request.imageId)}/thumbnail`
    )
    return { mimeType: reply.contentType, data: reply.body }
  }

  async loadImageCaptions(request: ImageCaptionsRequest): Promise<ThumbnailCaption[]> {
    const runs = await this.call<RemoteCaptionRuns>(
      `/v1/images/${encodeURIComponent(request.imageId)}/captions`
    )
    return runs.flatMap(([type, texts]) => texts.map((text) => ({ type, text })))
  }

  async loadTagSummaries(): Promise<TagSummary[]> {
    const rows = await this.call<RemoteTag[]>('/v1/tags')
    return rows.map(([text, type, imageCount]) => ({
      text,
      normalizedText: text.trim().toLowerCase(),
      type,
      imageCount
    }))
  }

  async loadTagImageIds(request: TagImageIdsRequest): Promise<string[]> {
    const params = new URLSearchParams({ type: request.type, text: request.text })
    return this.call(`/v1/tags/images?${params}`)
  }

  async loadCategories(): Promise<Category[]> {
    return (await this.call<RemoteCategory[]>('/v1/categories')).map(mapCategory)
  }

  async loadFullImage(request: FullImageRequest): Promise<FullImage> {
    // Both requests start together; only PNGs carry metadata, so the metadata
    // outcome is ignored (never left unhandled) for any other format.
    const metadataRequest = request.includeMetadata
      ? this.loadMetadataJson(request.imageId)
      : undefined
    void metadataRequest?.catch(() => undefined)
    const reply = await this.exchange(
      'GET',
      `/v1/images/${encodeURIComponent(request.imageId)}/full`
    )
    const mimeType = reply.contentType
    const data = reply.body
    if (!metadataRequest || mimeType !== 'image/png') {
      return { imageId: request.imageId, mimeType, data }
    }
    const metadata = await metadataRequest
    return {
      imageId: request.imageId,
      mimeType,
      data: metadata ? attachNovelAiMetadataToPng(data, metadata) : data
    }
  }

  async loadImageMetadata(request: ImageMetadataRequest): Promise<NovelAIMetadata | null> {
    const metadata = await this.loadMetadataJson(request.imageId)
    return metadata ? parseNovelAiMetadata(metadata) : null
  }

  /** The stored NovelAI comment JSON, verbatim. */
  private async loadMetadataJson(imageId: string): Promise<string | null> {
    return this.call(`/v1/images/${encodeURIComponent(imageId)}/metadata`)
  }

  async getVaultCompression(): Promise<VaultCompressionConfig> {
    throw createNaiVaultError('not_implemented')
  }
  async compressVault(): Promise<CompressVaultResponse> {
    throw createNaiVaultError('not_implemented')
  }
  async migrateVaultSchema(): Promise<MigrateVaultSchemaResponse> {
    throw createNaiVaultError('not_implemented')
  }
  async rebuildTags(): Promise<RebuildTagsResponse> {
    throw createNaiVaultError('not_implemented')
  }
  /**
   * PNGs travel without their NovelAI comment chunk: the vault stores that
   * JSON on its own and `loadFullImage` re-attaches it, so sending it twice
   * would only cost bytes on the wire and in the vault.
   */
  async insertImage(request: InsertImageRequest): Promise<InsertImageResponse> {
    const strip = (bytes: Uint8Array): Uint8Array =>
      request.imageType === 'image/png'
        ? stripNovelAiMetadataFromPng(bytes, request.metadataCommentJson)
        : bytes
    const body: RemoteInsertImagePayload = {
      imageId: request.imageId,
      metadataCommentJson: request.metadataCommentJson,
      imageType: request.imageType,
      image: strip(request.image),
      thumbnail: strip(request.thumbnail),
      createdAt: request.createdAt
    }
    return this.call('/v1/images', { method: 'POST', body })
  }
  async deleteImage(request: DeleteImageRequest): Promise<DeleteImageResponse> {
    return this.call(`/v1/images/${encodeURIComponent(request.imageId)}`, { method: 'DELETE' })
  }
  async addCategory(request: AddCategoryRequest): Promise<AddCategoryResponse> {
    return this.call('/v1/categories', { method: 'POST', body: { title: request.title } })
  }
  async deleteCategory(request: DeleteCategoryRequest): Promise<DeleteCategoryResponse> {
    return this.call(`/v1/categories/${encodeURIComponent(request.categoryId)}`, {
      method: 'DELETE'
    })
  }
  async assignCategory(request: AssignCategoryRequest): Promise<AssignCategoryResponse> {
    return this.call(`/v1/images/${encodeURIComponent(request.imageId)}/categories`, {
      method: 'POST',
      body: { categoryId: request.categoryId }
    })
  }
  async previewImport(): Promise<ImportPreview> {
    throw createNaiVaultError('not_implemented')
  }

  /**
   * Long-polls the vault's change feed. Without `since` this answers
   * immediately with the current cursor (a baseline); with `since` it blocks
   * server-side until anything mutates or `timeoutMs` elapses, so callers can
   * loop on it to hear about changes the moment they happen.
   */
  async waitForChanges(
    since?: number,
    timeoutMs = 25_000
  ): Promise<{ changed: boolean; cursor: number }> {
    const params = new URLSearchParams({ timeoutMs: String(timeoutMs) })
    if (since !== undefined) params.set('since', String(since))
    const { cursor } = await this.call<{ cursor: number }>(`/v1/changes?${params}`)
    return { changed: since !== undefined && cursor !== since, cursor }
  }

  /** One CBOR round trip through the envelope. */
  private async call<T>(path: string, options: CallOptions = {}): Promise<T> {
    const { method = 'GET', body } = options
    const reply = await this.exchange(method, path, body ? encodeBody(body) : undefined)
    const payload = reply.zstd ? zstdDecompressSync(reply.body) : reply.body
    // SAFETY: callers pass the documented CBOR contract for each endpoint
    // (RemotePage, RemoteCaption, metadata JSON text, ...); the codec
    // yields the plain data model those contracts describe.
    return cbor.decode(payload) as T
  }

  /**
   * One request in a `POST /v1/x` envelope. It is sealed only once it holds a
   * request slot, and every retry is a new envelope with a new counter. A
   * plaintext 401 means the server lost the session (restart, idle expiry,
   * revoked device), a 404 `vault_not_found` that the vault's mount is gone
   * (the host closed it, or stopped sharing it): either way the client logs
   * in again once, shared with every other request that hit it, finding the
   * vault anew, and resends.
   */
  private async exchange(method: string, path: string, body?: Uint8Array): Promise<SealedReply> {
    const generation = this.connectionGeneration
    if (!this.session) throw createNaiVaultError('closed_session')
    const pathname = path.split('?', 1)[0]
    const attempts = method === 'GET' ? readAttempts(this.transport.readAttempts) : 1
    const timeoutMs = requestTimeout(path, this.transport.requestTimeoutMs ?? 15_000)
    // A parked long poll would hold its slot for up to a minute.
    const slots = pathname === '/v1/changes' ? undefined : this.requestSlots

    for (let renewed = false; ; renewed = true) {
      const { response, context } = await this.send(
        generation,
        this.envelopeUrl,
        () => {
          const session = this.session
          if (!session) throw new RequestCancelledError()
          const counter = ++this.counter
          const wire = sealRequest(session, counter, method, path, body)
          return {
            request: {
              method: 'POST',
              body: wire,
              headers: {
                'x-session': session.id,
                'x-vault': session.mountId,
                'content-type': ENVELOPE_CONTENT_TYPE,
                'content-length': String(wire.byteLength)
              }
            },
            context: { session, counter }
          }
        },
        { attempts, timeoutMs, slots }
      )
      const lost =
        response.status === 401 ||
        (response.status === 404 && errorCode(response.body) === 'vault_not_found')
      if (lost) {
        if (renewed || context.session.owner) {
          throw createNaiVaultError('closed_session', 'The server ended this session')
        }
        await this.renewSession(generation, context.session)
        continue
      }
      if (response.status !== 200) throw dataError(response.status, response.body)
      const reply = openReply(context.session, context.counter, response.body)
      if (reply.status >= 200 && reply.status < 300) return reply
      throw dataError(reply.status, reply.zstd ? zstdDecompressSync(reply.body) : reply.body)
    }
  }

  /**
   * Replaces a session the server no longer knows. Requests that hit the same
   * lost session share one login; a request whose session was already
   * replaced simply resends.
   */
  private async renewSession(generation: number, lost: EnvelopeSession): Promise<void> {
    if (this.session !== lost) return
    if (!this.renewal) {
      const remembered = this.remembered
      if (!remembered) throw createNaiVaultError('closed_session')
      const renewal = this.authenticate(
        generation,
        { password: remembered.password },
        remembered.vaultId
      ).then(() => undefined)
      const settle = (): void => {
        if (this.renewal === renewal) this.renewal = null
      }
      void renewal.then(settle, settle)
      this.renewal = renewal
    }
    await this.renewal
  }

  /**
   * One HTTP request with the transport's deadline, retries and request cap.
   * `prepare` builds the request once a slot is held, again for every retry,
   * and its `context` comes back with the final response. A rejected request
   * means the address never answered (refused, unreachable, timeout), a
   * different problem from the server saying no; only `attempts > 1` (safe
   * reads) are retried, because they cannot duplicate mutations. A refused
   * connection is the exception: nothing was sent, so any request retries it.
   */
  private async send<Context>(
    generation: number,
    url: URL,
    prepare: () => { request: Omit<RemoteHttpRequest, 'url' | 'signal'>; context: Context },
    options: { attempts?: number; timeoutMs?: number; slots?: RequestSlots } = {}
  ): Promise<{ response: RemoteHttpResponse; context: Context }> {
    const attempts = options.attempts ?? readAttempts(this.transport.readAttempts)
    const timeoutMs = options.timeoutMs ?? this.transport.requestTimeoutMs ?? 15_000
    const slots = options.slots
    let lastRejection: Error | undefined
    let refusals = 0

    for (let attempt = 1; attempt <= attempts; attempt += 1) {
      if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
      let sent: { response: RemoteHttpResponse; context: Context }
      try {
        const queued = slots?.acquire()
        if (queued) await queued
        try {
          // The vault may have closed while this request waited for a slot.
          if (generation !== this.connectionGeneration) throw new RequestCancelledError()
          const { request, context } = prepare()
          sent = { response: await this.sendWithTimeout({ ...request, url }, timeoutMs), context }
        } finally {
          slots?.release()
        }
      } catch (error) {
        lastRejection = error instanceof Error ? error : new Error(String(error))
        if (lastRejection instanceof RequestCancelledError) {
          throw createNaiVaultError('closed_session')
        }
        if (isRefused(lastRejection) && refusals < REFUSED_RETRIES) {
          refusals += 1
          // Not an attempt: the request never left this machine.
          attempt -= 1
          await retryDelay(25, refusals)
          continue
        }
        if (attempt < attempts) {
          await retryDelay(this.transport.retryDelayMs ?? 150, attempt)
          continue
        }
        throw createNaiVaultError(
          'unreachable_host',
          unreachableCause(this.endpoint, lastRejection)
        )
      }

      if (generation !== this.connectionGeneration) throw createNaiVaultError('closed_session')
      if (RETRYABLE_STATUSES.has(sent.response.status) && attempt < attempts) {
        await retryDelay(this.transport.retryDelayMs ?? 150, attempt, sent.response.headers)
        continue
      }
      return sent
    }

    // The loop always returns or throws; this keeps TypeScript's control-flow
    // analysis honest if its bounds are changed later.
    throw createNaiVaultError(
      'unreachable_host',
      unreachableCause(this.endpoint, lastRejection ?? new Error('Request failed'))
    )
  }

  /** One request with a deadline that covers the whole body, aborted by `closeVault` too. */
  private async sendWithTimeout(
    request: Omit<RemoteHttpRequest, 'signal'>,
    timeoutMs: number
  ): Promise<RemoteHttpResponse> {
    const controller = new AbortController()
    this.activeRequests.add(controller)
    const timer = setTimeout(() => controller.abort(new RequestTimeoutError(timeoutMs)), timeoutMs)
    try {
      return await this.http({ ...request, signal: controller.signal })
    } catch (error) {
      if (controller.signal.aborted && controller.signal.reason instanceof Error) {
        throw controller.signal.reason
      }
      throw error
    } finally {
      clearTimeout(timer)
      this.activeRequests.delete(controller)
    }
  }

  private abortActiveRequests(): void {
    for (const controller of this.activeRequests) controller.abort(new RequestCancelledError())
    this.activeRequests.clear()
  }
}

/** A FIFO counting semaphore: at most `limit` holders, served in arrival order. */
class RequestSlots {
  private held = 0
  private readonly waiting: Array<() => void> = []

  constructor(private readonly limit: number) {}

  /** Takes a free slot synchronously; only a full set of slots returns a promise to wait on. */
  acquire(): Promise<void> | undefined {
    if (this.held < this.limit) {
      this.held += 1
      return undefined
    }
    return new Promise<void>((resolve) => this.waiting.push(resolve))
  }

  release(): void {
    // A waiter takes over the released slot, so `held` stays the same.
    const next = this.waiting.shift()
    if (next) next()
    else this.held -= 1
  }
}

class RequestCancelledError extends Error {}

/** The server derived other keys: the secret was not the one it expects. */
class WrongSecretError extends Error {}

/** The handshake asked for a mode the server no longer allows (409 `auth_mode`). */
class AuthModeChangedError extends Error {}

class RequestTimeoutError extends Error {
  constructor(timeoutMs: number) {
    super(`Request timed out after ${timeoutMs}ms`)
  }
}

function requestTimeout(path: string, defaultTimeoutMs: number): number {
  const url = new URL(path, 'http://remote.invalid')
  if (url.pathname !== '/v1/changes') return defaultTimeoutMs
  const longPollMs = Number(url.searchParams.get('timeoutMs'))
  return Number.isFinite(longPollMs) && longPollMs >= 0
    ? Math.max(defaultTimeoutMs, longPollMs + 5_000)
    : defaultTimeoutMs
}

function readAttempts(configured: number | undefined): number {
  if (configured === undefined || !Number.isFinite(configured)) return 3
  return Math.min(5, Math.max(1, Math.floor(configured)))
}

async function retryDelay(
  baseMs: number,
  attempt: number,
  headers?: IncomingHttpHeaders
): Promise<void> {
  const retryAfter = headers?.['retry-after']
  const retryAfterMs = retryAfter === undefined ? NaN : Number(retryAfter) * 1_000
  const delayMs = Number.isFinite(retryAfterMs)
    ? Math.min(Math.max(0, retryAfterMs), 5_000)
    : Math.max(0, baseMs) * 2 ** (attempt - 1)
  if (delayMs > 0) await new Promise((resolve) => setTimeout(resolve, delayMs))
}

function parseRemoteInfo(payload: unknown): RemoteHostInfo | null {
  if (!(payload instanceof Object)) return null
  // SAFETY: only an object reaches here; every field is checked before use.
  const info = payload as Partial<Record<keyof RemoteInfoPayload, unknown>>
  if (info.protocolVersion !== PROTOCOL_VERSION) return null
  if (!isIdentifier(info.instanceId) || !Array.isArray(info.vaults)) return null
  const computerName = parseLabel(
    typeof info.computerName === 'string' ? info.computerName : undefined
  )
  const vaults = info.vaults.flatMap((entry: unknown) => {
    const vault = parseRemoteVault(entry, computerName)
    return vault ? [vault] : []
  })
  return { instanceId: info.instanceId, computerName, vaults }
}

function parseRemoteVault(entry: unknown, computerName?: string): RemoteVaultInfo | null {
  if (!(entry instanceof Object)) return null
  // SAFETY: only an object reaches here; every field is checked before use.
  const vault = entry as Partial<Record<keyof RemoteVaultPayload, unknown>>
  if (typeof vault.authMode !== 'string' || !SERVER_AUTH_MODES.has(vault.authMode)) return null
  if (!isIdentifier(vault.id) || !isIdentifier(vault.vaultId)) return null
  return {
    mountId: vault.id,
    vaultId: vault.vaultId,
    // SAFETY: checked against SERVER_AUTH_MODES above.
    authMode: vault.authMode as ServerAuthMode,
    mode: vault.mode === 'write' ? 'write' : 'read',
    fileName: parseLabel(typeof vault.fileName === 'string' ? vault.fileName : undefined),
    computerName
  }
}

/**
 * The vault a connection is for: the one with `vaultId`, or a host's only
 * vault when no id is given.
 */
function pickVault(
  host: RemoteHostInfo,
  vaultId: string | undefined,
  { renewing }: { renewing: boolean }
): RemoteVaultInfo {
  if (vaultId !== undefined) {
    const vault = host.vaults.find((candidate) => candidate.vaultId === vaultId)
    if (vault) return vault
    if (renewing) {
      throw createNaiVaultError('closed_session', 'The host no longer shares this vault')
    }
    throw createNaiVaultError('invalid_vault', 'The host does not share this vault')
  }
  const [only, ...others] = host.vaults
  if (!only) throw createNaiVaultError('invalid_vault', 'The host shares no vaults')
  if (others.length > 0) {
    throw createNaiVaultError('invalid_vault', 'The host shares several vaults; pick one')
  }
  return only
}

/** A remote session's `vaultPath`: the host's endpoint and which of its vaults. */
export function remoteVaultPath(endpoint: string, vaultId: string): string {
  return `${endpoint}#${vaultId}`
}

function isIdentifier(value: unknown): value is string {
  return typeof value === 'string' && value.length > 0 && value.length <= 128
}

let transportCrypto: NativeTransportModule | undefined

/** The addon's SPAKE2 client and owner-key derivation, loaded on first use. */
function transportModule(): NativeTransportModule {
  try {
    transportCrypto ??= loadNativeModule<NativeTransportModule>()
    return transportCrypto
  } catch (error) {
    throw createNaiVaultError('native_failure', error instanceof Error ? error : String(error))
  }
}

/** A Buffer over the same memory: the addon takes Buffers, the worker boundary yields Uint8Arrays. */
function asBuffer(bytes: Uint8Array): Buffer {
  return Buffer.isBuffer(bytes)
    ? bytes
    : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
}

/**
 * Imports both envelope keys once per session (they are reused for every
 * request); the AAD is kept encoded for the same reason.
 */
function envelopeSession(
  mountId: string,
  id: string,
  keys: NativeSessionKeys,
  owner: boolean
): EnvelopeSession {
  return {
    mountId,
    id,
    aad: Buffer.from(id),
    c2s: createSecretKey(keys.c2s),
    s2c: createSecretKey(keys.s2c),
    owner
  }
}

/**
 * The fixed-length CBOR body of a plain request, `undefined` fields left out.
 * Fixed length because the compact Rust HTTP reader accepts Content-Length
 * framing only, and an explicit length keeps node:http from choosing chunked.
 */
function encodeBody(body: object): Buffer {
  return cbor.encode(
    Object.fromEntries(Object.entries(body).filter(([, value]) => value !== undefined))
  )
}

/** Decodes a CBOR reply, or yields null for one that is not CBOR. */
function decodeOrNull(body: Uint8Array): unknown {
  try {
    return body.byteLength ? cbor.decode(body) : null
  } catch {
    return null
  }
}

/** A 96-bit GCM nonce: the 4-byte direction prefix, then the counter as a big-endian u64. */
function envelopeNonce(prefix: number, counter: number): Buffer {
  const nonce = Buffer.alloc(12)
  nonce.writeUInt32BE(prefix, 0)
  nonce.writeUInt32BE(Math.floor(counter / 0x1_0000_0000), 4)
  nonce.writeUInt32BE(counter >>> 0, 8)
  return nonce
}

/**
 * `counter || AES-256-GCM(c2s, CBOR {m, p, b?}) || tag`. The CBOR head is
 * written by hand and the body encrypted straight after it, so a large
 * upload is not copied into a CBOR encoder first.
 */
function sealRequest(
  session: EnvelopeSession,
  counter: number,
  method: string,
  path: string,
  body: Uint8Array | undefined
): Buffer {
  const nonce = envelopeNonce(C2S_NONCE_PREFIX, counter)
  const cipher = createCipheriv('aes-256-gcm', session.c2s, nonce)
  cipher.setAAD(session.aad)
  const head = cipher.update(sealedRequestHead(method, path, body?.byteLength))
  const sealedBody = body ? cipher.update(body) : undefined
  const final = cipher.final()
  const parts = [nonce.subarray(4), head]
  if (sealedBody) parts.push(sealedBody)
  parts.push(final, cipher.getAuthTag())
  return Buffer.concat(parts)
}

/** The CBOR map `{m, p, b?}` up to and including the head of `b`; the body bytes follow it. */
function sealedRequestHead(method: string, path: string, bodyLength: number | undefined): Buffer {
  // Map head, three 1-char keys and three item heads of at most 9 bytes.
  const head = Buffer.allocUnsafe(40 + Buffer.byteLength(method) + Buffer.byteLength(path))
  let at = 0
  head[at++] = 0xa0 | (bodyLength === undefined ? 2 : 3)
  at = writeCborText(head, at, 'm')
  at = writeCborText(head, at, method)
  at = writeCborText(head, at, 'p')
  at = writeCborText(head, at, path)
  if (bodyLength !== undefined) {
    at = writeCborText(head, at, 'b')
    at = writeCborHead(head, at, 2, bodyLength)
  }
  return head.subarray(0, at)
}

function writeCborText(out: Buffer, at: number, text: string): number {
  const end = writeCborHead(out, at, 3, Buffer.byteLength(text))
  return end + out.write(text, end)
}

/** A CBOR data item head: major type and argument, shortest encoding. */
function writeCborHead(out: Buffer, at: number, major: number, value: number): number {
  const type = major << 5
  if (value < 24) {
    out[at] = type | value
    return at + 1
  }
  if (value <= 0xff) {
    out[at] = type | 24
    out[at + 1] = value
    return at + 2
  }
  if (value <= 0xffff) {
    out[at] = type | 25
    out.writeUInt16BE(value, at + 1)
    return at + 3
  }
  if (value <= 0xffff_ffff) {
    out[at] = type | 26
    out.writeUInt32BE(value, at + 1)
    return at + 5
  }
  out[at] = type | 27
  out.writeUInt32BE(Math.floor(value / 0x1_0000_0000), at + 1)
  out.writeUInt32BE(value >>> 0, at + 5)
  return at + 9
}

/**
 * Opens `AES-256-GCM(s2c, CBOR {s, t, z?, b})` sealed under the request's
 * counter. `b` stays a view into the decrypted buffer, so an image is
 * copied once (by the decryption) on its way in.
 */
function openReply(session: EnvelopeSession, counter: number, sealed: Uint8Array): SealedReply {
  let plain: Buffer
  try {
    if (sealed.byteLength < TAG_BYTES) throw new Error('short envelope')
    const tagAt = sealed.byteLength - TAG_BYTES
    const decipher = createDecipheriv(
      'aes-256-gcm',
      session.s2c,
      envelopeNonce(S2C_NONCE_PREFIX, counter)
    )
    decipher.setAAD(session.aad)
    decipher.setAuthTag(sealed.subarray(tagAt))
    plain = decipher.update(sealed.subarray(0, tagAt))
    decipher.final()
  } catch {
    throw createNaiVaultError('native_failure', 'A reply failed authentication')
  }
  // SAFETY: the reply authenticated, so it is the server's `{s, t, z?, b}`;
  // the fields are still checked before use.
  const reply = decodeOrNull(plain) as Partial<{
    s: unknown
    t: unknown
    z: unknown
    b: unknown
  }> | null
  if (typeof reply?.s !== 'number' || !(reply.b instanceof Uint8Array)) {
    throw createNaiVaultError('native_failure', 'Malformed reply')
  }
  return {
    status: reply.s,
    contentType: typeof reply.t === 'string' && reply.t ? reply.t : 'application/octet-stream',
    zstd: reply.z === true,
    // A plain Uint8Array view (not a Buffer), as callers and IPC expect.
    // SAFETY: decryption output is a fresh Buffer over its own plain
    // ArrayBuffer, never a SharedArrayBuffer.
    body: new Uint8Array(
      reply.b.buffer,
      reply.b.byteOffset,
      reply.b.byteLength
    ) as Uint8Array<ArrayBuffer>
  }
}

/** The pairing device name: sealed under c2s with the reserved handshake counter. */
function sealHandshakeSecret(c2s: Buffer, aad: Buffer, plain: Buffer): Buffer {
  const cipher = createCipheriv(
    'aes-256-gcm',
    c2s,
    envelopeNonce(C2S_NONCE_PREFIX, HANDSHAKE_COUNTER)
  )
  cipher.setAAD(aad)
  return Buffer.concat([cipher.update(plain), cipher.final(), cipher.getAuthTag()])
}

/** The `{deviceId, deviceKey}` a pairing confirm returns, sealed under s2c with the handshake counter. */
function openDeviceCredential(s2c: Buffer, aad: Buffer, sealed: unknown): DeviceCredential {
  try {
    if (!(sealed instanceof Uint8Array) || sealed.byteLength < TAG_BYTES) {
      throw new Error('no device')
    }
    const tagAt = sealed.byteLength - TAG_BYTES
    const decipher = createDecipheriv(
      'aes-256-gcm',
      s2c,
      envelopeNonce(S2C_NONCE_PREFIX, HANDSHAKE_COUNTER)
    )
    decipher.setAAD(aad)
    decipher.setAuthTag(sealed.subarray(tagAt))
    const plain = Buffer.concat([decipher.update(sealed.subarray(0, tagAt)), decipher.final()])
    // SAFETY: the credentials authenticated; the fields are still checked below.
    const device = decodeOrNull(plain) as Partial<Record<keyof DeviceCredential, unknown>> | null
    if (
      !isIdentifier(device?.deviceId) ||
      !(device.deviceKey instanceof Uint8Array) ||
      device.deviceKey.byteLength !== DEVICE_KEY_BYTES
    ) {
      throw new Error('malformed device')
    }
    // A copy: the key outlives the decrypted buffer it was decoded from.
    return { deviceId: device.deviceId, deviceKey: new Uint8Array(device.deviceKey) }
  } catch {
    throw createNaiVaultError('native_failure', 'The server sent no usable device key')
  }
}

/** The plaintext CBOR `{error}` of a refused request, if it has one. */
function errorCode(body: Uint8Array): string | undefined {
  // SAFETY: decodeOrNull yields unknown data; only a string field is read.
  const error = (decodeOrNull(body) as PlainErrorBody | null)?.error
  return typeof error === 'string' ? error : undefined
}

/** A refused `/v1/handshake` or `/v1/handshake/confirm`. */
function loginError(response: RemoteHttpResponse): NaiVaultError | AuthModeChangedError {
  const code = errorCode(response.body)
  if (response.status === 429) {
    const retryAfter = response.headers['retry-after']
    return createNaiVaultError(
      'rate_limited',
      retryAfter ? `Retry after ${retryAfter}s` : undefined
    )
  }
  if (response.status === 409 && code === 'auth_mode') return new AuthModeChangedError()
  if (response.status === 409 && code === 'device_limit') {
    return createNaiVaultError(
      'native_failure',
      'device_limit: the host has paired the most devices it can; remove one under Server access'
    )
  }
  if (response.status === 401) {
    // A login that took over 10 s, or a confirm from another address.
    return createNaiVaultError('native_failure', 'handshake: the server dropped the login')
  }
  if (response.status === 400 || response.status === 404) {
    return createNaiVaultError('invalid_vault', `Remote server returned ${response.status}`)
  }
  return createNaiVaultError('native_failure', `Remote server returned ${response.status}`)
}

/** A refused data request: the inner status, or the outer one when the envelope never got routed. */
function dataError(status: number, body: Uint8Array): NaiVaultError {
  if (status === 403) return createNaiVaultError('access_denied')
  if (status === 404) return createNaiVaultError('invalid_vault')
  const code = errorCode(body)
  if (status === 409 && code === 'read_only_vault') return createNaiVaultError('read_only_vault')
  return createNaiVaultError(
    'native_failure',
    `Remote server returned ${status}${code ? ` ${code}` : ''}`
  )
}

export function normalizeRemoteEndpoint(host: string): string {
  // IPC payloads are untrusted: a missing host must not become `http://undefined`.
  if (!host?.trim()) throw createNaiVaultError('invalid_vault', 'Server address is required')
  const withScheme = /^[a-z][a-z\d+.-]*:\/\//i.test(host) ? host : `http://${host}`
  const url = new URL(withScheme)
  if (url.protocol !== 'http:' && url.protocol !== 'https:') {
    throw createNaiVaultError('invalid_vault', 'Server address must use HTTP or HTTPS')
  }
  url.pathname = ''
  url.search = ''
  url.hash = ''
  return url.toString().replace(/\/$/, '')
}

/**
 * Diagnostic context for a request that never got an HTTP answer: the endpoint
 * plus the OS errno when available, e.g. `http://192.168.1.10:47474: ECONNREFUSED`.
 */
function unreachableCause(endpoint: string, error: Error): string {
  // node:http socket errors carry the errno as `code`; wrapped ones as `cause.code`.
  const errno = errnoOf(error) ?? errnoOf(error.cause)
  const detail = errno ?? (error instanceof RequestTimeoutError ? error.message : undefined)
  return [endpoint, detail].filter(Boolean).join(': ')
}

/** The connection was refused: the request was never sent. */
function isRefused(error: Error): boolean {
  return (errnoOf(error) ?? errnoOf(error.cause)) === 'ECONNREFUSED'
}

function errnoOf(error: unknown): string | undefined {
  return error instanceof Object && 'code' in error && typeof error.code === 'string'
    ? error.code
    : undefined
}

/**
 * One request over node:http(s) on the backend's keep-alive agent. The body
 * goes out with the head in one write; the reply body is gathered once, and
 * copied only when it arrived in more than one chunk.
 */
function sendHttp(agent: HttpAgent, request: RemoteHttpRequest): Promise<RemoteHttpResponse> {
  const { signal } = request
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(signal.reason)
      return
    }
    let settled = false
    const fail = (error: Error): void => {
      if (settled) return
      settled = true
      signal.removeEventListener('abort', onAbort)
      // An abort destroys the socket, which reports its own error; the
      // abort reason is what the caller needs.
      reject(signal.aborted ? signal.reason : error)
    }
    const send = request.url.protocol === 'https:' ? httpsRequest : httpRequest
    const outgoing = send(
      request.url,
      { method: request.method, headers: request.headers, agent },
      (incoming) => {
        const chunks: Buffer[] = []
        let length = 0
        incoming.on('data', (chunk: Buffer) => {
          chunks.push(chunk)
          length += chunk.byteLength
        })
        incoming.on('error', fail)
        incoming.on('close', () => {
          if (!incoming.complete) fail(new Error('The response ended early'))
        })
        incoming.on('end', () => {
          if (settled) return
          settled = true
          signal.removeEventListener('abort', onAbort)
          const body = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, length)
          resolve({
            status: incoming.statusCode ?? 0,
            headers: incoming.headers,
            // SAFETY: socket reads and Buffer.concat allocate plain
            // ArrayBuffers, never SharedArrayBuffers.
            body: new Uint8Array(
              body.buffer,
              body.byteOffset,
              body.byteLength
            ) as Uint8Array<ArrayBuffer>
          })
        })
      }
    )
    const onAbort = (): void => {
      outgoing.destroy(signal.reason instanceof Error ? signal.reason : undefined)
    }
    signal.addEventListener('abort', onAbort, { once: true })
    outgoing.on('error', fail)
    outgoing.end(request.body)
  })
}

function mapCategory(row: RemoteCategory): Category {
  return { id: row.id, title: row.title, imageCount: row.image_count }
}

/** Expands `/v1/items` rows into gallery thumbnails. Rows of one page share category objects. */
function mapItems(page: RemoteItemPage): ThumbnailPage['items'] {
  const categories = new Map<string, Category>()
  for (const [id, title] of Object.entries(page.categories)) categories.set(id, { id, title })
  return page.items.map(([id, createdAt, primaryCaption, searchText, categoryIds]) => ({
    imageId: id,
    createdAt: new Date(createdAt * 1000).toISOString(),
    primaryCaption: primaryCaption ?? undefined,
    searchText,
    categories: categoryIds.map(
      (categoryId) => categories.get(categoryId) ?? { id: categoryId, title: '' }
    )
  }))
}

function createdWithinCutoff(
  createdWithin: GalleryFilters['createdWithin'] | undefined
): number | null {
  const now = Date.now()
  if (createdWithin === '24h') return now - 86_400_000
  if (createdWithin === '7d') return now - 604_800_000
  if (createdWithin === '30d') return now - 2_592_000_000
  if (createdWithin === '365d') return now - 31_536_000_000
  return null
}
