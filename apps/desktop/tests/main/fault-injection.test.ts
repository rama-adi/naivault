import { mkdtemp, rm } from 'node:fs/promises'
import { homedir, tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  createLiveDependencies,
  createMainDependencies,
  isE2eHarnessEnabled
} from '../../src/main/composition'
import { PlaceholderVaultBackend } from '../../src/main/naivault/backend'
import { FaultEngine } from '../../src/main/naivault/testing/fault-engine'
import { FaultInjectingVaultBackend } from '../../src/main/naivault/testing/fault-injecting-backend'
import { createNaiVaultError } from '../../src/shared/errors'
import type { VaultSession } from '../../src/shared'

const nativeFailure = (
  code: Parameters<typeof createNaiVaultError>[0],
  cause: string
): ReturnType<typeof createNaiVaultError> => createNaiVaultError(code, cause)

afterEach(() => {
  globalThis.__naivaultE2eHarness = undefined
})

describe('e2e harness guard', () => {
  const testEnv = { NODE_ENV: 'test', NAIVAULT_E2E_HARNESS: '1' }

  it.each([
    ['packaged build, even with every flag set', { isPackaged: true, env: testEnv }],
    ['missing opt-in flag', { isPackaged: false, env: { NODE_ENV: 'test' } }],
    ['development mode', { isPackaged: false, env: { ...testEnv, NODE_ENV: 'development' } }],
    ['production mode', { isPackaged: false, env: { ...testEnv, NODE_ENV: 'production' } }],
    [
      'flag set to a truthy non-"1" value',
      { isPackaged: false, env: { ...testEnv, NAIVAULT_E2E_HARNESS: 'true' } }
    ]
  ])('stays off for %s', async (_label, runtime) => {
    expect(isE2eHarnessEnabled(runtime)).toBe(false)
    const dependencies = await createMainDependencies(runtime)
    expect(dependencies.createLocalBackend()).not.toBeInstanceOf(FaultInjectingVaultBackend)
    expect(globalThis.__naivaultE2eHarness).toBeUndefined()
  })

  it('refuses to start without a sandbox, or with one outside the OS temp dir', async () => {
    await expect(createMainDependencies({ isPackaged: false, env: testEnv })).rejects.toThrow(
      'NAIVAULT_E2E_SANDBOX'
    )
    await expect(
      createMainDependencies({
        isPackaged: false,
        env: { ...testEnv, NAIVAULT_E2E_SANDBOX: homedir() }
      })
    ).rejects.toThrow('OS temp directory')
    expect(globalThis.__naivaultE2eHarness).toBeUndefined()
  })

  it('installs the control surface and fences vault paths into the sandbox', async () => {
    const sandbox = await mkdtemp(join(tmpdir(), 'naivault-harness-'))
    try {
      const dependencies = await createMainDependencies({
        isPackaged: false,
        env: { ...testEnv, NAIVAULT_E2E_SANDBOX: sandbox }
      })
      const backend = dependencies.createLocalBackend()
      expect(backend).toBeInstanceOf(FaultInjectingVaultBackend)
      // Every vault gets its own backend (and engine worker).
      expect(dependencies.createLocalBackend()).not.toBe(backend)
      expect(globalThis.__naivaultE2eHarness?.sandboxRoot).toBe(sandbox)

      await expect(
        backend.openVault({ vaultPath: join(homedir(), 'real.naivl') })
      ).rejects.toMatchObject({ code: 'invalid_vault' })
      await expect(
        backend.createVault({
          vaultPath: '~/Documents/naivault.naivl',
          lockMode: 'open'
        })
      ).rejects.toMatchObject({ code: 'invalid_vault' })
      expect(() =>
        globalThis.__naivaultE2eHarness?.queueDialog({ canceled: false, filePaths: ['/etc/hosts'] })
      ).toThrow()

      // Unscripted dialogs cancel instead of blocking on a real window.
      await expect(
        dependencies.nativeApis.dialog.showOpenDialog({ properties: ['openFile'] })
      ).resolves.toEqual({ canceled: true, filePaths: [] })
    } finally {
      await rm(sandbox, { recursive: true, force: true })
    }
  })

  it('production wiring uses the live backend', () => {
    const dependencies = createLiveDependencies()
    expect(dependencies.createLocalBackend()).not.toBeInstanceOf(FaultInjectingVaultBackend)
    expect(dependencies.createLocalBackend()).not.toBe(dependencies.createLocalBackend())
  })
})

describe('fault engine', () => {
  const session: VaultSession = {
    id: 'session-1',
    vaultPath: '/tmp/unused.naivl',
    lockMode: 'open',
    openedAt: '2026-01-01T00:00:00.000Z'
  }

  interface HarnessedBackend {
    engine: FaultEngine
    backend: FaultInjectingVaultBackend
    inner: PlaceholderVaultBackend
    crashWorker: ReturnType<typeof vi.fn>
  }

  function harnessedBackend(): HarnessedBackend {
    const crashWorker = vi.fn()
    const engine = new FaultEngine({ crashWorker })
    const inner = new PlaceholderVaultBackend()
    inner.loadCategories = vi.fn(async () => [{ id: 'c1', title: 'Real' }])
    inner.deleteImage = vi.fn(async () => ({ deleted: true }))
    return { engine, backend: new FaultInjectingVaultBackend(inner, engine), inner, crashWorker }
  }

  it('fails N matching calls, then lets the real call through', async () => {
    const { engine, backend } = harnessedBackend()
    engine.inject({
      target: 'backend.loadCategories',
      action: 'reject',
      code: 'wrong_password',
      times: 2
    })

    await expect(backend.loadCategories(session.id)).rejects.toMatchObject({
      code: 'wrong_password'
    })
    await expect(backend.loadCategories(session.id)).rejects.toMatchObject({
      code: 'wrong_password'
    })
    await expect(backend.loadCategories(session.id)).resolves.toEqual([{ id: 'c1', title: 'Real' }])
    expect(engine.calls('backend.loadCategories').map((call) => call.outcome)).toEqual([
      'error',
      'error',
      'ok'
    ])
  })

  it('skips the first calls and only matches requests with the given properties', async () => {
    const { engine, backend } = harnessedBackend()
    engine.inject({
      target: 'backend.deleteImage',
      action: 'reject',
      skip: 1,
      match: { imageId: 'fragile' }
    })

    await expect(
      backend.deleteImage({ sessionId: session.id, imageId: 'sturdy' })
    ).resolves.toEqual({
      deleted: true
    })
    await expect(
      backend.deleteImage({ sessionId: session.id, imageId: 'fragile' })
    ).resolves.toEqual({
      deleted: true
    })
    await expect(
      backend.deleteImage({ sessionId: session.id, imageId: 'fragile' })
    ).rejects.toMatchObject({ code: 'native_failure' })
  })

  it('parks hung calls until released, then performs them', async () => {
    const { engine, backend, inner } = harnessedBackend()
    const hang = engine.inject({ target: 'backend.delete*', action: 'hang' })

    let settled = false
    const pending = backend.deleteImage({ sessionId: session.id, imageId: 'a' }).finally(() => {
      settled = true
    })
    await vi.waitFor(() => expect(engine.parkedCalls()).toBe(1))
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(settled).toBe(false)
    expect(inner.deleteImage).not.toHaveBeenCalled()

    engine.release(hang)
    await expect(pending).resolves.toEqual({ deleted: true })
    expect(engine.parkedCalls()).toBe(0)
  })

  it('clear() drops every rule and releases every parked call', async () => {
    const { engine, backend } = harnessedBackend()
    engine.inject({ target: 'backend.loadCategories', action: 'hang' })
    engine.inject({ target: 'backend.deleteImage', action: 'reject' })
    const parked = backend.loadCategories(session.id)
    await vi.waitFor(() => expect(engine.parkedCalls()).toBe(1))

    engine.clear()
    await expect(parked).resolves.toHaveLength(1)
    await expect(backend.deleteImage({ sessionId: session.id, imageId: 'a' })).resolves.toEqual({
      deleted: true
    })
  })

  it('crash rules kill the worker before the real call is issued, in the same tick', async () => {
    const { engine, crashWorker } = harnessedBackend()
    engine.inject({ target: 'worker.openVault', action: 'crash', times: 1 })
    const order: string[] = []
    crashWorker.mockImplementation(() => order.push('crash'))

    await engine.run(
      'worker.openVault',
      undefined,
      async () => {
        order.push('call')
        return 'opened'
      },
      nativeFailure
    )
    expect(order).toEqual(['crash', 'call'])
  })

  it('performs unfaulted calls synchronously so wrapped RPCs keep their order', () => {
    const { engine } = harnessedBackend()
    const issued: number[] = []
    for (const index of [1, 2, 3]) {
      void engine.run(
        'worker.addCategory',
        undefined,
        async () => {
          issued.push(index)
        },
        nativeFailure
      )
    }
    expect(issued).toEqual([1, 2, 3])
  })

  it('keeps optional backend capabilities absent when the inner backend lacks them', () => {
    const { backend } = harnessedBackend()
    // The session service feature-detects these; a wrapper must not invent them.
    expect(backend.waitForChanges).toBeUndefined()
    expect(backend.startVaultServer).toBeUndefined()
  })
})
