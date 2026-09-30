import type { IpcMain, IpcMainInvokeEvent } from 'electron'
import { describe, expect, it, vi } from 'vitest'
import { PlaceholderVaultBackend, type VaultBackend } from '../../src/main/naivault/backend'
import { registerNaiVaultIpcHandlers } from '../../src/main/naivault/ipc'
import type { NaiVaultNativeApis } from '../../src/main/naivault/ipc/register'
import { ScriptedDialogs } from '../../src/main/naivault/testing/scripted-dialogs'
import type { NaiVaultSerializedError } from '../../src/shared/errors'
import {
  naivaultErrorMessages,
  naivaultIpcChannels,
  type NaiVaultResult,
  type VaultSession
} from '../../src/shared'

type IpcHandleListener = Parameters<Pick<IpcMain, 'handle'>['handle']>[1]
type ChannelName = (typeof naivaultIpcChannels)[keyof typeof naivaultIpcChannels]

/** Channels main pushes to renderers, or that are not request/response envelopes. */
const nonEnvelopeChannels = new Set<ChannelName>([
  naivaultIpcChannels.compressVaultProgress,
  naivaultIpcChannels.migrateVaultSchemaProgress,
  naivaultIpcChannels.rebuildTagsProgress,
  naivaultIpcChannels.vaultChanged,
  naivaultIpcChannels.sessionLost,
  naivaultIpcChannels.openVaultsChanged,
  naivaultIpcChannels.novelAiDownloadUpdated,
  naivaultIpcChannels.novelAiFileChooserOpened,
  naivaultIpcChannels.watchVaultChanges,
  naivaultIpcChannels.unwatchVaultChanges,
  // Ignores its payload and creates a real temp folder; covered by import-support tests.
  naivaultIpcChannels.createBulkIngestFolder
])

/** What a compromised or buggy renderer could send instead of a typed request. */
const malformedPayloads = [undefined, null, 0, -1, 'not-a-request', [], {}, { sessionId: 42 }]

const session: VaultSession = {
  id: 'session-1',
  vaultPath: '/tmp/ipc-boundary.naivl',
  lockMode: 'open',
  openedAt: '2026-01-01T00:00:00.000Z'
}

function inertNativeApis(): NaiVaultNativeApis {
  const dialogs = new ScriptedDialogs(() => {
    throw new Error('dialogs are not scripted in this test')
  })
  return {
    dialog: dialogs.dialog,
    clipboard: { writeImage: vi.fn() },
    // SAFETY: no handler exercised here reaches nativeImage (copy fails before it).
    nativeImage: { createFromBuffer: vi.fn() } as never,
    shell: { openPath: vi.fn(async () => ''), trashItem: vi.fn(async () => undefined) }
  }
}

function register(backend: VaultBackend): Map<string, IpcHandleListener> {
  const handlers = new Map<string, IpcHandleListener>()
  registerNaiVaultIpcHandlers(
    { handle: (channel, listener) => void handlers.set(channel, listener) },
    () => backend,
    inertNativeApis()
  )
  return handlers
}

function event(): IpcMainInvokeEvent {
  // SAFETY: handlers only touch `sender.send` (progress fan-out) and the
  // lifecycle hooks of `sender` for watch channels, which are excluded here.
  return { sender: { send: vi.fn() } } as never
}

function expectEnvelope(result: NaiVaultResult<unknown>): void {
  expect(result).toBeInstanceOf(Object)
  if (result.ok) return
  expect(Object.keys(naivaultErrorMessages)).toContain(result.error.code)
  expect(result.error.message).toBe(naivaultErrorMessages[result.error.code])
}

/** A backend that is "open" but throws `thrown` from every call. */
type ThrownValue = Error | NaiVaultSerializedError | string | number | null | undefined

function throwingBackend(thrown: ThrownValue): VaultBackend {
  const backend = new PlaceholderVaultBackend()
  const fail = async (): Promise<never> => {
    throw thrown
  }
  backend.openVault = async () => session
  backend.loadThumbnailPage = fail
  backend.loadCategories = fail
  backend.deleteImage = fail
  backend.insertImage = fail
  return backend
}

describe('IPC boundary robustness', () => {
  it('answers every request channel with a result envelope, whatever the payload', async () => {
    const handlers = register(new PlaceholderVaultBackend())
    const requestChannels = Object.values(naivaultIpcChannels).filter(
      (channel) => !nonEnvelopeChannels.has(channel)
    )
    expect(requestChannels.length).toBeGreaterThan(30)

    for (const channel of requestChannels) {
      const handler = handlers.get(channel)
      expect(handler, `handler for ${channel}`).toBeDefined()
      for (const payload of malformedPayloads) {
        const result = await Promise.resolve(handler?.(event(), payload)).catch((error: Error) => {
          throw new Error(`${channel} rejected for ${JSON.stringify(payload)}: ${error.message}`)
        })
        expectEnvelope(result)
      }
    }
  })

  it('never lets malformed session-scoped requests reach the backend', async () => {
    const backend = throwingBackend(new Error('backend must not be called'))
    const deleteImage = vi.spyOn(backend, 'deleteImage')
    const handlers = register(backend)
    await handlers.get(naivaultIpcChannels.openVault)?.(event(), { vaultPath: session.vaultPath })

    for (const payload of [{ sessionId: 'other-session', imageId: 'x' }, {}, null]) {
      const result = await handlers.get(naivaultIpcChannels.deleteImage)?.(event(), payload)
      expect(result).toMatchObject({ ok: false })
    }
    const stale = await handlers.get(naivaultIpcChannels.deleteImage)?.(event(), {
      sessionId: 'other-session',
      imageId: 'x'
    })
    expect(stale).toMatchObject({ ok: false, error: { code: 'closed_session' } })
    expect(deleteImage).not.toHaveBeenCalled()
  })

  it.each([
    ['an Error', new Error('disk I/O error'), 'native_failure'],
    ['a bare string', 'something broke', 'native_failure'],
    ['null', null, 'native_failure'],
    ['undefined', undefined, 'native_failure'],
    ['a number', 7, 'native_failure'],
    ['an envelope with an unknown code', { code: 'disk_on_fire', message: 'x' }, 'native_failure'],
    ['an envelope without a message', { code: 'wrong_password' }, 'native_failure'],
    [
      'a well-formed NaiVault error',
      { code: 'access_denied', message: naivaultErrorMessages.access_denied },
      'access_denied'
    ]
  ])('normalizes a backend that throws %s', async (_label, thrown, expectedCode) => {
    const handlers = register(throwingBackend(thrown))
    await handlers.get(naivaultIpcChannels.openVault)?.(event(), { vaultPath: session.vaultPath })

    const result = await handlers.get(naivaultIpcChannels.loadThumbnailPage)?.(event(), {
      sessionId: session.id,
      limit: 10
    })
    expect(result).toMatchObject({ ok: false, error: { code: expectedCode } })
    expectEnvelope(result)
  })

  it('keeps the error cause as diagnostic context without leaking it into the message', async () => {
    const handlers = register(throwingBackend(new Error('SQLITE_CORRUPT at page 7')))
    await handlers.get(naivaultIpcChannels.openVault)?.(event(), { vaultPath: session.vaultPath })

    const result = await handlers.get(naivaultIpcChannels.insertImage)?.(event(), {
      sessionId: session.id,
      metadataCommentJson: '{}',
      imageType: 'image/png',
      image: new Uint8Array([1]),
      thumbnail: new Uint8Array([1])
    })
    expect(result).toEqual({
      ok: false,
      error: {
        code: 'native_failure',
        message: naivaultErrorMessages.native_failure,
        cause: 'SQLITE_CORRUPT at page 7'
      }
    })
  })

  it('does not write to the clipboard when the image cannot be loaded', async () => {
    const backend = throwingBackend(new Error('gone'))
    backend.loadFullImage = async () => {
      throw new Error('image row missing')
    }
    const nativeApis = inertNativeApis()
    const handlers = new Map<string, IpcHandleListener>()
    registerNaiVaultIpcHandlers(
      { handle: (channel, listener) => void handlers.set(channel, listener) },
      () => backend,
      nativeApis
    )
    await handlers.get(naivaultIpcChannels.openVault)?.(event(), { vaultPath: session.vaultPath })

    const result = await handlers.get(naivaultIpcChannels.copyFullImage)?.(event(), {
      sessionId: session.id,
      imageId: 'missing'
    })
    expect(result).toMatchObject({ ok: false, error: { code: 'native_failure' } })
    expect(nativeApis.clipboard.writeImage).not.toHaveBeenCalled()
  })

  it('keeps serving other channels while one backend call hangs', async () => {
    const backend = throwingBackend(new Error('unused'))
    backend.loadThumbnailPage = () => new Promise(() => undefined)
    backend.loadCategories = async () => [{ id: 'c1', title: 'Still here' }]
    const handlers = register(backend)
    await handlers.get(naivaultIpcChannels.openVault)?.(event(), { vaultPath: session.vaultPath })

    void handlers.get(naivaultIpcChannels.loadThumbnailPage)?.(event(), {
      sessionId: session.id,
      limit: 10
    })
    await expect(
      handlers.get(naivaultIpcChannels.loadCategories)?.(event(), session.id)
    ).resolves.toEqual({ ok: true, value: [{ id: 'c1', title: 'Still here' }] })
    await expect(handlers.get(naivaultIpcChannels.getSession)?.(event())).resolves.toEqual({
      ok: true,
      value: { ...session, displayName: 'ipc-boundary.naivl' }
    })
  })
})
