import type { IpcMain, IpcMainInvokeEvent } from 'electron'
import { describe, expect, it, vi, type Mock } from 'vitest'

import type { VaultBackend } from '../../src/main/naivault/backend'
import { registerNaiVaultIpcHandlers } from '../../src/main/naivault/ipc'
import type { NaiVaultIpcOptions } from '../../src/main/naivault/ipc/register'
import { serveVaultImage } from '../../src/main/naivault/protocols/full-image-protocol'
import { NaiVaultSessionService } from '../../src/main/naivault/session'
import type {
  PairingStatus,
  ThumbnailCaption,
  Category,
  CompressionProgressEvent,
  FullImage,
  FullImageRequest,
  InsertImageRequest,
  ImportPreview,
  ImportPreviewRequest,
  MigrationProgressEvent,
  NovelAIMetadata,
  TagRebuildProgressEvent,
  TagSummary,
  ThumbnailPage,
  VaultServerInfo,
  VaultSession,
  VerifyRemoteVaultResponse
} from '../../src/shared'
import { createNaiVaultError } from '../../src/shared/errors'
import { naivaultIpcChannels } from '../../src/shared'

const electronMocks = vi.hoisted(() => ({
  createFromBuffer: vi.fn(() => ({ nativeImage: true })),
  writeImage: vi.fn(),
  showOpenDialog: vi.fn(),
  showSaveDialog: vi.fn()
}))

type IpcHandleListener = Parameters<Pick<IpcMain, 'handle'>['handle']>[1]

interface IpcHarnessOptions extends NaiVaultIpcOptions {
  /** One backend per vault opened; defaults to reusing `backend` for every vault. */
  createLocalBackend?: () => VaultBackend
}

function createIpcHarness(
  backend?: VaultBackend,
  options: IpcHarnessOptions = {}
): Map<string, IpcHandleListener> {
  const handlers = new Map<string, IpcHandleListener>()
  const createLocalBackend = options.createLocalBackend ?? (backend ? () => backend : undefined)
  registerNaiVaultIpcHandlers(
    {
      handle: (channel, listener) => {
        handlers.set(channel, listener)
      }
    },
    createLocalBackend,
    {
      clipboard: { writeImage: electronMocks.writeImage },
      dialog: {
        showOpenDialog: electronMocks.showOpenDialog,
        showSaveDialog: electronMocks.showSaveDialog
      },
      nativeImage: { createFromBuffer: electronMocks.createFromBuffer }
    },
    options
  )
  return handlers
}

type IpcProgressSender = {
  send: (
    channel: string,
    payload: CompressionProgressEvent | MigrationProgressEvent | TagRebuildProgressEvent
  ) => void
}

function ipcEvent(sender: IpcProgressSender = { send: vi.fn() }): IpcMainInvokeEvent {
  // SAFETY: the registered handlers only read `event.sender.send` for progress
  // fan-out; no other IpcMainInvokeEvent surface is exercised by these channels.
  return { sender } as IpcMainInvokeEvent
}

function createBackend(session: VaultSession): VaultBackend {
  return {
    createVault: vi.fn(async (): Promise<VaultSession> => session),
    openVault: vi.fn(async (): Promise<VaultSession> => session),
    closeVault: vi.fn(async (): Promise<void> => undefined),
    getVaultCompression: vi.fn(async () => ({
      algorithm: 'none' as const,
      originalVaultSize: 100,
      currentVaultSize: 100,
      originalPayloadBytes: 80,
      storedPayloadBytes: 80
    })),
    compressVault: vi.fn(async (request, onProgress) => {
      const response = {
        algorithm: request.algorithm,
        originalVaultSize: 100,
        currentVaultSize: 60,
        originalPayloadBytes: 80,
        storedPayloadBytes: 40,
        processed: 2,
        remaining: 0,
        total: 2,
        finalized: true
      }
      onProgress?.({
        ...response,
        sessionId: request.sessionId,
        state: 'completed',
        phase: 'completed',
        progress: 100
      })
      return response
    }),
    migrateVaultSchema: vi.fn(async () => ({
      schemaVersion: 3,
      backcompatTarget: null,
      migrated: true
    })),
    rebuildTags: vi.fn(async (_request, onProgress) => {
      onProgress?.({
        sessionId: session.id,
        phase: 'finalizing',
        current: 3,
        total: 3,
        message: 'Tag index rebuilt'
      })
      return { rebuiltCount: 3 }
    }),
    loadThumbnailPage: vi.fn(async (): Promise<ThumbnailPage> => {
      return { items: [], limit: 50, offset: 0 }
    }),
    loadThumbnail: vi.fn(async () => ({ mimeType: 'image/webp', data: new Uint8Array([1, 2, 3]) })),
    loadImageCaptions: vi.fn(async (): Promise<ThumbnailCaption[]> => []),
    loadTagSummaries: vi.fn(async (): Promise<TagSummary[]> => []),
    loadTagImageIds: vi.fn(async (): Promise<string[]> => []),
    loadCategories: vi.fn(async (): Promise<Category[]> => []),
    loadFullImage: vi.fn(async (request: FullImageRequest): Promise<FullImage> => {
      return { imageId: request.imageId, mimeType: 'image/png', data: new Uint8Array() }
    }),
    loadImageMetadata: vi.fn(async (): Promise<NovelAIMetadata | null> => null),
    insertImage: vi.fn(async (request: InsertImageRequest) => ({
      imageId: request.imageId ?? 'inserted-image'
    })),
    deleteImage: vi.fn(async () => ({ deleted: true })),
    addCategory: vi.fn(async () => ({ categoryId: 'category-1' })),
    deleteCategory: vi.fn(async () => ({ deleted: true })),
    assignCategory: vi.fn(async () => ({ assigned: true })),
    previewImport: vi.fn(async (request: ImportPreviewRequest): Promise<ImportPreview> => {
      return {
        filePath: request.filePath,
        fileName: 'sample.png',
        metadata: null,
        captions: [],
        canImport: false
      }
    })
  }
}

const stoppedServer: VaultServerInfo = {
  state: 'stopped',
  networkAddresses: [],
  lanEnabled: false,
  requiresPassword: false,
  authMode: 'open',
  defaultAccess: 'read',
  itemRules: [],
  protocolVersion: 4
}

async function invoke<T>(
  handlers: Map<string, IpcHandleListener>,
  channel: string,
  ...args: unknown[]
): Promise<T> {
  const handler = handlers.get(channel)
  if (!handler) throw new Error(`Missing handler ${channel}`)
  return handler(ipcEvent(), ...args)
}

describe('NaiVault main IPC contract', () => {
  it('registers the stable NaiVault channel surface', () => {
    const handlers = createIpcHarness()
    const handledChannels = Object.values(naivaultIpcChannels).filter(
      (channel) =>
        channel !== naivaultIpcChannels.migrateVaultSchemaProgress &&
        channel !== naivaultIpcChannels.compressVaultProgress &&
        channel !== naivaultIpcChannels.rebuildTagsProgress &&
        // Change and session-lost notifications are pushed from the session service, not invoked.
        channel !== naivaultIpcChannels.vaultChanged &&
        channel !== naivaultIpcChannels.sessionLost &&
        channel !== naivaultIpcChannels.openVaultsChanged &&
        channel !== naivaultIpcChannels.novelAiDownloadUpdated &&
        channel !== naivaultIpcChannels.novelAiFileChooserOpened
    )

    expect([...handlers.keys()].sort()).toEqual(handledChannels.sort())
  })

  it('normalizes placeholder backend calls as not_implemented', async () => {
    const handlers = createIpcHarness()

    await expect(
      invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: '/tmp/demo.naivl' })
    ).resolves.toEqual({
      ok: false,
      error: {
        code: 'not_implemented',
        message: 'This action is not available for remote or read-only vault sessions.'
      }
    })
  })

  it('opens, serves and closes a vault, then rejects its closed session', async () => {
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'password',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const handlers = createIpcHarness(backend)

    const opened = { ...session, displayName: 'demo.naivl' }
    await expect(
      invoke(handlers, naivaultIpcChannels.openVault, {
        vaultPath: session.vaultPath,
        password: 'pw'
      })
    ).resolves.toEqual({ ok: true, value: opened })

    await expect(invoke(handlers, naivaultIpcChannels.getSession)).resolves.toEqual({
      ok: true,
      value: opened
    })
    await expect(invoke(handlers, naivaultIpcChannels.listOpenVaults)).resolves.toEqual({
      ok: true,
      value: { sessions: [opened], activeSessionId: session.id }
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.loadThumbnailPage, {
        sessionId: session.id,
        limit: 50
      })
    ).resolves.toEqual({ ok: true, value: { items: [], limit: 50, offset: 0 } })
    await expect(
      invoke(handlers, naivaultIpcChannels.insertImage, {
        sessionId: session.id,
        metadataCommentJson: '{}',
        imageType: 'image/png',
        image: new Uint8Array([1]),
        thumbnail: new Uint8Array([1])
      })
    ).resolves.toEqual({ ok: true, value: { imageId: 'inserted-image' } })
    await expect(
      invoke(handlers, naivaultIpcChannels.addCategory, {
        sessionId: session.id,
        title: 'Favorites'
      })
    ).resolves.toEqual({ ok: true, value: { categoryId: 'category-1' } })
    await expect(
      invoke(handlers, naivaultIpcChannels.closeVault, { sessionId: session.id })
    ).resolves.toEqual({ ok: true, value: { closed: true } })
    await expect(invoke(handlers, naivaultIpcChannels.getSession)).resolves.toEqual({
      ok: true,
      value: null
    })
    await expect(invoke(handlers, naivaultIpcChannels.listOpenVaults)).resolves.toEqual({
      ok: true,
      value: { sessions: [], activeSessionId: null }
    })
    expect(backend.closeVault).toHaveBeenCalledTimes(1)
    await expect(
      invoke(handlers, naivaultIpcChannels.loadThumbnailPage, {
        sessionId: session.id,
        limit: 50
      })
    ).resolves.toEqual({
      ok: false,
      error: {
        code: 'closed_session',
        message: 'This vault session has ended. Reopen the vault and try again.'
      }
    })
  })

  it('locks only the local hosted client while LAN access keeps running', async () => {
    const session: VaultSession = {
      id: 'host-session',
      vaultPath: '/tmp/host.naivl',
      lockMode: 'password',
      openedAt: '2026-08-20T00:00:00.000Z'
    }
    const backend = createBackend(session)
    let lanOn = false
    const runningServer = {
      state: 'running' as const,
      port: 43123,
      localAddress: 'http://127.0.0.1:43123',
      networkAddresses: ['http://192.168.1.4:43123'],
      lanEnabled: true,
      requiresPassword: true,
      authMode: 'password' as const,
      defaultAccess: 'read' as const,
      itemRules: [],
      protocolVersion: 4 as const
    }
    backend.getVaultServer = vi.fn(async () =>
      lanOn ? runningServer : { ...runningServer, state: 'stopped' as const, lanEnabled: false }
    )
    backend.startVaultServer = vi.fn(async () => {
      lanOn = true
      return runningServer
    })
    backend.stopVaultServer = vi.fn(async () => {
      lanOn = false
      return { ...runningServer, state: 'stopped' as const, lanEnabled: false }
    })
    backend.validateHostedVaultPassword = vi.fn(async (password) => password === 'correct')
    const handlers = createIpcHarness(backend)

    await invoke(handlers, naivaultIpcChannels.openVault, {
      vaultPath: session.vaultPath,
      password: 'correct'
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.startVaultServer, { sessionId: session.id })
    ).resolves.toEqual({ ok: true, value: runningServer })
    await expect(
      invoke(handlers, naivaultIpcChannels.lockVaultServer, { sessionId: session.id })
    ).resolves.toEqual({ ok: true, value: undefined })
    await expect(invoke(handlers, naivaultIpcChannels.getSession)).resolves.toEqual({
      ok: true,
      value: null
    })
    // Locking must cut other devices off: the LAN server is closed.
    expect(backend.stopVaultServer).toHaveBeenCalled()
    // With nothing else open, the default server is the locked hosted vault's,
    // which is how the splash offers to unlock it.
    await expect(invoke(handlers, naivaultIpcChannels.getVaultServer)).resolves.toMatchObject({
      ok: true,
      value: { state: 'stopped', lanEnabled: false }
    })
    await expect(invoke(handlers, naivaultIpcChannels.listOpenVaults)).resolves.toMatchObject({
      ok: true,
      value: { sessions: [{ id: session.id, locked: true }], activeSessionId: null }
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.loadCategories, session.id)
    ).resolves.toMatchObject({ ok: false, error: { code: 'closed_session' } })
    await expect(
      invoke(handlers, naivaultIpcChannels.unlockVaultServer, { password: 'wrong' })
    ).resolves.toMatchObject({ ok: false, error: { code: 'wrong_password' } })
    // A wrong password must not re-open the LAN.
    expect(lanOn).toBe(false)
    await expect(
      invoke(handlers, naivaultIpcChannels.unlockVaultServer, { password: 'correct' })
    ).resolves.toEqual({ ok: true, value: { ...session, displayName: 'host.naivl' } })
    // Unlocking shares the vault on the LAN again, with the same access policy.
    expect(backend.startVaultServer).toHaveBeenLastCalledWith({
      sessionId: session.id,
      defaultAccess: 'read',
      itemRules: []
    })
    await expect(invoke(handlers, naivaultIpcChannels.getVaultServer)).resolves.toEqual({
      ok: true,
      value: runningServer
    })
  })

  it('selects an existing bulk ingest directory and handles cancellation', async () => {
    const handlers = createIpcHarness()
    electronMocks.showOpenDialog.mockResolvedValueOnce({ canceled: false, filePaths: ['/photos'] })
    await expect(invoke(handlers, naivaultIpcChannels.selectBulkIngestFolder)).resolves.toEqual({
      ok: true,
      value: { folderPath: '/photos', uploadPath: '/photos', external: true }
    })
    expect(electronMocks.showOpenDialog).toHaveBeenLastCalledWith({
      title: 'Choose bulk import folder',
      properties: ['openDirectory']
    })
    electronMocks.showOpenDialog.mockResolvedValueOnce({ canceled: true, filePaths: [] })
    await expect(invoke(handlers, naivaultIpcChannels.selectBulkIngestFolder)).resolves.toEqual({
      ok: true,
      value: null
    })
  })

  it('hosts two vaults at once, sharing each on the LAN on its own', async () => {
    const servers = new Map<string, VaultServerInfo>()
    const factory = (): VaultBackend => {
      let opened: VaultSession | null = null
      const backend = createBackend({
        id: 'unused',
        vaultPath: '/tmp/unused.naivl',
        lockMode: 'open',
        openedAt: '2026-10-01T00:00:00.000Z'
      })
      backend.openVault = vi.fn(async (request) => {
        opened = {
          id: `session-${request.vaultPath}`,
          vaultPath: request.vaultPath,
          lockMode: 'open',
          openedAt: '2026-10-01T00:00:00.000Z'
        }
        return opened
      })
      backend.getVaultServer = vi.fn(async () => servers.get(opened?.id ?? '') ?? stoppedServer)
      backend.startVaultServer = vi.fn(async (request) => {
        // Every vault the app hosts is served on the one port.
        const info = {
          ...stoppedServer,
          state: 'running' as const,
          port: 47474,
          mountId: `mount-${request.sessionId}`,
          lanEnabled: true
        }
        servers.set(request.sessionId, info)
        return info
      })
      return backend
    }
    const handlers = createIpcHarness(undefined, { createLocalBackend: factory })
    const first = await invoke<{ ok: true; value: VaultSession }>(
      handlers,
      naivaultIpcChannels.openVault,
      { vaultPath: '/tmp/first.naivl' }
    )
    const second = await invoke<{ ok: true; value: VaultSession }>(
      handlers,
      naivaultIpcChannels.openVault,
      { vaultPath: '/tmp/second.naivl' }
    )

    await expect(
      invoke(handlers, naivaultIpcChannels.startVaultServer, { sessionId: first.value.id })
    ).resolves.toMatchObject({ ok: true, value: { port: 47474, lanEnabled: true } })
    // Sharing one vault leaves the other as it was.
    await expect(
      invoke(handlers, naivaultIpcChannels.getVaultServer, { sessionId: second.value.id })
    ).resolves.toMatchObject({ ok: true, value: { lanEnabled: false } })
    await expect(
      invoke(handlers, naivaultIpcChannels.startVaultServer, { sessionId: second.value.id })
    ).resolves.toMatchObject({ ok: true, value: { port: 47474, lanEnabled: true } })
    // Without an id, server status is the active vault's.
    await expect(invoke(handlers, naivaultIpcChannels.getVaultServer)).resolves.toMatchObject({
      ok: true,
      value: { mountId: `mount-${second.value.id}` }
    })
  })

  it('broadcasts open-vault changes to every window and keeps vaults open on a failed connect', async () => {
    const session: VaultSession = {
      id: 'local-session',
      vaultPath: '/tmp/local.naivl',
      lockMode: 'open',
      openedAt: '2026-10-01T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const broadcast = vi.fn()
    const failingRemote = {
      ...createBackend(session),
      connect: vi.fn(async () => {
        throw createNaiVaultError('wrong_password')
      }),
      verify: vi.fn(async () => {
        throw createNaiVaultError('wrong_password')
      })
    }
    const createRemoteBackend = vi.fn(() => failingRemote)
    const handlers = createIpcHarness(backend, { broadcast, createRemoteBackend })

    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: session.vaultPath })
    expect(broadcast).toHaveBeenLastCalledWith(naivaultIpcChannels.openVaultsChanged, {
      sessions: [{ ...session, displayName: 'local.naivl' }],
      activeSessionId: session.id
    })
    broadcast.mockClear()

    await expect(
      invoke(handlers, naivaultIpcChannels.connectRemoteVault, {
        host: '192.168.1.20:47474',
        vaultId: 'vault-1',
        password: 'nope'
      })
    ).resolves.toMatchObject({ ok: false, error: { code: 'wrong_password' } })
    expect(createRemoteBackend).toHaveBeenCalledWith(
      'http://192.168.1.20:47474',
      undefined,
      'vault-1'
    )
    expect(failingRemote.closeVault).not.toHaveBeenCalled()
    expect(backend.closeVault).not.toHaveBeenCalled()
    expect(broadcast).not.toHaveBeenCalled()
    await expect(invoke(handlers, naivaultIpcChannels.getSession)).resolves.toMatchObject({
      ok: true,
      value: { id: session.id }
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.verifyRemoteVault, {
        host: '192.168.1.20:47474',
        vaultId: 'vault-1'
      })
    ).resolves.toMatchObject({ ok: false, error: { code: 'wrong_password' } })

    await expect(invoke(handlers, naivaultIpcChannels.closeAllVaults)).resolves.toEqual({
      ok: true,
      value: { closed: true }
    })
    expect(broadcast).toHaveBeenLastCalledWith(naivaultIpcChannels.openVaultsChanged, {
      sessions: [],
      activeSessionId: null
    })
  })

  it('scans the local network for hosts and lists their vaults without an active session', async () => {
    const session: VaultSession = {
      id: 'scan-session',
      vaultPath: '/tmp/scan.naivl',
      lockMode: 'open',
      openedAt: '2026-08-22T00:00:00.000Z'
    }
    const backend = createBackend(session)
    backend.scanRemoteHosts = vi.fn(async () => [
      {
        addresses: ['http://192.168.1.4:43123'],
        port: 43123,
        instanceId: 'host-1',
        computerName: 'Ramas-MacBook',
        protocolVersion: 4
      },
      // Answers the scan but shares nothing this device can reach.
      {
        addresses: ['http://192.168.1.5:43123'],
        port: 43123,
        instanceId: 'host-2',
        computerName: 'Studio',
        protocolVersion: 4
      }
    ])
    const describeHost = vi.fn(async function (this: { endpoint: string }) {
      return this.endpoint === 'http://192.168.1.4:43123'
        ? {
            instanceId: 'host-1',
            computerName: 'Ramas-MacBook',
            vaults: [
              {
                mountId: 'mount-1',
                vaultId: 'vault-1',
                authMode: 'password' as const,
                mode: 'read' as const,
                fileName: 'scan.naivl'
              }
            ]
          }
        : { instanceId: 'host-2', computerName: 'Studio', vaults: [] }
    })
    const createRemoteBackend = vi.fn((endpoint: string) => ({
      ...createBackend(session),
      connect: vi.fn(),
      verify: vi.fn(),
      describeHost: describeHost.bind({ endpoint })
    }))
    const handlers = createIpcHarness(backend, { createRemoteBackend })
    // Scans run on their own backend, so an open remote (or locked) vault
    // cannot turn them into not_implemented.

    // Deliberately no openVault call first: discovery must work from the
    // locked splash screen before any vault is unlocked.
    await expect(
      invoke(handlers, naivaultIpcChannels.scanRemoteVaults, { timeoutMs: 500 })
    ).resolves.toEqual({
      ok: true,
      value: [
        {
          addresses: ['http://192.168.1.4:43123'],
          instanceId: 'host-1',
          computerName: 'Ramas-MacBook',
          vaults: [
            {
              vaultId: 'vault-1',
              fileName: 'scan.naivl',
              authMode: 'password',
              authRequired: true,
              mode: 'read'
            }
          ]
        }
      ]
    })
    expect(backend.scanRemoteHosts).toHaveBeenCalledWith({ timeoutMs: 500 })

    // An address typed by hand lists the same way.
    await expect(
      invoke(handlers, naivaultIpcChannels.listRemoteVaults, { host: '192.168.1.4:43123' })
    ).resolves.toMatchObject({
      ok: true,
      value: { addresses: ['http://192.168.1.4:43123'], vaults: [{ vaultId: 'vault-1' }] }
    })
  })

  it('forwards vault compression progress to the invoking renderer', async () => {
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'open',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const handlers = createIpcHarness(backend)
    const sender = { send: vi.fn() }

    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: session.vaultPath })
    const handler = handlers.get(naivaultIpcChannels.compressVault)
    if (!handler) throw new Error('Missing compression handler')

    await expect(
      handler(ipcEvent(sender), { sessionId: session.id, algorithm: 'zstd-max' })
    ).resolves.toMatchObject({
      ok: true,
      value: { algorithm: 'zstd-max', finalized: true, currentVaultSize: 60 }
    })
    expect(sender.send).toHaveBeenCalledWith(
      naivaultIpcChannels.compressVaultProgress,
      expect.objectContaining({
        sessionId: session.id,
        algorithm: 'zstd-max',
        state: 'completed',
        phase: 'completed',
        progress: 100
      })
    )
  })

  it('pushes vaultChanged to subscribed renderers when the vault mutates', async () => {
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'open',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const backend = createBackend(session)
    let polls = 0
    backend.waitForChanges = vi.fn(async (since?: number) => {
      // First poll (no `since`) establishes the baseline without firing.
      if (since === undefined) return { changed: false, cursor: 1 }
      polls += 1
      if (polls === 1) return { changed: true, cursor: 2 }
      // Park the loop instead of spinning through more polls.
      return new Promise<{ changed: boolean; cursor: number }>(() => {})
    })
    const handlers = createIpcHarness(backend)
    const sender = { send: vi.fn(), once: vi.fn(), isDestroyed: vi.fn(() => false) }

    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: session.vaultPath })
    const watchHandler = handlers.get(naivaultIpcChannels.watchVaultChanges)
    if (!watchHandler) throw new Error('Missing change watch handler')
    // SAFETY: this handler only uses the sender methods supplied by the fake above.
    await watchHandler(ipcEvent(sender as never))

    await vi.waitFor(() =>
      expect(sender.send).toHaveBeenCalledWith(naivaultIpcChannels.vaultChanged, {
        sessionId: session.id
      })
    )
    expect(backend.waitForChanges).toHaveBeenCalledWith(undefined)
  })

  it('runs tag rebuilding through the session service and forwards worker progress', async () => {
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'open',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const handlers = createIpcHarness(backend)
    const sender = { send: vi.fn() }

    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: session.vaultPath })
    const handler = handlers.get(naivaultIpcChannels.rebuildTags)
    if (!handler) throw new Error('Missing tag rebuild handler')

    await expect(handler(ipcEvent(sender), { sessionId: session.id })).resolves.toEqual({
      ok: true,
      value: { rebuiltCount: 3 }
    })
    expect(backend.rebuildTags).toHaveBeenCalledWith(
      { sessionId: session.id },
      expect.any(Function)
    )
    expect(sender.send).toHaveBeenCalledWith(naivaultIpcChannels.rebuildTagsProgress, {
      sessionId: session.id,
      phase: 'finalizing',
      current: 3,
      total: 3,
      message: 'Tag index rebuilt'
    })
  })

  it('copies full-size image data through Electron clipboard', async () => {
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'open',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const handlers = createIpcHarness(backend)

    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: session.vaultPath })
    await expect(
      invoke(handlers, naivaultIpcChannels.copyFullImage, {
        sessionId: session.id,
        imageId: 'image-1'
      })
    ).resolves.toEqual({ ok: true, value: { copied: true } })

    expect(backend.loadFullImage).toHaveBeenCalledWith({
      sessionId: session.id,
      imageId: 'image-1'
    })
    expect(electronMocks.createFromBuffer).toHaveBeenCalledWith(expect.any(Buffer), {
      width: undefined,
      height: undefined
    })
    expect(electronMocks.writeImage).toHaveBeenCalledWith({ nativeImage: true })
  })

  it('selects create and open vault paths through native dialogs', async () => {
    electronMocks.showSaveDialog.mockResolvedValueOnce({
      canceled: false,
      filePath: '/vaults/new.naivl'
    })
    electronMocks.showOpenDialog.mockResolvedValueOnce({
      canceled: false,
      filePaths: ['/vaults/existing.naivl']
    })
    const handlers = createIpcHarness()

    await expect(invoke(handlers, naivaultIpcChannels.selectCreateVaultPath)).resolves.toEqual({
      ok: true,
      value: { vaultPath: '/vaults/new.naivl' }
    })
    await expect(invoke(handlers, naivaultIpcChannels.selectOpenVaultPath)).resolves.toEqual({
      ok: true,
      value: { vaultPath: '/vaults/existing.naivl' }
    })

    expect(electronMocks.showSaveDialog).toHaveBeenCalledWith({
      title: 'Create NaiVault Vault',
      defaultPath: 'naivault.nvlhd',
      filters: [{ name: 'NaiVault vaults', extensions: ['nvlhd'] }],
      properties: ['createDirectory', 'showOverwriteConfirmation']
    })
    expect(electronMocks.showOpenDialog).toHaveBeenCalledWith({
      title: 'Open NaiVault Vault',
      properties: ['openFile'],
      filters: [{ name: 'NaiVault vaults', extensions: ['nvlhd', 'naivl'] }]
    })
  })

  it('returns null vault paths when native dialogs are canceled', async () => {
    electronMocks.showSaveDialog.mockResolvedValueOnce({ canceled: true })
    electronMocks.showOpenDialog.mockResolvedValueOnce({ canceled: true, filePaths: [] })
    const handlers = createIpcHarness()

    await expect(invoke(handlers, naivaultIpcChannels.selectCreateVaultPath)).resolves.toEqual({
      ok: true,
      value: { vaultPath: null }
    })
    await expect(invoke(handlers, naivaultIpcChannels.selectOpenVaultPath)).resolves.toEqual({
      ok: true,
      value: { vaultPath: null }
    })
  })
})

describe('pairing and remote logins (protocol v3)', () => {
  const hostSession: VaultSession = {
    id: 'host-session',
    vaultPath: '/tmp/pairing-host.naivl',
    lockMode: 'open',
    openedAt: '2026-10-01T00:00:00.000Z'
  }
  const remoteSession: VaultSession = {
    id: 'remote-session',
    vaultPath: 'http://192.168.1.20:47474',
    lockMode: 'open',
    openedAt: '2026-10-01T00:00:00.000Z',
    source: 'remote',
    remoteHost: 'http://192.168.1.20:47474'
  }
  const verified: VerifyRemoteVaultResponse = {
    endpoint: 'http://192.168.1.20:47474',
    authRequired: false,
    authMode: 'pairing',
    mode: 'read'
  }

  interface PairingHarness {
    handlers: Map<string, IpcHandleListener>
    /** The hosted vault's backend, with the native pairing calls. */
    backend: VaultBackend
    /** The remote client main makes for each connect or verify. */
    remote: { connect: Mock; verify: Mock }
    createRemoteBackend: Mock
  }

  function pairingHarness(): PairingHarness {
    let status: PairingStatus = { required: false, available: true }
    const backend = createBackend(hostSession)
    backend.getPairingStatus = vi.fn(async () => status)
    backend.setPairingRequired = vi.fn(async (required: boolean) => {
      status = required
        ? { required, available: true, code: '482915', expiresInMs: 41_000 }
        : { required, available: true }
      return status
    })
    backend.listPairedDevices = vi.fn(async () => [
      { id: 'device-1', name: 'Laptop', pairedAt: '2026-10-01T10:00:00.000Z' }
    ])
    backend.removePairedDevice = vi.fn(async (deviceId: string) => deviceId === 'device-1')
    const remote = {
      ...createBackend(remoteSession),
      connect: vi.fn(async () => remoteSession),
      verify: vi.fn(async () => verified)
    }
    const createRemoteBackend = vi.fn(() => remote)
    const handlers = createIpcHarness(backend, { createRemoteBackend })
    return { handlers, backend, remote, createRemoteBackend }
  }

  it('hands the pairing code to the remote client and reports the auth mode', async () => {
    const { handlers, remote, createRemoteBackend } = pairingHarness()

    await expect(
      invoke(handlers, naivaultIpcChannels.verifyRemoteVault, {
        host: '192.168.1.20:47474',
        vaultId: 'vault-1',
        pairingCode: '482 915'
      })
    ).resolves.toEqual({ ok: true, value: verified })
    expect(remote.verify).toHaveBeenCalledWith({ pairingCode: '482915' })

    // Paired: main holds the device key, so the connect carries no code at all.
    await expect(
      invoke(handlers, naivaultIpcChannels.connectRemoteVault, {
        host: '192.168.1.20:47474',
        vaultId: 'vault-1'
      })
    ).resolves.toMatchObject({ ok: true, value: { id: remoteSession.id } })
    expect(remote.connect).toHaveBeenCalledWith({})
    await invoke(handlers, naivaultIpcChannels.closeVault, { sessionId: remoteSession.id })

    await invoke(handlers, naivaultIpcChannels.connectRemoteVault, {
      host: '192.168.1.20:47474',
      vaultId: 'vault-1',
      password: 'pw',
      pairingCode: '123456'
    })
    expect(remote.connect).toHaveBeenLastCalledWith({ password: 'pw', pairingCode: '123456' })
    expect(createRemoteBackend).toHaveBeenCalledTimes(3)
  })

  it('rejects malformed logins before any remote client is made', async () => {
    const { handlers, createRemoteBackend } = pairingHarness()

    for (const pairingCode of ['12345', '1234567', 'abcdef']) {
      await expect(
        invoke(handlers, naivaultIpcChannels.connectRemoteVault, {
          host: '192.168.1.20:47474',
          vaultId: 'vault-1',
          pairingCode
        })
      ).resolves.toMatchObject({ ok: false, error: { code: 'wrong_code' } })
      await expect(
        invoke(handlers, naivaultIpcChannels.verifyRemoteVault, {
          host: '192.168.1.20:47474',
          vaultId: 'vault-1',
          pairingCode
        })
      ).resolves.toMatchObject({ ok: false, error: { code: 'wrong_code' } })
    }
    expect(createRemoteBackend).not.toHaveBeenCalled()
  })

  it('passes only string credentials to the remote client', async () => {
    const { handlers, remote } = pairingHarness()

    await invoke(handlers, naivaultIpcChannels.verifyRemoteVault, {
      host: '192.168.1.20:47474',
      vaultId: 'vault-1',
      password: 42,
      pairingCode: { digits: '123456' }
    })
    expect(remote.verify).toHaveBeenCalledWith({})
  })

  it('manages the hosted vault pairing switch and paired devices through IPC', async () => {
    const { handlers, backend } = pairingHarness()
    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: hostSession.vaultPath })

    // Omitted session ids mean the active vault.
    await expect(invoke(handlers, naivaultIpcChannels.getPairingStatus)).resolves.toEqual({
      ok: true,
      value: { required: false, available: true }
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.setPairingRequired, {
        sessionId: hostSession.id,
        required: true
      })
    ).resolves.toEqual({
      ok: true,
      value: { required: true, available: true, code: '482915', expiresInMs: 41_000 }
    })
    expect(backend.setPairingRequired).toHaveBeenCalledWith(true)
    await expect(
      invoke(handlers, naivaultIpcChannels.getPairingStatus, { sessionId: hostSession.id })
    ).resolves.toMatchObject({ ok: true, value: { required: true, code: '482915' } })
    await expect(
      invoke(handlers, naivaultIpcChannels.listPairedDevices, { sessionId: hostSession.id })
    ).resolves.toEqual({
      ok: true,
      value: [{ id: 'device-1', name: 'Laptop', pairedAt: '2026-10-01T10:00:00.000Z' }]
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.removePairedDevice, {
        sessionId: hostSession.id,
        deviceId: 'device-1'
      })
    ).resolves.toEqual({ ok: true, value: { removed: true } })
    expect(backend.removePairedDevice).toHaveBeenCalledWith('device-1')
  })

  it('never lets malformed pairing requests reach the backend', async () => {
    const { handlers, backend } = pairingHarness()
    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: hostSession.vaultPath })

    // A mistyped flag must not switch pairing off (or on) by accident.
    for (const required of [undefined, null, 'true', 1, 0, {}]) {
      await expect(
        invoke(handlers, naivaultIpcChannels.setPairingRequired, {
          sessionId: hostSession.id,
          required
        })
      ).resolves.toMatchObject({ ok: false, error: { code: 'invalid_request' } })
    }
    for (const deviceId of [undefined, '', '   ', 42, ['device-1']]) {
      await expect(
        invoke(handlers, naivaultIpcChannels.removePairedDevice, {
          sessionId: hostSession.id,
          deviceId
        })
      ).resolves.toMatchObject({ ok: false, error: { code: 'invalid_request' } })
    }
    for (const channel of [
      naivaultIpcChannels.getPairingStatus,
      naivaultIpcChannels.listPairedDevices
    ]) {
      await expect(
        invoke(handlers, channel, { sessionId: 'stale-session' })
      ).resolves.toMatchObject({ ok: false, error: { code: 'closed_session' } })
    }
    expect(backend.setPairingRequired).not.toHaveBeenCalled()
    expect(backend.removePairedDevice).not.toHaveBeenCalled()
    expect(backend.getPairingStatus).not.toHaveBeenCalled()
  })

  it('answers not_implemented for remote sessions and backends without pairing', async () => {
    const { handlers } = pairingHarness()
    await invoke(handlers, naivaultIpcChannels.connectRemoteVault, {
      host: '192.168.1.20:47474',
      vaultId: 'vault-1'
    })

    for (const [channel, request] of [
      [naivaultIpcChannels.getPairingStatus, { sessionId: remoteSession.id }],
      [naivaultIpcChannels.setPairingRequired, { sessionId: remoteSession.id, required: true }],
      [naivaultIpcChannels.listPairedDevices, { sessionId: remoteSession.id }],
      [naivaultIpcChannels.removePairedDevice, { sessionId: remoteSession.id, deviceId: 'd' }]
    ] as const) {
      await expect(invoke(handlers, channel, request)).resolves.toMatchObject({
        ok: false,
        error: { code: 'not_implemented' }
      })
    }

    const plain = createIpcHarness(createBackend(hostSession))
    await invoke(plain, naivaultIpcChannels.openVault, { vaultPath: hostSession.vaultPath })
    await expect(invoke(plain, naivaultIpcChannels.getPairingStatus)).resolves.toMatchObject({
      ok: false,
      error: { code: 'not_implemented' }
    })
  })
})

describe('per-vault change feeds and image URLs', () => {
  it('runs one change pump per open vault and tags each push with its session', async () => {
    let next = 0
    const factory = (): VaultBackend => {
      next += 1
      const session: VaultSession = {
        id: `pump-session-${next}`,
        vaultPath: `/tmp/pump-${next}.naivl`,
        lockMode: 'open',
        openedAt: '2026-10-01T00:00:00.000Z'
      }
      const backend = createBackend(session)
      let polls = 0
      backend.waitForChanges = vi.fn(async (since?: number) => {
        if (since === undefined) return { changed: false, cursor: 1 }
        polls += 1
        if (polls === 1) return { changed: true, cursor: 2 }
        return new Promise<{ changed: boolean; cursor: number }>(() => {})
      })
      return backend
    }
    const handlers = createIpcHarness(undefined, { createLocalBackend: factory })
    const sender = { send: vi.fn(), once: vi.fn(), isDestroyed: vi.fn(() => false) }
    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: '/tmp/pump-1.naivl' })
    await invoke(handlers, naivaultIpcChannels.openVault, { vaultPath: '/tmp/pump-2.naivl' })
    const watchHandler = handlers.get(naivaultIpcChannels.watchVaultChanges)
    if (!watchHandler) throw new Error('Missing change watch handler')
    // SAFETY: this handler only uses the sender methods supplied by the fake above.
    await watchHandler(ipcEvent(sender as never))

    await vi.waitFor(() => {
      expect(sender.send).toHaveBeenCalledWith(naivaultIpcChannels.vaultChanged, {
        sessionId: 'pump-session-1'
      })
      expect(sender.send).toHaveBeenCalledWith(naivaultIpcChannels.vaultChanged, {
        sessionId: 'pump-session-2'
      })
    })
  })

  it('serves images for any open vault and answers 410 once that vault closes', async () => {
    const backend = createBackend({
      id: 'image-session',
      vaultPath: '/tmp/image.naivl',
      lockMode: 'open',
      openedAt: '2026-10-01T00:00:00.000Z'
    })
    const service = new NaiVaultSessionService(() => backend)
    await service.openVault({ vaultPath: '/tmp/image.naivl' })
    const url = 'naivault-image://full?sessionId=image-session&imageId=image-1'

    const served = await serveVaultImage(service, { url })
    expect(served.status).toBe(200)
    expect(served.headers.get('content-type')).toBe('image/png')

    await service.closeVault({ sessionId: 'image-session' })
    expect((await serveVaultImage(service, { url })).status).toBe(410)
    backend.loadFullImage = vi.fn(async () => {
      throw new Error('disk gone')
    })
    await service.openVault({ vaultPath: '/tmp/image.naivl' })
    expect((await serveVaultImage(service, { url })).status).toBe(502)
  })

  it('serves raw thumbnails with their own type and caches them for good', async () => {
    const backend = createBackend({
      id: 'tile-session',
      vaultPath: '/tmp/tile.naivl',
      lockMode: 'open',
      openedAt: '2026-10-01T00:00:00.000Z'
    })
    const service = new NaiVaultSessionService(() => backend)
    await service.openVault({ vaultPath: '/tmp/tile.naivl' })
    const url = 'naivault-image://thumbnail?sessionId=tile-session&imageId=image-1&v=1'

    const served = await serveVaultImage(service, { url })
    expect(served.status).toBe(200)
    expect(served.headers.get('content-type')).toBe('image/webp')
    expect(served.headers.get('cache-control')).toBe('private, max-age=31536000, immutable')
    expect(new Uint8Array(await served.arrayBuffer())).toEqual(new Uint8Array([1, 2, 3]))
    expect(backend.loadThumbnail).toHaveBeenCalledWith({
      sessionId: 'tile-session',
      imageId: 'image-1'
    })
    expect(backend.loadThumbnailPage).not.toHaveBeenCalled()

    backend.loadThumbnail = vi.fn(async () => {
      throw createNaiVaultError('invalid_vault')
    })
    expect((await serveVaultImage(service, { url })).status).toBe(404)
  })
})
