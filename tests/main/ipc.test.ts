import type { IpcMain, IpcMainInvokeEvent } from 'electron'
import { describe, expect, it, vi } from 'vitest'

import type { VaultBackend } from '../../src/main/naivault/backend'
import { registerNaiVaultIpcHandlers } from '../../src/main/naivault/ipc'
import type {
  Caption,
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
  VaultSession
} from '../../src/shared'
import { naivaultIpcChannels } from '../../src/shared'

const electronMocks = vi.hoisted(() => ({
  createFromBuffer: vi.fn(() => ({ nativeImage: true })),
  writeImage: vi.fn(),
  showOpenDialog: vi.fn(),
  showSaveDialog: vi.fn()
}))

type IpcHandleListener = Parameters<Pick<IpcMain, 'handle'>['handle']>[1]

function createIpcHarness(backend?: VaultBackend): Map<string, IpcHandleListener> {
  const handlers = new Map<string, IpcHandleListener>()
  registerNaiVaultIpcHandlers(
    {
      handle: (channel, listener) => {
        handlers.set(channel, listener)
      }
    },
    backend,
    {
      clipboard: { writeImage: electronMocks.writeImage },
      dialog: {
        showOpenDialog: electronMocks.showOpenDialog,
        showSaveDialog: electronMocks.showSaveDialog
      },
      nativeImage: { createFromBuffer: electronMocks.createFromBuffer }
    }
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
      schemaVersion: 2,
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
    loadCaptions: vi.fn(async (): Promise<Caption[]> => []),
    loadTagSummaries: vi.fn(async (): Promise<TagSummary[]> => []),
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

  it('keeps an explicit one-active-session lifecycle and rejects closed sessions', async () => {
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'password',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const handlers = createIpcHarness(backend)

    await expect(
      invoke(handlers, naivaultIpcChannels.openVault, {
        vaultPath: session.vaultPath,
        password: 'pw'
      })
    ).resolves.toEqual({ ok: true, value: session })

    await expect(invoke(handlers, naivaultIpcChannels.getSession)).resolves.toEqual({
      ok: true,
      value: session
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
      defaultAccess: 'read' as const,
      itemRules: [],
      protocolVersion: 1 as const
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
    await expect(invoke(handlers, naivaultIpcChannels.getVaultServer)).resolves.toMatchObject({
      ok: true,
      value: { state: 'stopped', lanEnabled: false }
    })
    await expect(
      invoke(handlers, naivaultIpcChannels.unlockVaultServer, { password: 'wrong' })
    ).resolves.toMatchObject({ ok: false, error: { code: 'wrong_password' } })
    // A wrong password must not re-open the LAN.
    expect(lanOn).toBe(false)
    await expect(
      invoke(handlers, naivaultIpcChannels.unlockVaultServer, { password: 'correct' })
    ).resolves.toEqual({ ok: true, value: session })
    // Unlocking restores the LAN server that was serving before the lock.
    expect(backend.startVaultServer).toHaveBeenCalled()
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

  it('scans the local network for vault servers without an active session', async () => {
    const session: VaultSession = {
      id: 'scan-session',
      vaultPath: '/tmp/scan.naivl',
      lockMode: 'open',
      openedAt: '2026-08-22T00:00:00.000Z'
    }
    const backend = createBackend(session)
    const discovered = [
      {
        addresses: ['http://192.168.1.4:43123'],
        port: 43123,
        instanceId: 'instance-1',
        authRequired: true,
        computerName: 'Ramas-MacBook',
        fileName: 'scan.naivl',
        protocolVersion: 1
      }
    ]
    backend.scanRemoteVaults = vi.fn(async () => discovered)
    const handlers = createIpcHarness(backend)

    // Deliberately no openVault call first: discovery must work from the
    // locked splash screen before any vault is unlocked.
    await expect(
      invoke(handlers, naivaultIpcChannels.scanRemoteVaults, { timeoutMs: 500 })
    ).resolves.toEqual({ ok: true, value: discovered })
    expect(backend.scanRemoteVaults).toHaveBeenCalledWith({ timeoutMs: 500 })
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
      defaultPath: 'naivault.naivl',
      filters: [{ name: 'NaiVault vaults', extensions: ['naivl'] }],
      properties: ['createDirectory', 'showOverwriteConfirmation']
    })
    expect(electronMocks.showOpenDialog).toHaveBeenCalledWith({
      title: 'Open NaiVault Vault',
      properties: ['openFile'],
      filters: [{ name: 'NaiVault vaults', extensions: ['naivl'] }]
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
