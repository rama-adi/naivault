import { describe, expect, it, vi } from 'vitest'
import type { NaiVaultResult, VaultSession } from '../../src/shared'

const electronMocks = vi.hoisted(() => ({
  on: vi.fn(),
  removeListener: vi.fn(),
  invoke: vi.fn()
}))

vi.mock('electron', () => ({
  contextBridge: { exposeInMainWorld: vi.fn() },
  ipcRenderer: electronMocks
}))

vi.mock('@electron-toolkit/preload', () => ({
  electronAPI: {}
}))

describe('NaiVault preload API contract', () => {
  it('exposes typed methods that call IPC and unwrap successful results', async () => {
    const { createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const session: VaultSession = {
      id: 'session-1',
      vaultPath: '/tmp/demo.naivl',
      lockMode: 'open',
      openedAt: '2026-05-16T00:00:00.000Z'
    }
    const invoke = vi.fn(async (): Promise<NaiVaultResult<VaultSession>> => {
      return { ok: true, value: session }
    })
    const api = createNaiVaultPreloadApi(invoke)

    await expect(api.openVault({ vaultPath: session.vaultPath })).resolves.toEqual(session)
    expect(invoke).toHaveBeenCalledWith('naivault:vault:open', { vaultPath: session.vaultPath })
  })

  it('passes binary store operations through IPC without base64 conversion', async () => {
    const { createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const image = new Uint8Array([1, 2, 3])
    const invoke = vi.fn(async (): Promise<NaiVaultResult<{ imageId: string }>> => {
      return { ok: true, value: { imageId: 'image-1' } }
    })
    const api = createNaiVaultPreloadApi(invoke)

    await expect(
      api.insertImage({
        sessionId: 'session-1',
        metadataCommentJson: '{}',
        imageType: 'image/png',
        image,
        thumbnail: image
      })
    ).resolves.toEqual({ imageId: 'image-1' })
    expect(invoke).toHaveBeenCalledWith('naivault:image:insert', {
      sessionId: 'session-1',
      metadataCommentJson: '{}',
      imageType: 'image/png',
      image,
      thumbnail: image
    })
  })

  it('exposes import and bulk ingest IPC calls', async () => {
    const { createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const invoke = vi.fn(async (): Promise<NaiVaultResult<unknown>> => {
      return { ok: true, value: { filePath: null } }
    })
    const api = createNaiVaultPreloadApi(invoke)

    await expect(api.selectImportFile()).resolves.toEqual({ filePath: null })
    await api.selectCreateVaultPath()
    await api.selectOpenVaultPath()
    await api.createBulkIngestFolder()
    await api.copyFullImage({ sessionId: 'session-1', imageId: 'image-1' })
    await api.rebuildTags({ sessionId: 'session-1' })
    await api.openBulkIngestFolder({ folderPath: '/tmp/naivault-bulk-demo' })
    await api.scanBulkIngestFolder({ folderPath: '/tmp/naivault-bulk-demo' })
    await api.cleanupBulkIngestFolder({ folderPath: '/tmp/naivault-bulk-demo' })

    expect(invoke).toHaveBeenCalledWith('naivault:import:select-file')
    expect(invoke).toHaveBeenCalledWith('naivault:vault:select-create-path')
    expect(invoke).toHaveBeenCalledWith('naivault:vault:select-open-path')
    expect(invoke).toHaveBeenCalledWith('naivault:bulk:create-folder')
    expect(invoke).toHaveBeenCalledWith('naivault:image:copy-full', {
      sessionId: 'session-1',
      imageId: 'image-1'
    })
    expect(invoke).toHaveBeenCalledWith('naivault:tags:rebuild', { sessionId: 'session-1' })
    expect(invoke).toHaveBeenCalledWith('naivault:bulk:open-folder', {
      folderPath: '/tmp/naivault-bulk-demo'
    })
    expect(invoke).toHaveBeenCalledWith('naivault:bulk:scan-folder', {
      folderPath: '/tmp/naivault-bulk-demo'
    })
    expect(invoke).toHaveBeenCalledWith('naivault:bulk:cleanup-folder', {
      folderPath: '/tmp/naivault-bulk-demo'
    })
  })

  it('subscribes to migration progress events and returns an unsubscribe handler', async () => {
    const { createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const invoke = vi.fn(async (): Promise<NaiVaultResult<unknown>> => ({ ok: true, value: null }))
    const api = createNaiVaultPreloadApi(invoke)
    const listener = vi.fn()

    const unsubscribe = api.onMigrationProgress(listener)

    expect(electronMocks.on).toHaveBeenCalledWith(
      'naivault:vault:migrate-schema:progress',
      expect.any(Function)
    )
    const handler = electronMocks.on.mock.calls.at(-1)?.[1] as (
      event: unknown,
      progress: unknown
    ) => void
    handler({}, { sessionId: 'session-1', progress: 25 })
    expect(listener).toHaveBeenCalledWith({ sessionId: 'session-1', progress: 25 })

    unsubscribe()
    expect(electronMocks.removeListener).toHaveBeenCalledWith(
      'naivault:vault:migrate-schema:progress',
      handler
    )
  })

  it('calls compression IPC and subscribes to compression progress', async () => {
    const { createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const invoke = vi.fn(
      async (): Promise<NaiVaultResult<unknown>> => ({
        ok: true,
        value: {
          algorithm: 'zstd-max',
          originalVaultSize: 100,
          currentVaultSize: 60,
          originalPayloadBytes: 80,
          storedPayloadBytes: 40,
          processed: 2,
          remaining: 0,
          total: 2,
          finalized: true
        }
      })
    )
    const api = createNaiVaultPreloadApi(invoke)
    const listener = vi.fn()

    await api.getVaultCompression({ sessionId: 'session-1' })
    await api.compressVault({ sessionId: 'session-1', algorithm: 'zstd-max' })
    const unsubscribe = api.onCompressionProgress(listener)

    expect(invoke).toHaveBeenCalledWith('naivault:vault:compression:get', {
      sessionId: 'session-1'
    })
    expect(invoke).toHaveBeenCalledWith('naivault:vault:compression:run', {
      sessionId: 'session-1',
      algorithm: 'zstd-max'
    })
    expect(electronMocks.on).toHaveBeenCalledWith(
      'naivault:vault:compression:progress',
      expect.any(Function)
    )
    const handler = electronMocks.on.mock.calls.at(-1)?.[1] as (
      event: unknown,
      progress: unknown
    ) => void
    handler(
      {},
      {
        sessionId: 'session-1',
        state: 'running',
        phase: 'compressing',
        progress: 50,
        detail: 'Compressing the first image batch · 2s in this step'
      }
    )
    expect(listener).toHaveBeenCalledWith({
      sessionId: 'session-1',
      state: 'running',
      phase: 'compressing',
      progress: 50,
      detail: 'Compressing the first image batch · 2s in this step'
    })

    unsubscribe()
    expect(electronMocks.removeListener).toHaveBeenCalledWith(
      'naivault:vault:compression:progress',
      handler
    )
  })

  it('subscribes to tag rebuild progress events and returns an unsubscribe handler', async () => {
    const { createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const invoke = vi.fn(async (): Promise<NaiVaultResult<unknown>> => ({ ok: true, value: null }))
    const api = createNaiVaultPreloadApi(invoke)
    const listener = vi.fn()

    const unsubscribe = api.onTagRebuildProgress(listener)

    expect(electronMocks.on).toHaveBeenCalledWith(
      'naivault:tags:rebuild:progress',
      expect.any(Function)
    )
    const handler = electronMocks.on.mock.calls.at(-1)?.[1] as (
      event: unknown,
      progress: unknown
    ) => void
    handler({}, { sessionId: 'session-1', phase: 'rebuilding', current: 2, total: 8 })
    expect(listener).toHaveBeenCalledWith({
      sessionId: 'session-1',
      phase: 'rebuilding',
      current: 2,
      total: 8
    })

    unsubscribe()
    expect(electronMocks.removeListener).toHaveBeenCalledWith(
      'naivault:tags:rebuild:progress',
      handler
    )
  })

  it('throws NaiVaultApiError with normalized error details for failed results', async () => {
    const { NaiVaultApiError, createNaiVaultPreloadApi } = await import('../../src/preload/index')
    const invoke = vi.fn(async (): Promise<NaiVaultResult<never>> => {
      return {
        ok: false,
        error: {
          code: 'closed_session',
          message: 'The vault session is closed.'
        }
      }
    })
    const api = createNaiVaultPreloadApi(invoke)

    await expect(api.loadCaptions('session-1')).rejects.toMatchObject({
      name: 'NaiVaultApiError',
      code: 'closed_session',
      message: 'The vault session is closed.'
    })
    await expect(api.loadCaptions('session-1')).rejects.toBeInstanceOf(NaiVaultApiError)
  })
})
