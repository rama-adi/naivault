import { mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { NativeVaultBackend } from '../../src/main/naivault/backend'
import { NativeStoreWorkerClient } from '../../src/main/naivault/backend/native-store-worker-client'
import { NaiVaultSessionService } from '../../src/main/naivault/session'
import type { VaultSession } from '../../src/shared'

const tempDirs: string[] = []

async function tempVaultPath(name = 'vault'): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), 'naivault-recovery-'))
  tempDirs.push(dir)
  return join(dir, `${name}.naivl`)
}

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()
    if (dir) await rm(dir, { recursive: true, force: true })
  }
})

/** A backend whose worker clients the test can reach, via the production DI seam. */
interface BackendWithWorkers {
  backend: NativeVaultBackend
  workers: NativeStoreWorkerClient[]
}

function backendWithWorkerHandle(): BackendWithWorkers {
  const workers: NativeStoreWorkerClient[] = []
  const backend = new NativeVaultBackend({
    createWorkerClient: (onFailure) => {
      const worker = new NativeStoreWorkerClient(onFailure)
      workers.push(worker)
      return worker
    }
  })
  return { backend, workers }
}

async function insertImages(
  backend: NativeVaultBackend,
  session: VaultSession,
  count: number
): Promise<void> {
  for (let index = 0; index < count; index += 1) {
    await backend.insertImage({
      sessionId: session.id,
      imageId: `image-${index}`,
      metadataCommentJson: JSON.stringify({ prompt: `scene ${index}` }),
      imageType: 'image/png',
      image: new Uint8Array([index, 1, 2]),
      thumbnail: new Uint8Array([index]),
      createdAt: 100 + index
    })
  }
}

describe('native store worker crash recovery', () => {
  it('rejects in-flight RPCs, reports closed_session afterwards, and reopens on a fresh worker', async () => {
    const vaultPath = await tempVaultPath()
    const { backend, workers } = backendWithWorkerHandle()
    const session = await backend.createVault({ vaultPath, lockMode: 'password', password: 'pw' })
    await insertImages(backend, session, 5)

    const inFlight = backend.addCategory({ sessionId: session.id, title: 'lost in the crash' })
    await workers[0]?.terminate()
    await expect(inFlight).rejects.toMatchObject({ code: 'native_failure' })

    // The session is gone, and the user is told so in actionable terms rather
    // than being shown a generic engine failure.
    await expect(
      backend.deleteImage({ sessionId: session.id, imageId: 'image-0' })
    ).rejects.toMatchObject({ code: 'closed_session' })
    await expect(
      backend.loadThumbnailPage({ sessionId: session.id, limit: 10 })
    ).rejects.toMatchObject({ code: 'closed_session' })

    await expect(backend.closeVault(session)).resolves.toBeUndefined()
    const reopened = await backend.openVault({ vaultPath, password: 'pw' })
    expect(workers).toHaveLength(2)
    await expect(
      backend.loadThumbnailPage({ sessionId: reopened.id, limit: 10 })
    ).resolves.toMatchObject({ total: 5 })
    await expect(backend.loadCategories(reopened.id)).resolves.toEqual([])
    await backend.closeVault(reopened)
  })

  it('keeps many concurrent RPCs matched to their callers', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })

    const titles = Array.from({ length: 40 }, (_, index) => `category-${index}`)
    const created = await Promise.all(
      titles.map((title) => backend.addCategory({ sessionId: session.id, title }))
    )
    const ids = created.map((response) => response.categoryId)
    expect(new Set(ids).size).toBe(titles.length)

    const stored = await backend.loadCategories(session.id)
    const titleById = new Map(stored.map((category) => [category.id, category.title]))
    expect(ids.map((id) => titleById.get(id))).toEqual(titles)
    await backend.closeVault(session)
  })

  it('reports closed_session, not an engine failure, for reads after close', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    const session = await backend.createVault({ vaultPath, lockMode: 'open' })
    await backend.closeVault(session)

    await expect(backend.loadCategories(session.id)).rejects.toMatchObject({
      code: 'closed_session',
      message: 'This vault session has ended. Reopen the vault and try again.'
    })
  })
})

describe('session lifecycle ordering', () => {
  it('serializes overlapping opens so the reported session is the one being served', async () => {
    const slowPath = await tempVaultPath('slow-password')
    const fastPath = await tempVaultPath('fast-open')
    const backend = new NativeVaultBackend()
    const seeded = await backend.createVault({
      vaultPath: slowPath,
      lockMode: 'password',
      password: 'pw'
    })
    await insertImages(backend, seeded, 3)
    await backend.closeVault(seeded)
    await backend.closeVault(await backend.createVault({ vaultPath: fastPath, lockMode: 'open' }))

    const service = new NaiVaultSessionService(backend)
    // The password KDF makes the first open slow, so without ordering the
    // second open's worker calls interleave with the first's.
    const [slow, fast] = await Promise.all([
      service.openVault({ vaultPath: slowPath, password: 'pw' }),
      service.openVault({ vaultPath: fastPath })
    ])
    expect(slow.vaultPath).toBe(slowPath)
    expect(fast.vaultPath).toBe(fastPath)

    const active = service.getSession()
    expect(active?.vaultPath).toBe(fastPath)
    if (!active) throw new Error('Expected an active session')
    await expect(
      service.loadThumbnailPage({ sessionId: active.id, limit: 10 })
    ).resolves.toMatchObject({
      total: 0
    })
    await expect(
      service.addCategory({ sessionId: active.id, title: 'lands in the fast vault' })
    ).resolves.toMatchObject({ categoryId: expect.any(String) })
    await service.closeVault()

    const check = await backend.openVault({ vaultPath: fastPath })
    await expect(backend.loadCategories(check.id)).resolves.toHaveLength(1)
    await backend.closeVault(check)
  })

  it('a close queued behind an open closes the vault that open produced', async () => {
    const vaultPath = await tempVaultPath()
    const backend = new NativeVaultBackend()
    await backend.closeVault(await backend.createVault({ vaultPath, lockMode: 'open' }))
    const service = new NaiVaultSessionService(backend)

    const open = service.openVault({ vaultPath })
    const close = service.closeVault()
    await expect(open).resolves.toMatchObject({ vaultPath })
    await expect(close).resolves.toEqual({ closed: true })
    expect(service.getSession()).toBeNull()
  })
})
