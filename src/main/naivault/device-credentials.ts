import { randomUUID } from 'node:crypto'
import { mkdir, readFile, rename, rm, writeFile } from 'node:fs/promises'
import { dirname } from 'node:path'

/**
 * What a pairing vault issued this device: the id it knows the device by and
 * the 32-byte key that stands in for the pairing code on every later login.
 */
export interface DeviceCredential {
  deviceId: string
  deviceKey: Uint8Array
}

/** Device credentials by the vault id a server reports in `/v1/info`. */
export interface DeviceCredentialStore {
  get(vaultId: string): Promise<DeviceCredential | undefined>
  set(vaultId: string, credential: DeviceCredential): Promise<void>
  delete(vaultId: string): Promise<void>
}

/** Matches Electron's safeStorage. */
export interface SecretCodec {
  isEncryptionAvailable(): boolean
  encryptString(plain: string): Buffer
  decryptString(encrypted: Buffer): string
}

/**
 * `remote-devices.json`: one entry per vault id, each the base64 of the
 * codec-encrypted JSON `{deviceId, deviceKey}`. Nothing about a device is
 * readable without the OS keychain behind the codec.
 */
interface CredentialFile {
  version: 1
  devices: Record<string, string>
}

/** The plaintext inside one encrypted entry. */
interface SealedCredential {
  deviceId: string
  /** Base64. */
  deviceKey: string
}

const DEVICE_KEY_BYTES = 32

/**
 * Keeps device credentials in `filePath`, encrypted with `codec`. When the
 * codec cannot encrypt (Linux without a keyring), credentials live in memory
 * for this run only: a device key never touches the disk in plaintext.
 * A missing or corrupt file reads as empty, and every operation runs in
 * order, so concurrent pairings never lose each other's writes.
 */
export function createFileDeviceCredentialStore(
  filePath: string,
  codec: SecretCodec
): DeviceCredentialStore {
  let entries: Record<string, string> | null = null
  const unencrypted = new Map<string, DeviceCredential>()
  let queue: Promise<unknown> = Promise.resolve()

  /** Runs `operation` after every earlier one settled, whatever their outcome. */
  const serialized = <T>(operation: () => Promise<T>): Promise<T> => {
    const result = queue.then(operation, operation)
    queue = result.catch(() => undefined)
    return result
  }

  const load = async (): Promise<Record<string, string>> => {
    entries ??= parseCredentialFile(await readFile(filePath, 'utf8').catch(() => ''))
    return entries
  }

  const persist = async (devices: Record<string, string>): Promise<void> => {
    const contents: CredentialFile = { version: 1, devices }
    await mkdir(dirname(filePath), { recursive: true })
    // Write then rename, so a crash mid-write leaves the old file intact.
    const temporary = `${filePath}.${randomUUID()}.tmp`
    try {
      await writeFile(temporary, JSON.stringify(contents), { mode: 0o600 })
      await rename(temporary, filePath)
    } catch (error) {
      await rm(temporary, { force: true }).catch(() => undefined)
      throw error
    }
  }

  return {
    get: (vaultId) =>
      serialized(async () => {
        const held = unencrypted.get(vaultId)
        if (held) return copyCredential(held)
        const sealed = (await load())[vaultId]
        return sealed === undefined ? undefined : openCredential(codec, sealed)
      }),
    set: (vaultId, credential) =>
      serialized(async () => {
        if (!codec.isEncryptionAvailable()) {
          unencrypted.set(vaultId, copyCredential(credential))
          return
        }
        unencrypted.delete(vaultId)
        const devices = { ...(await load()), [vaultId]: sealCredential(codec, credential) }
        await persist(devices)
        entries = devices
      }),
    delete: (vaultId) =>
      serialized(async () => {
        unencrypted.delete(vaultId)
        const current = await load()
        if (!(vaultId in current)) return
        const devices = { ...current }
        delete devices[vaultId]
        await persist(devices)
        entries = devices
      })
  }
}

/** For tests and for hosts without a place to keep credentials across runs. */
export function createMemoryDeviceCredentialStore(): DeviceCredentialStore {
  const credentials = new Map<string, DeviceCredential>()
  return {
    async get(vaultId) {
      const credential = credentials.get(vaultId)
      return credential ? copyCredential(credential) : undefined
    },
    async set(vaultId, credential) {
      credentials.set(vaultId, copyCredential(credential))
    },
    async delete(vaultId) {
      credentials.delete(vaultId)
    }
  }
}

/** Copies, so a caller zeroing or reusing its buffer cannot change a stored key. */
function copyCredential(credential: DeviceCredential): DeviceCredential {
  return { deviceId: credential.deviceId, deviceKey: new Uint8Array(credential.deviceKey) }
}

function sealCredential(codec: SecretCodec, credential: DeviceCredential): string {
  const plain: SealedCredential = {
    deviceId: credential.deviceId,
    deviceKey: Buffer.from(credential.deviceKey).toString('base64')
  }
  return codec.encryptString(JSON.stringify(plain)).toString('base64')
}

/** An entry this codec cannot open (another OS user, a reset keychain) reads as absent. */
function openCredential(codec: SecretCodec, sealed: string): DeviceCredential | undefined {
  try {
    if (!codec.isEncryptionAvailable()) return undefined
    // SAFETY: JSON.parse yields unknown data; every field is checked below.
    const plain = JSON.parse(codec.decryptString(Buffer.from(sealed, 'base64'))) as Partial<
      Record<keyof SealedCredential, unknown>
    > | null
    if (typeof plain?.deviceId !== 'string' || typeof plain.deviceKey !== 'string') return undefined
    const deviceKey = new Uint8Array(Buffer.from(plain.deviceKey, 'base64'))
    if (!plain.deviceId || deviceKey.byteLength !== DEVICE_KEY_BYTES) return undefined
    return { deviceId: plain.deviceId, deviceKey }
  } catch {
    return undefined
  }
}

/** Keeps only well-formed entries; anything unreadable starts the file over. */
function parseCredentialFile(text: string): Record<string, string> {
  try {
    // SAFETY: JSON.parse yields unknown data; the shape is checked below.
    const parsed = JSON.parse(text) as Partial<CredentialFile> | null
    const devices: Record<string, string> = {}
    if (parsed?.version !== 1 || !(parsed.devices instanceof Object)) return devices
    for (const [vaultId, sealed] of Object.entries(parsed.devices)) {
      if (typeof sealed === 'string') devices[vaultId] = sealed
    }
    return devices
  } catch {
    return {}
  }
}
