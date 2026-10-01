import { mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import {
  createFileDeviceCredentialStore,
  createMemoryDeviceCredentialStore,
  type SecretCodec
} from '../../src/main/naivault/device-credentials'

const tempDirs: string[] = []

async function credentialsPath(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-devices-'))
  tempDirs.push(dir)
  return join(dir, 'remote-devices.json')
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) await rm(dir, { recursive: true, force: true })
  }
})

/** Stands in for safeStorage: reversible, but nothing it writes reads as the input. */
function fakeCodec(available = true): SecretCodec & { calls: number } {
  const codec = {
    calls: 0,
    isEncryptionAvailable: () => available,
    encryptString(plain: string): Buffer {
      codec.calls += 1
      return Buffer.from(`sealed:${Buffer.from(plain).toString('hex')}`)
    },
    decryptString(encrypted: Buffer): string {
      const text = encrypted.toString()
      if (!text.startsWith('sealed:')) throw new Error('not sealed by this codec')
      return Buffer.from(text.slice('sealed:'.length), 'hex').toString()
    }
  }
  return codec
}

const key = (fill: number): Uint8Array => new Uint8Array(32).fill(fill)

describe('file device credential store', () => {
  it('round-trips credentials through the codec and keeps them across instances', async () => {
    const path = await credentialsPath()
    const store = createFileDeviceCredentialStore(path, fakeCodec())

    await store.set('vault-a', { deviceId: 'device-1', deviceKey: key(7) })
    await store.set('vault-b', { deviceId: 'device-2', deviceKey: key(9) })

    const reopened = createFileDeviceCredentialStore(path, fakeCodec())
    await expect(reopened.get('vault-a')).resolves.toEqual({
      deviceId: 'device-1',
      deviceKey: key(7)
    })
    await expect(reopened.get('vault-b')).resolves.toEqual({
      deviceId: 'device-2',
      deviceKey: key(9)
    })
    await expect(reopened.get('vault-c')).resolves.toBeUndefined()
  })

  it('never writes a device id or key in plaintext', async () => {
    const path = await credentialsPath()
    const store = createFileDeviceCredentialStore(path, fakeCodec())
    const deviceKey = key(0xab)

    await store.set('vault-a', { deviceId: 'visible-device-id', deviceKey })

    const file = await readFile(path, 'utf8')
    expect(file).toContain('vault-a')
    expect(file).not.toContain('visible-device-id')
    expect(file).not.toContain(Buffer.from(deviceKey).toString('base64'))
    expect(file).not.toContain(Buffer.from(deviceKey).toString('hex'))
  })

  it('keeps credentials in memory only when encryption is unavailable', async () => {
    const path = await credentialsPath()
    const store = createFileDeviceCredentialStore(path, fakeCodec(false))

    await store.set('vault-a', { deviceId: 'device-1', deviceKey: key(1) })

    await expect(store.get('vault-a')).resolves.toEqual({ deviceId: 'device-1', deviceKey: key(1) })
    await expect(readdir(join(path, '..'))).resolves.toEqual([])
    await store.delete('vault-a')
    await expect(store.get('vault-a')).resolves.toBeUndefined()
  })

  it('deletes one vault and leaves the others', async () => {
    const path = await credentialsPath()
    const store = createFileDeviceCredentialStore(path, fakeCodec())
    await store.set('vault-a', { deviceId: 'device-1', deviceKey: key(1) })
    await store.set('vault-b', { deviceId: 'device-2', deviceKey: key(2) })

    await store.delete('vault-a')
    await store.delete('never-stored')

    const reopened = createFileDeviceCredentialStore(path, fakeCodec())
    await expect(reopened.get('vault-a')).resolves.toBeUndefined()
    await expect(reopened.get('vault-b')).resolves.toMatchObject({ deviceId: 'device-2' })
  })

  it('treats a missing or corrupt file as empty and replaces it on the next write', async () => {
    const path = await credentialsPath()
    await expect(createFileDeviceCredentialStore(path, fakeCodec()).get('x')).resolves.toBe(
      undefined
    )

    await writeFile(path, '{ not json')
    const store = createFileDeviceCredentialStore(path, fakeCodec())
    await expect(store.get('vault-a')).resolves.toBeUndefined()
    await store.set('vault-a', { deviceId: 'device-1', deviceKey: key(3) })

    expect(JSON.parse(await readFile(path, 'utf8'))).toMatchObject({ version: 1 })
    await expect(
      createFileDeviceCredentialStore(path, fakeCodec()).get('vault-a')
    ).resolves.toMatchObject({ deviceId: 'device-1' })
  })

  it('reads an entry it cannot decrypt, or a malformed one, as absent', async () => {
    const path = await credentialsPath()
    await writeFile(
      path,
      JSON.stringify({
        version: 1,
        devices: {
          foreign: Buffer.from('another keychain').toString('base64'),
          short: fakeCodec()
            .encryptString(JSON.stringify({ deviceId: 'd', deviceKey: 'AAAA' }))
            .toString('base64'),
          wrongType: 42
        }
      })
    )
    const store = createFileDeviceCredentialStore(path, fakeCodec())

    await expect(store.get('foreign')).resolves.toBeUndefined()
    await expect(store.get('short')).resolves.toBeUndefined()
    await expect(store.get('wrongType')).resolves.toBeUndefined()
  })

  it('serializes concurrent writes so none is lost, and leaves no temp files', async () => {
    const path = await credentialsPath()
    const store = createFileDeviceCredentialStore(path, fakeCodec())

    await Promise.all(
      Array.from({ length: 20 }, (_, index) =>
        store.set(`vault-${index}`, { deviceId: `device-${index}`, deviceKey: key(index) })
      )
    )

    const reopened = createFileDeviceCredentialStore(path, fakeCodec())
    for (let index = 0; index < 20; index += 1) {
      await expect(reopened.get(`vault-${index}`)).resolves.toEqual({
        deviceId: `device-${index}`,
        deviceKey: key(index)
      })
    }
    await expect(readdir(join(path, '..'))).resolves.toEqual(['remote-devices.json'])
  })

  it('stores a copy, so a caller reusing its key buffer changes nothing', async () => {
    const store = createFileDeviceCredentialStore(await credentialsPath(), fakeCodec())
    const deviceKey = key(5)
    await store.set('vault-a', { deviceId: 'device-1', deviceKey })
    deviceKey.fill(0)

    await expect(store.get('vault-a')).resolves.toMatchObject({ deviceKey: key(5) })
  })
})

describe('memory device credential store', () => {
  it('sets, gets copies and deletes', async () => {
    const store = createMemoryDeviceCredentialStore()
    const deviceKey = key(4)
    await store.set('vault-a', { deviceId: 'device-1', deviceKey })
    deviceKey.fill(0)

    const stored = await store.get('vault-a')
    expect(stored).toEqual({ deviceId: 'device-1', deviceKey: key(4) })
    stored?.deviceKey.fill(0)
    await expect(store.get('vault-a')).resolves.toMatchObject({ deviceKey: key(4) })
    await store.delete('vault-a')
    await expect(store.get('vault-a')).resolves.toBeUndefined()
  })
})
