import { EventEmitter } from 'node:events'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createContext, runInContext } from 'node:vm'
import { describe, expect, it, vi, type Mock } from 'vitest'
import type { NovelAiFileChooser } from '../../src/shared'
import { NovelAiConfigStore } from '../../src/main/naivault/novelai/config-store'
import { GUEST_FILE_LIMITS, NovelAiController } from '../../src/main/naivault/novelai/controller'
import type { NovelAiVaultPort } from '../../src/main/naivault/novelai/vault-importer'
import {
  acceptsVaultImages,
  NovelAiGuestBridge,
  type CdpPayload,
  type CdpValue,
  type GuestFile
} from '../../src/main/naivault/novelai/guest-bridge'

/** What a page script left behind: dispatched events and the file input's state. */
interface PageRecord {
  events: Array<{ target: string; type: string; files: File[] }>
  input: { files: File[] | null; accept: string } | null
}

/**
 * A stand-in for the NovelAI page: just enough DOM (DataTransfer, File, events, one file
 * input) for the bridge's generated scripts to really run, so a broken script or a
 * mangled byte fails here rather than silently in the guest.
 */
interface FakePage {
  record: PageRecord
  run: (code: string) => boolean
  call: (functionDeclaration: string, args: CdpValue[]) => string | number | boolean | null
}

interface EventTargetStub {
  dispatchEvent(event: Event): boolean
}

function createPage(input: { accept: string } | null = { accept: 'image/*' }): FakePage {
  const record: PageRecord = { events: [], input: input ? { files: null, ...input } : null }
  class DataTransfer {
    readonly list: File[] = []
    readonly items = { add: (file: File) => void this.list.push(file) }
    get files(): File[] {
      return this.list
    }
  }
  class Event {
    constructor(
      readonly type: string,
      readonly init: { clipboardData?: DataTransfer } = {}
    ) {}
  }
  const target = (name: string): EventTargetStub => ({
    dispatchEvent(event) {
      const files =
        event.init.clipboardData?.files ?? (name === 'input' ? (record.input?.files ?? []) : [])
      record.events.push({ target: name, type: event.type, files: [...files] })
      return true
    }
  })
  // defineProperties, not Object.assign: the accessors must stay live, like a real input.
  const inputNode = record.input
    ? Object.defineProperties(target('input'), {
        accept: { get: () => record.input?.accept ?? '' },
        files: {
          get: () => record.input?.files ?? null,
          set: (files: File[]) => {
            if (record.input) record.input.files = files
          }
        }
      })
    : null
  const context = createContext({
    atob,
    File,
    DataTransfer,
    Event,
    ClipboardEvent: Event,
    String,
    Uint8Array,
    inputNode,
    document: {
      body: target('body'),
      documentElement: target('html'),
      querySelector: (selector: string) => (selector.includes('type="file"') ? inputNode : null)
    }
  })
  return {
    record,
    run: (code) => runInContext(code, context),
    call: (functionDeclaration, args) =>
      runInContext(`(${functionDeclaration}).apply(inputNode, ${JSON.stringify(args)})`, context)
  }
}

class FakeDebugger extends EventEmitter {
  attached = false
  refuseAttach = false
  readonly commands: Array<{ method: string; params?: { [key: string]: CdpValue } }> = []

  constructor(private readonly page: FakePage) {
    super()
  }

  attach(): void {
    if (this.refuseAttach) throw new Error('Another debugger is already attached')
    this.attached = true
  }

  isAttached(): boolean {
    return this.attached
  }

  async sendCommand(method: string, params?: { [key: string]: CdpValue }): Promise<CdpPayload> {
    this.commands.push({ method, params })
    if (method === 'DOM.resolveNode') {
      return this.page.record.input ? { object: { objectId: 'input-1' } } : {}
    }
    if (method === 'Runtime.callFunctionOn') {
      const declaration = `${params?.functionDeclaration ?? ''}`
      // SAFETY: the bridge always sends arguments as an array of { value } entries.
      const args = (params?.arguments ?? []) as Array<{ value: CdpValue }>
      return {
        result: {
          value: this.page.call(
            declaration,
            args.map((arg) => arg.value)
          )
        }
      }
    }
    return {}
  }

  /** Chromium reporting that the page opened a file chooser. */
  openChooser(mode: 'selectSingle' | 'selectMultiple' = 'selectSingle', backendNodeId = 7): void {
    this.emit('message', { preventDefault: () => undefined }, 'Page.fileChooserOpened', {
      mode,
      backendNodeId
    })
  }

  sent(method: string): Array<{ [key: string]: CdpValue } | undefined> {
    return this.commands.filter((command) => command.method === method).map((c) => c.params)
  }
}

class FakeGuest extends EventEmitter {
  readonly debugger: FakeDebugger
  destroyed = false
  readonly worlds: number[] = []

  constructor(
    public url: string,
    readonly page = createPage()
  ) {
    super()
    this.debugger = new FakeDebugger(page)
  }

  getURL(): string {
    return this.url
  }

  isDestroyed(): boolean {
    return this.destroyed
  }

  async executeJavaScriptInIsolatedWorld(
    worldId: number,
    scripts: { code: string }[]
  ): Promise<boolean> {
    this.worlds.push(worldId)
    return this.page.run(scripts[0].code)
  }

  destroy(): void {
    this.destroyed = true
    this.emit('destroyed')
  }
}

const PNG_BYTES = new Uint8Array([137, 80, 78, 71, 13, 10, 26, 10, 0, 255, 128, 7])

function vaultFile(name: string): GuestFile {
  return { name, type: 'image/png', data: PNG_BYTES }
}

async function bytesOf(file: File): Promise<number[]> {
  return [...new Uint8Array(await file.arrayBuffer())]
}

interface BridgeFixture {
  bridge: NovelAiGuestBridge
  choosers: NovelAiFileChooser[]
  chooseSystemFiles: Mock<(multiple: boolean) => Promise<string[]>>
}

function createBridge(systemPaths: string[] = []): BridgeFixture {
  const choosers: NovelAiFileChooser[] = []
  const chooseSystemFiles = vi.fn<(multiple: boolean) => Promise<string[]>>(async () => systemPaths)
  const bridge = new NovelAiGuestBridge({
    emitFileChooser: (chooser) => choosers.push(chooser),
    chooseSystemFiles
  })
  return { bridge, choosers, chooseSystemFiles }
}

/** Lets the bridge's async debugger round-trips settle. */
async function settle(): Promise<void> {
  for (let index = 0; index < 5; index += 1) await Promise.resolve()
  await new Promise((resolve) => setImmediate(resolve))
}

describe('NovelAI guest bridge: inserting vault images', () => {
  it('pastes into image generation with the exact bytes, from its own JS world', async () => {
    const { bridge } = createBridge()
    const guest = new FakeGuest('https://novelai.net/image')
    bridge.attach(guest)

    await bridge.insert('image', [vaultFile('a.png'), vaultFile('b.png')])

    const [paste] = guest.page.record.events
    expect(paste).toMatchObject({ target: 'body', type: 'paste' })
    expect(paste.files.map((file) => [file.name, file.type])).toEqual([
      ['a.png', 'image/png'],
      ['b.png', 'image/png']
    ])
    expect(await bytesOf(paste.files[0])).toEqual([...PNG_BYTES])
    expect(guest.worlds[0]).toBeGreaterThan(0)
  })

  it('fills the inspect page input and fires input and change', async () => {
    const { bridge } = createBridge()
    const generation = new FakeGuest('https://novelai.net/image')
    const inspect = new FakeGuest('https://novelai.net/inspect')
    bridge.attach(generation)
    bridge.attach(inspect)

    await bridge.insert('inspect', [vaultFile('a.png')])

    expect(generation.page.record.events).toEqual([])
    expect(inspect.page.record.events.map((event) => event.type)).toEqual(['input', 'change'])
    const [filled] = inspect.page.record.input?.files ?? []
    expect(await bytesOf(filled)).toEqual([...PNG_BYTES])
  })

  it('refuses when the page is missing, gone, signed out, or has no input', async () => {
    const { bridge } = createBridge()
    await expect(bridge.insert('image', [vaultFile('a.png')])).rejects.toMatchObject({
      code: 'novelai_unavailable'
    })

    const login = new FakeGuest('https://novelai.net/login')
    bridge.attach(login)
    await expect(bridge.insert('image', [vaultFile('a.png')])).rejects.toMatchObject({
      code: 'novelai_unavailable'
    })

    const inspect = new FakeGuest('https://novelai.net/inspect', createPage(null))
    bridge.attach(inspect)
    await expect(bridge.insert('inspect', [vaultFile('a.png')])).rejects.toMatchObject({
      code: 'novelai_unavailable'
    })

    const generation = new FakeGuest('https://novelai.net/image')
    bridge.attach(generation)
    generation.destroy()
    await expect(bridge.insert('image', [vaultFile('a.png')])).rejects.toMatchObject({
      code: 'novelai_unavailable'
    })
  })
})

describe('NovelAI guest bridge: file choosers', () => {
  it('intercepts choosers through the debugger, and tolerates DevTools owning it', async () => {
    const { bridge } = createBridge()
    const guest = new FakeGuest('https://novelai.net/image')
    bridge.attach(guest)
    await settle()
    expect(guest.debugger.sent('Page.setInterceptFileChooserDialog')).toEqual([{ enabled: true }])

    const owned = new FakeGuest('https://novelai.net/image')
    owned.debugger.refuseAttach = true
    expect(() => bridge.attach(owned)).not.toThrow()
    await settle()
    expect(owned.debugger.commands).toEqual([])
  })

  it('offers the vault picker, then fills the input with one pick for a single chooser', async () => {
    const { bridge, choosers } = createBridge()
    const guest = new FakeGuest('https://novelai.net/image')
    bridge.attach(guest)
    await settle()

    guest.debugger.openChooser('selectSingle')
    await settle()
    expect(choosers).toEqual([{ id: expect.any(String), multiple: false }])

    const loadFiles = vi.fn(async (ids: string[]) => ids.map((id) => vaultFile(`${id}.png`)))
    await bridge.resolveFileChooser(
      choosers[0].id,
      { kind: 'vault', imageIds: ['one', 'two'] },
      loadFiles
    )

    expect(loadFiles).toHaveBeenCalledWith(['one'])
    expect(guest.page.record.input?.files?.map((file) => file.name)).toEqual(['one.png'])
    expect(guest.page.record.events.map((event) => event.type)).toEqual(['input', 'change'])
    expect(guest.debugger.sent('Runtime.releaseObject').length).toBeGreaterThan(0)
  })

  it('goes straight to the system dialog for inputs that do not take PNGs', async () => {
    const { bridge, choosers, chooseSystemFiles } = createBridge(['/models/pose.glb'])
    const guest = new FakeGuest('https://novelai.net/image', createPage({ accept: '.glb,.zip' }))
    bridge.attach(guest)
    await settle()

    guest.debugger.openChooser('selectMultiple')
    await settle()

    expect(choosers).toEqual([])
    expect(chooseSystemFiles).toHaveBeenCalledWith(true)
    expect(guest.debugger.sent('DOM.setFileInputFiles')).toEqual([
      { files: ['/models/pose.glb'], backendNodeId: 7 }
    ])
  })

  it('falls back to the system dialog on request, and cancels when that is dismissed', async () => {
    const { bridge, choosers, chooseSystemFiles } = createBridge([])
    const guest = new FakeGuest('https://novelai.net/inspect')
    bridge.attach(guest)
    await settle()

    guest.debugger.openChooser()
    await settle()
    await bridge.resolveFileChooser(choosers[0].id, { kind: 'system' }, vi.fn())

    expect(chooseSystemFiles).toHaveBeenCalledWith(false)
    expect(guest.debugger.sent('DOM.setFileInputFiles')).toEqual([])
    expect(guest.page.record.events.map((event) => event.type)).toEqual(['cancel'])
  })

  it('ignores answers to superseded or already answered choosers', async () => {
    const { bridge, choosers } = createBridge()
    const guest = new FakeGuest('https://novelai.net/image')
    bridge.attach(guest)
    await settle()
    const loadFiles = vi.fn(async (ids: string[]) => ids.map((id) => vaultFile(`${id}.png`)))

    guest.debugger.openChooser()
    await settle()
    guest.debugger.openChooser()
    await settle()
    await bridge.resolveFileChooser(choosers[0].id, { kind: 'vault', imageIds: ['a'] }, loadFiles)
    expect(loadFiles).not.toHaveBeenCalled()

    await bridge.resolveFileChooser(choosers[1].id, { kind: 'cancel' }, loadFiles)
    await bridge.resolveFileChooser(choosers[1].id, { kind: 'vault', imageIds: ['a'] }, loadFiles)
    expect(loadFiles).not.toHaveBeenCalled()
    expect(guest.page.record.events.map((event) => event.type)).toEqual(['cancel'])
  })

  it('drops a pending chooser when its guest goes away', async () => {
    const { bridge, choosers } = createBridge()
    const guest = new FakeGuest('https://novelai.net/image')
    bridge.attach(guest)
    await settle()
    guest.debugger.openChooser()
    await settle()
    guest.destroy()

    const loadFiles = vi.fn(async () => [])
    await bridge.resolveFileChooser(choosers[0].id, { kind: 'vault', imageIds: ['a'] }, loadFiles)
    expect(loadFiles).not.toHaveBeenCalled()
  })

  it('treats PNG-accepting and unrestricted inputs as vault-capable', () => {
    expect(acceptsVaultImages('')).toBe(true)
    expect(acceptsVaultImages('image/*')).toBe(true)
    expect(acceptsVaultImages('image/png, image/jpeg, image/webp')).toBe(true)
    expect(acceptsVaultImages('.glb,.gltf,.png')).toBe(true)
    expect(acceptsVaultImages('.glb,.zip')).toBe(false)
    expect(acceptsVaultImages('image/jpeg')).toBe(false)
  })
})

describe('NovelAI controller: images for the page', () => {
  const session = {
    id: 'session-1',
    vaultPath: '/vaults/test.naivl',
    lockMode: 'open' as const,
    openedAt: '2026-10-01T00:00:00.000Z'
  }

  interface ControllerFixture {
    controller: NovelAiController
    loadFullImage: Mock<NovelAiVaultPort['loadFullImage']>
    guest: FakeGuest
  }

  function createController(): ControllerFixture {
    const controller = new NovelAiController({
      config: new NovelAiConfigStore(join(tmpdir(), `naivault-missing-${Date.now()}.json`)),
      tempRoot: tmpdir(),
      emit: () => undefined,
      emitFileChooser: () => undefined,
      chooseSystemFiles: async () => []
    })
    const loadFullImage = vi.fn<NovelAiVaultPort['loadFullImage']>(async (request) => ({
      imageId: request.imageId,
      mimeType: 'image/png',
      data: PNG_BYTES
    }))
    controller.bindVault({
      getSession: () => session,
      getOpenSession: (sessionId) => (sessionId === session.id ? session : null),
      loadThumbnailPage: vi.fn(),
      insertImage: vi.fn(),
      assignCategory: vi.fn(),
      loadFullImage
    })
    const guest = new FakeGuest('https://novelai.net/image')
    controller.attachGuest(guest)
    return { controller, loadFullImage, guest }
  }

  it('keeps the chosen capture vault until it closes, then follows the active vault', () => {
    const { controller } = createController()
    expect(controller.getCaptureVault()).toEqual({ sessionId: null })
    expect(controller.setCaptureVault(session)).toEqual({ sessionId: 'session-1' })
    expect(controller.setCaptureVault({ ...session, id: 'closed' })).toEqual({ sessionId: null })
    expect(controller.setCaptureVault(null)).toEqual({ sessionId: null })
  })

  it('sends full images with their NovelAI metadata re-attached, once each', async () => {
    const { controller, loadFullImage, guest } = createController()

    const result = await controller.insertImages(session, 'image', ['a', 'b', 'a'])

    expect(result).toEqual({ inserted: 2 })
    expect(loadFullImage.mock.calls.map(([request]) => request)).toEqual([
      { sessionId: 'session-1', imageId: 'a', includeMetadata: true },
      { sessionId: 'session-1', imageId: 'b', includeMetadata: true }
    ])
    expect(guest.page.record.events[0].files.map((file) => file.name)).toEqual(['a.png', 'b.png'])
  })

  it('sends one image to inspect, and refuses oversized batches before reading any', async () => {
    const { controller, loadFullImage } = createController()
    controller.attachGuest(new FakeGuest('https://novelai.net/inspect'))

    await expect(controller.insertImages(session, 'inspect', ['a', 'b'])).resolves.toEqual({
      inserted: 1
    })
    loadFullImage.mockClear()

    const tooMany = Array.from({ length: GUEST_FILE_LIMITS.maxFiles + 1 }, (_, i) => `id-${i}`)
    await expect(controller.insertImages(session, 'image', tooMany)).rejects.toMatchObject({
      code: 'novelai_too_large'
    })
    expect(loadFullImage).not.toHaveBeenCalled()
  })
})
