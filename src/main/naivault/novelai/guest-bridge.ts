import { randomUUID } from 'node:crypto'
import { Buffer } from 'node:buffer'
import { createNaiVaultError } from '../../../shared/errors'
import {
  type NovelAiFileChooser,
  type NovelAiFileChooserChoice,
  type NovelAiPage
} from '../../../shared/types'
import { novelAiPageForUrl } from './navigation-policy'

/** A vault image handed to the page, original bytes (and NovelAI metadata) intact. */
export interface GuestFile {
  name: string
  type: string
  data: Uint8Array
}

/** Parameter values sent with a DevTools protocol command. */
export type CdpValue = string | number | boolean | CdpValue[] | { [key: string]: CdpValue }

/** The fields the bridge reads from DevTools protocol replies and events. */
export interface CdpPayload {
  backendNodeId?: number
  mode?: string
  object?: { objectId?: string }
  result?: { value?: string | number | boolean | null }
}

/** Electron passes its Event to debugger listeners; the bridge never reads it. */
export interface GuestEvent {
  preventDefault(): void
}

/** The part of Electron's `webContents.debugger` the bridge drives; tests pass a fake. */
export interface GuestDebuggerPort {
  attach(protocolVersion?: string): void
  isAttached(): boolean
  sendCommand(method: string, commandParams?: { [key: string]: CdpValue }): Promise<CdpPayload>
  on(
    event: 'message',
    listener: (event: GuestEvent, method: string, params: CdpPayload) => void
  ): this
}

/** The part of the NovelAI guest WebContents the bridge drives; tests pass a fake. */
export interface NovelAiGuestPort {
  readonly debugger: GuestDebuggerPort
  getURL(): string
  isDestroyed(): boolean
  executeJavaScriptInIsolatedWorld(
    worldId: number,
    scripts: { code: string }[],
    userGesture?: boolean
  ): Promise<boolean>
  once(event: 'destroyed', listener: () => void): this
}

export interface NovelAiGuestBridgeOptions {
  /** Asks the vault app to show its image picker for a chooser the page opened. */
  emitFileChooser: (chooser: NovelAiFileChooser) => void
  /** The operating system's open dialog; resolves to the chosen paths (none if cancelled). */
  chooseSystemFiles: (multiple: boolean) => Promise<string[]>
}

interface PendingChooser {
  id: string
  guest: NovelAiGuestPort
  backendNodeId: number
  multiple: boolean
}

/** Our own JS world in the guest, so page scripts cannot see or tamper with the insert code. */
const PASTE_WORLD_ID = 1_107

/**
 * Runs in the page. Rebuilds the files from base64 into a DataTransfer, the object both
 * a paste event and a file input carry.
 */
const BUILD_TRANSFER = `(files) => {
  const transfer = new DataTransfer()
  for (const file of files) {
    const binary = atob(file.data)
    const bytes = new Uint8Array(binary.length)
    for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index)
    transfer.items.add(new File([bytes], file.name, { type: file.type }))
  }
  return transfer
}`

/**
 * The vault app's side of the embedded NovelAI page: pastes vault images into it, and
 * answers the page's file choosers with the vault's image picker before the system
 * dialog. The page is untrusted, so it only ever receives the images the user picked.
 */
export class NovelAiGuestBridge {
  private readonly guests = new Set<NovelAiGuestPort>()
  private pending: PendingChooser | null = null

  constructor(private readonly options: NovelAiGuestBridgeOptions) {}

  /** Called for every NovelAI guest (one per embedded page, plus crash remounts). */
  attach(guest: NovelAiGuestPort): void {
    this.guests.add(guest)
    guest.once('destroyed', () => {
      this.guests.delete(guest)
      if (this.pending?.guest === guest) this.pending = null
    })
    void this.interceptFileChoosers(guest)
  }

  /**
   * Image generation receives the files as a paste, exactly what its own paste handler
   * reads (it then asks how to use them). Inspect has no paste handler, so the files go
   * into its image input as if picked there.
   */
  async insert(page: NovelAiPage, files: GuestFile[]): Promise<void> {
    const guest = [...this.guests].find(
      (candidate) => !candidate.isDestroyed() && novelAiPageForUrl(candidate.getURL()) === page
    )
    if (!guest) throw createNaiVaultError('novelai_unavailable')
    const transfer = `(${BUILD_TRANSFER})(${JSON.stringify(encodeFiles(files))})`
    const code =
      page === 'image'
        ? `(() => {
            const event = new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: ${transfer} })
            ;(document.body ?? document.documentElement).dispatchEvent(event)
            return true
          })()`
        : `(() => {
            const input =
              document.querySelector('input[type="file"][accept*="image"]') ??
              document.querySelector('input[type="file"]')
            if (!input) return false
            input.files = ${transfer}.files
            input.dispatchEvent(new Event('input', { bubbles: true }))
            input.dispatchEvent(new Event('change', { bubbles: true }))
            return true
          })()`
    const delivered = await guest.executeJavaScriptInIsolatedWorld(PASTE_WORLD_ID, [{ code }], true)
    if (!delivered) throw createNaiVaultError('novelai_unavailable')
  }

  /**
   * Answers the chooser the page opened. A stale id (superseded by a newer chooser, or the
   * guest is gone) is ignored: the page has moved on.
   */
  async resolveFileChooser(
    chooserId: string,
    choice: NovelAiFileChooserChoice,
    loadFiles: (imageIds: string[]) => Promise<GuestFile[]>
  ): Promise<void> {
    const pending = this.pending
    if (!pending || pending.id !== chooserId) return
    this.pending = null
    if (pending.guest.isDestroyed()) return

    if (choice.kind === 'system') {
      await this.fillFromSystem(pending)
      return
    }
    if (choice.kind === 'cancel' || choice.imageIds.length === 0) {
      await callOnInput(
        pending,
        `function () { this.dispatchEvent(new Event('cancel', { bubbles: true })) }`
      )
      return
    }
    const files = await loadFiles(pending.multiple ? choice.imageIds : choice.imageIds.slice(0, 1))
    // Set like a user pick: the input holds the files and fires input + change.
    await callOnInput(
      pending,
      `function (files) {
        this.files = (${BUILD_TRANSFER})(files).files
        this.dispatchEvent(new Event('input', { bubbles: true }))
        this.dispatchEvent(new Event('change', { bubbles: true }))
      }`,
      [{ value: encodeFiles(files) }]
    )
  }

  /**
   * Chromium then emits Page.fileChooserOpened instead of showing its dialog. If another
   * debugger already owns the guest (DevTools), choosers simply stay native.
   */
  private async interceptFileChoosers(guest: NovelAiGuestPort): Promise<void> {
    const debug = guest.debugger
    try {
      if (!debug.isAttached()) debug.attach('1.3')
      debug.on('message', (_event, method, params) => {
        if (method === 'Page.fileChooserOpened') void this.onFileChooser(guest, params)
      })
      await debug.sendCommand('Page.enable')
      await debug.sendCommand('Page.setInterceptFileChooserDialog', { enabled: true })
    } catch {
      // Interception is an enhancement; the native dialog still works without it.
    }
  }

  private async onFileChooser(guest: NovelAiGuestPort, params: CdpPayload): Promise<void> {
    // Only <input type="file"> choosers carry a node to fill.
    const backendNodeId = params.backendNodeId
    if (backendNodeId === undefined || guest.isDestroyed()) return
    const chooser: PendingChooser = {
      id: randomUUID(),
      guest,
      backendNodeId,
      multiple: params.mode === 'selectMultiple'
    }
    const accept = await callOnInput(
      chooser,
      "function () { return String(this.accept ?? '') }"
    ).catch(() => '')
    if (!acceptsVaultImages(`${accept ?? ''}`)) {
      // 3D models, archives and the like: the vault has nothing to offer.
      await this.fillFromSystem(chooser).catch(() => undefined)
      return
    }
    this.pending = chooser
    this.options.emitFileChooser({ id: chooser.id, multiple: chooser.multiple })
  }

  private async fillFromSystem(chooser: PendingChooser): Promise<void> {
    const paths = await this.options.chooseSystemFiles(chooser.multiple)
    if (chooser.guest.isDestroyed()) return
    if (paths.length === 0) {
      await callOnInput(
        chooser,
        `function () { this.dispatchEvent(new Event('cancel', { bubbles: true })) }`
      )
      return
    }
    await chooser.guest.debugger.sendCommand('DOM.setFileInputFiles', {
      files: chooser.multiple ? paths : paths.slice(0, 1),
      backendNodeId: chooser.backendNodeId
    })
  }
}

/** The page's file input accepts PNGs (the vault's images), or anything at all. */
export function acceptsVaultImages(accept: string): boolean {
  const tokens = accept
    .split(',')
    .map((token) => token.trim().toLowerCase())
    .filter(Boolean)
  if (tokens.length === 0) return true
  return tokens.some((token) => token === 'image/*' || token === 'image/png' || token === '.png')
}

function encodeFiles(files: GuestFile[]): { [key: string]: CdpValue }[] {
  return files.map((file) => ({
    name: file.name,
    type: file.type,
    data: Buffer.from(file.data.buffer, file.data.byteOffset, file.data.byteLength).toString(
      'base64'
    )
  }))
}

/** Calls a function with the chooser's <input> as `this`, returning its plain result. */
async function callOnInput(
  chooser: PendingChooser,
  functionDeclaration: string,
  args: { [key: string]: CdpValue }[] = []
): Promise<string | number | boolean | null | undefined> {
  const debug = chooser.guest.debugger
  const resolved = await debug.sendCommand('DOM.resolveNode', {
    backendNodeId: chooser.backendNodeId
  })
  const objectId = resolved.object?.objectId
  if (!objectId) return undefined
  try {
    const reply = await debug.sendCommand('Runtime.callFunctionOn', {
      objectId,
      functionDeclaration,
      arguments: args,
      returnByValue: true
    })
    return reply.result?.value
  } finally {
    void debug.sendCommand('Runtime.releaseObject', { objectId }).catch(() => undefined)
  }
}
