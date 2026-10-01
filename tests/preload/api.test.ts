import type { IpcMain, IpcMainInvokeEvent, IpcRenderer, IpcRendererEvent } from 'electron'
import { describe, expect, it, vi } from 'vitest'
import { PlaceholderVaultBackend } from '../../src/main/naivault/backend'
import { registerNaiVaultIpcHandlers } from '../../src/main/naivault/ipc'
import { ScriptedDialogs } from '../../src/main/naivault/testing/scripted-dialogs'
import { createNaiVaultPreloadApi } from '../../src/preload/api'
import {
  NaiVaultApiError,
  naivaultIpcChannels,
  type NaiVaultApi,
  type NaiVaultResult,
  type OpenVaultsChangedEvent,
  type VaultChangedEvent
} from '../../src/shared'

type IpcHandleListener = Parameters<Pick<IpcMain, 'handle'>['handle']>[1]
type ProgressPayload = VaultChangedEvent | OpenVaultsChangedEvent

interface RecordedSubscription {
  channel: string
  handler: (event: IpcRendererEvent, payload: ProgressPayload) => void
}

/** Records subscriptions so tests can deliver payloads through the handler Electron would call. */
class FakeEventSource implements Pick<IpcRenderer, 'on' | 'removeListener'> {
  readonly subscriptions: RecordedSubscription[] = []
  readonly removals: RecordedSubscription[] = []

  on(channel: string, listener: (event: IpcRendererEvent, payload: ProgressPayload) => void): this {
    this.subscriptions.push({ channel, handler: listener })
    return this
  }

  removeListener(
    channel: string,
    listener: (event: IpcRendererEvent, payload: ProgressPayload) => void
  ): this {
    const recorded = this.subscriptions.find(
      (subscription) => subscription.channel === channel && subscription.handler === listener
    )
    if (!recorded) throw new Error(`removeListener called for unknown handler on ${channel}`)
    this.removals.push(recorded)
    return this
  }

  deliver(channel: string, payload: ProgressPayload): void {
    // SAFETY: preload handlers ignore the IpcRendererEvent and read only the payload.
    const emptyEvent = {} as IpcRendererEvent
    for (const subscription of this.subscriptions) {
      if (subscription.channel === channel) subscription.handler(emptyEvent, payload)
    }
  }
}

/** The real main-process handlers, reachable through a preload-style `invoke`. */
interface Loopback {
  invoke: IpcRenderer['invoke']
  missing: string[]
  handled: (channel: string) => boolean
}

function loopbackInvoke(): Loopback {
  const handlers = new Map<string, IpcHandleListener>()
  registerNaiVaultIpcHandlers(
    { handle: (channel, listener) => void handlers.set(channel, listener) },
    () => new PlaceholderVaultBackend(),
    {
      dialog: new ScriptedDialogs(() => undefined).dialog,
      clipboard: { writeImage: vi.fn() },
      // SAFETY: copyFullImage fails at the placeholder backend before nativeImage is used.
      nativeImage: { createFromBuffer: vi.fn() } as never,
      shell: { openPath: vi.fn(async () => ''), trashItem: vi.fn(async () => undefined) }
    }
  )
  const missing: string[] = []
  // SAFETY: handlers only read `event.sender.send`/`once`/`isDestroyed`.
  const event: IpcMainInvokeEvent = {
    sender: { send: vi.fn(), once: vi.fn(), isDestroyed: () => false }
  } as never
  // SAFETY: the loopback forwards exactly what IpcRenderer.invoke would send.
  const invoke = (async (channel: string, ...args: never[]) => {
    const handler = handlers.get(channel)
    if (!handler) {
      missing.push(channel)
      throw new Error(`No handler registered for '${channel}'`)
    }
    return handler(event, ...args)
  }) as IpcRenderer['invoke']
  return { invoke, missing, handled: (channel) => handlers.has(channel) }
}

/** Called for real these would create folders on disk; only their registration is checked. */
const sideEffectMethods = new Map<keyof NaiVaultApi, string>([
  ['createBulkIngestFolder', naivaultIpcChannels.createBulkIngestFolder]
])

const subscriptionMethods = new Set<keyof NaiVaultApi>([
  'onCompressionProgress',
  'onMigrationProgress',
  'onTagRebuildProgress',
  'onVaultChanged',
  'onSessionLost',
  'onOpenVaultsChanged',
  'onNovelAiDownload',
  'onNovelAiFileChooser'
])

describe('preload ↔ main contract', () => {
  it('every preload method reaches a registered main handler and unwraps its envelope', async () => {
    const { invoke, missing, handled } = loopbackInvoke()
    const api = createNaiVaultPreloadApi(invoke, new FakeEventSource())
    // SAFETY: Object.keys of the API object yields exactly its NaiVaultApi method names.
    const methods = Object.keys(api) as Array<keyof NaiVaultApi>
    const requestMethods = methods.filter(
      (method) => !subscriptionMethods.has(method) && !sideEffectMethods.has(method)
    )
    expect(requestMethods.length).toBeGreaterThan(30)
    for (const channel of sideEffectMethods.values()) expect(handled(channel), channel).toBe(true)

    for (const method of requestMethods) {
      // SAFETY: each method is called with a minimal request; only the
      // transport contract is under test, not the request semantics.
      const call = api[method] as (request?: { sessionId: string }) => Promise<void>
      const outcome = await call({ sessionId: 'no-such-session' }).then(
        () => 'resolved',
        (error: Error) => (error instanceof NaiVaultApiError ? 'vault-error' : error.message)
      )
      expect(['resolved', 'vault-error'], `${method} → ${outcome}`).toContain(outcome)
    }
    expect(missing).toEqual([])
  })

  it('turns main-side failures into NaiVaultApiError with the stable code and message', async () => {
    const { invoke } = loopbackInvoke()
    const api = createNaiVaultPreloadApi(invoke, new FakeEventSource())

    await expect(
      api.loadImageCaptions({ sessionId: 'stale-session', imageId: 'image-1' })
    ).rejects.toMatchObject({
      name: 'NaiVaultApiError',
      code: 'closed_session',
      message: 'This vault session has ended. Reopen the vault and try again.'
    })
    await expect(api.openVault({ vaultPath: '/tmp/x.naivl' })).rejects.toBeInstanceOf(
      NaiVaultApiError
    )
  })

  it('passes binary payloads through unchanged (no base64 round trip)', async () => {
    const image = new Uint8Array([0, 255, 1, 254])
    const invoke = vi.fn(
      async (): Promise<NaiVaultResult<{ imageId: string }>> => ({
        ok: true,
        value: { imageId: 'image-1' }
      })
    )
    const api = createNaiVaultPreloadApi(invoke, new FakeEventSource())
    await api.insertImage({
      sessionId: 'session-1',
      metadataCommentJson: '{}',
      imageType: 'image/png',
      image,
      thumbnail: image
    })
    expect(invoke).toHaveBeenCalledWith(
      naivaultIpcChannels.insertImage,
      expect.objectContaining({ image, thumbnail: image })
    )
  })
})

describe('preload event subscriptions', () => {
  it.each([
    ['onCompressionProgress', naivaultIpcChannels.compressVaultProgress],
    ['onMigrationProgress', naivaultIpcChannels.migrateVaultSchemaProgress],
    ['onTagRebuildProgress', naivaultIpcChannels.rebuildTagsProgress]
  ] as const)(
    '%s listens where main sends and unsubscribes the same handler',
    (method, channel) => {
      const source = new FakeEventSource()
      const api = createNaiVaultPreloadApi(vi.fn(), source)
      const listener = vi.fn()

      const unsubscribe = api[method](listener)
      source.deliver(channel, { sessionId: 'session-1' })
      expect(listener).toHaveBeenCalledWith({ sessionId: 'session-1' })

      unsubscribe()
      expect(source.removals).toEqual(source.subscriptions)
    }
  )

  it('delivers open-vault changes from the broadcast channel', () => {
    const source = new FakeEventSource()
    const api = createNaiVaultPreloadApi(vi.fn(), source)
    const listener = vi.fn()
    const state: OpenVaultsChangedEvent = { sessions: [], activeSessionId: null }

    const unsubscribe = api.onOpenVaultsChanged(listener)
    source.deliver(naivaultIpcChannels.openVaultsChanged, state)
    expect(listener).toHaveBeenCalledWith(state)

    unsubscribe()
    expect(source.removals).toEqual(source.subscriptions)
  })

  it('registers change events before starting the pump so the first push is not lost', () => {
    const source = new FakeEventSource()
    const listener = vi.fn()
    const invoke = vi.fn(async (channel: string) => {
      if (channel === naivaultIpcChannels.watchVaultChanges) {
        source.deliver(naivaultIpcChannels.vaultChanged, { sessionId: 'session-1' })
      }
      return { ok: true, value: undefined }
    })
    const unsubscribe = createNaiVaultPreloadApi(invoke, source).onVaultChanged(listener)
    expect(listener).toHaveBeenCalledWith({ sessionId: 'session-1' })

    unsubscribe()
    expect(source.removals).toEqual(source.subscriptions)
    expect(invoke).toHaveBeenLastCalledWith(naivaultIpcChannels.unwatchVaultChanges)
  })
})
