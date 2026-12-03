import { readFileSync } from 'node:fs'
import { mkdir, writeFile } from 'node:fs/promises'
import { dirname } from 'node:path'

/**
 * The port the app served its vaults on last time. Every vault the app hosts
 * shares one port, so keeping it across launches keeps addresses typed into
 * other devices (and their recent lists) working.
 */
export interface ServerPortStore {
  get(): number | undefined
  /** Remembers the port the server got, best effort. */
  set(port: number): void
}

/** `server-port.json`: `{ "port": 49523 }`. A missing or corrupt file reads as no port. */
export function createFileServerPortStore(filePath: string): ServerPortStore {
  let port: number | undefined
  let loaded = false
  let queue: Promise<unknown> = Promise.resolve()

  const load = (): number | undefined => {
    if (loaded) return port
    loaded = true
    try {
      const parsed: unknown = JSON.parse(readFileSync(filePath, 'utf8'))
      const value = parsed instanceof Object && 'port' in parsed ? parsed.port : undefined
      port = isPort(value) ? value : undefined
    } catch {
      port = undefined
    }
    return port
  }

  return {
    get: load,
    set(next) {
      if (!isPort(next) || load() === next) return
      port = next
      // In order, so the last port served is the one that sticks.
      queue = queue
        .then(async () => {
          await mkdir(dirname(filePath), { recursive: true })
          await writeFile(filePath, JSON.stringify({ port: next }))
        })
        .catch(() => undefined)
    }
  }
}

export function createMemoryServerPortStore(): ServerPortStore {
  let port: number | undefined
  return {
    get: () => port,
    set(next) {
      if (isPort(next)) port = next
    }
  }
}

function isPort(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 && value < 65_536
}
