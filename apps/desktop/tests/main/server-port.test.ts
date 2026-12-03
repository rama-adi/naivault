import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createFileServerPortStore } from '../../src/main/naivault/server-port'

const dirs: string[] = []

afterEach(async () => {
  for (const dir of dirs.splice(0)) await rm(dir, { recursive: true, force: true })
})

async function portFile(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-port-'))
  dirs.push(dir)
  return join(dir, 'nested', 'server-port.json')
}

describe('server port memory', () => {
  it('remembers the port the server got, for the next launch', async () => {
    const file = await portFile()
    const first = createFileServerPortStore(file)
    expect(first.get()).toBeUndefined()

    first.set(49_523)
    expect(first.get()).toBe(49_523)
    await vi.waitFor(async () =>
      expect(JSON.parse(await readFile(file, 'utf8'))).toEqual({ port: 49_523 })
    )
    expect(createFileServerPortStore(file).get()).toBe(49_523)
  })

  it('reads a missing, corrupt or out-of-range file as no port, and ignores bad ports', async () => {
    const file = await portFile()
    expect(createFileServerPortStore(file).get()).toBeUndefined()
    await mkdir(dirname(file), { recursive: true })
    for (const contents of ['{"port": 70000}', '{"port": "49523"}', 'not json']) {
      await writeFile(file, contents)
      expect(createFileServerPortStore(file).get()).toBeUndefined()
    }
    const store = createFileServerPortStore(file)
    store.set(0)
    store.set(1.5)
    expect(store.get()).toBeUndefined()
  })
})
