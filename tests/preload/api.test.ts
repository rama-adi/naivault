import type { IpcRenderer, IpcRendererEvent } from 'electron'
import { describe, expect, it, vi } from 'vitest'
import { createNaiVaultPreloadApi } from '../../src/preload/api'
import {
  NaiVaultApiError,
  type CompressionProgressEvent,
  type MigrationProgressEvent,
  type NaiVaultResult,
  type TagRebuildProgressEvent,
  type VaultChangedEvent,
  type VaultSession
} from '../../src/shared'

interface RecordedSubscription<P> {
  channel: string
  handler: (event: IpcRendererEvent, ...args: P[]) => void
  deliver: (progress: P) => void
}

/**
 * A faithful fake for the exported `IpcEventSource` contract
 * (`Pick<IpcRenderer, 'on' | 'removeListener'>`): subscriptions are recorded so
 * tests can deliver progress payloads through the very handler Electron would
 * invoke, and unsubscribe identity can be asserted without module mocking.
 */
class FakeProgressEvents<P> implements Pick<IpcRenderer, 'on' | 'removeListener'> {
  readonly subscriptions: RecordedSubscription<P>[] = []
  readonly removals: RecordedSubscription<P>[] = []

  on(channel: string, listener: (event: IpcRendererEvent, ...args: P[]) => void): this {
    // SAFETY: every NaiVault progress handler ignores its IpcRendererEvent and
    // reads only the payload argument delivered after it.
    const emptyEvent = {} as IpcRendererEvent
    this.subscriptions.push({
      channel,
      handler: listener,
      deliver: (progress) => listener(emptyEvent, progress)
    })
    return this
  }

  removeListener(channel: string, listener: (event: IpcRendererEvent, ...args: P[]) => void): this {
    const recorded = this.subscriptions.find(
      (subscription) => subscription.channel === channel && subscription.handler === listener
    )
    if (!recorded) throw new Error(`removeListener called for unknown handler on ${channel}`)
    this.removals.push(recorded)
    return this
  }
}

describe('NaiVault preload API contract', () => {
  it('exposes typed methods that call IPC and unwrap successful results', async () => {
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

  it('subscribes to migration progress events and returns an unsubscribe handler', () => {
    const invoke = vi.fn(async (): Promise<NaiVaultResult<unknown>> => ({ ok: true, value: null }))
    const source = new FakeProgressEvents<MigrationProgressEvent>()
    const api = createNaiVaultPreloadApi(invoke, source)
    const listener = vi.fn()

    const unsubscribe = api.onMigrationProgress(listener)

    expect(source.subscriptions).toHaveLength(1)
    const subscription = source.subscriptions[0]
    expect(subscription?.channel).toBe('naivault:vault:migrate-schema:progress')
    subscription?.deliver({
      sessionId: 'session-1',
      state: 'running',
      workId: 'backfill_metadata',
      label: 'Migrating image metadata',
      progress: 25,
      completedWorkIds: []
    })
    expect(listener).toHaveBeenCalledWith({
      sessionId: 'session-1',
      state: 'running',
      workId: 'backfill_metadata',
      label: 'Migrating image metadata',
      progress: 25,
      completedWorkIds: []
    })

    unsubscribe()
    expect(source.removals).toEqual([subscription])
  })

  it('calls compression IPC and subscribes to compression progress', () => {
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
    const source = new FakeProgressEvents<CompressionProgressEvent>()
    const api = createNaiVaultPreloadApi(invoke, source)
    const listener = vi.fn()

    void api.getVaultCompression({ sessionId: 'session-1' })
    void api.compressVault({ sessionId: 'session-1', algorithm: 'zstd-max' })
    const unsubscribe = api.onCompressionProgress(listener)

    expect(invoke).toHaveBeenCalledWith('naivault:vault:compression:get', {
      sessionId: 'session-1'
    })
    expect(invoke).toHaveBeenCalledWith('naivault:vault:compression:run', {
      sessionId: 'session-1',
      algorithm: 'zstd-max'
    })
    expect(source.subscriptions).toHaveLength(1)
    const subscription = source.subscriptions[0]
    expect(subscription?.channel).toBe('naivault:vault:compression:progress')
    const progressEvent: CompressionProgressEvent = {
      algorithm: 'zstd-max',
      originalVaultSize: 100,
      currentVaultSize: 60,
      originalPayloadBytes: 80,
      storedPayloadBytes: 40,
      processed: 2,
      remaining: 0,
      total: 2,
      finalized: false,
      sessionId: 'session-1',
      state: 'running',
      phase: 'compressing',
      progress: 50,
      detail: 'Compressing the first image batch · 2s in this step'
    }
    subscription?.deliver(progressEvent)
    expect(listener).toHaveBeenCalledWith(progressEvent)

    unsubscribe()
    expect(source.removals).toEqual([subscription])
  })

  it('subscribes to tag rebuild progress events and returns an unsubscribe handler', () => {
    const invoke = vi.fn(async (): Promise<NaiVaultResult<unknown>> => ({ ok: true, value: null }))
    const source = new FakeProgressEvents<TagRebuildProgressEvent>()
    const api = createNaiVaultPreloadApi(invoke, source)
    const listener = vi.fn()

    const unsubscribe = api.onTagRebuildProgress(listener)

    expect(source.subscriptions).toHaveLength(1)
    const subscription = source.subscriptions[0]
    expect(subscription?.channel).toBe('naivault:tags:rebuild:progress')
    subscription?.deliver({
      sessionId: 'session-1',
      phase: 'rebuilding',
      current: 2,
      total: 8
    })
    expect(listener).toHaveBeenCalledWith({
      sessionId: 'session-1',
      phase: 'rebuilding',
      current: 2,
      total: 8
    })

    unsubscribe()
    expect(source.removals).toEqual([subscription])
  })

  it('registers change events before starting the pump and unregisters on cleanup', () => {
    const source = new FakeProgressEvents<VaultChangedEvent>()
    const listener = vi.fn()
    const invoke = vi.fn(async (channel: string) => {
      if (channel === 'naivault:vault:changed:watch') {
        source.subscriptions[0]?.deliver({ sessionId: 'session-1' })
      }
      return { ok: true, value: undefined }
    })
    const unsubscribe = createNaiVaultPreloadApi(invoke, source).onVaultChanged(listener)
    expect(listener).toHaveBeenCalledWith({ sessionId: 'session-1' })
    unsubscribe()
    expect(source.removals).toEqual(source.subscriptions)
    expect(invoke).toHaveBeenLastCalledWith('naivault:vault:changed:unwatch')
  })

  it('throws NaiVaultApiError with normalized error details for failed results', async () => {
    const invoke = vi.fn(async (): Promise<NaiVaultResult<never>> => {
      return {
        ok: false,
        error: {
          code: 'closed_session',
          message: 'This vault session has ended. Reopen the vault and try again.'
        }
      }
    })
    const api = createNaiVaultPreloadApi(invoke)

    await expect(api.loadCaptions('session-1')).rejects.toMatchObject({
      name: 'NaiVaultApiError',
      code: 'closed_session',
      message: 'This vault session has ended. Reopen the vault and try again.'
    })
    await expect(api.loadCaptions('session-1')).rejects.toBeInstanceOf(NaiVaultApiError)
  })
})
