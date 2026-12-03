import { describe, expect, it, vi } from 'vitest'
import { BoundedFullImageSourceCache } from '../../src/renderer/src/routes/gallery/utils'
import type { FullImageSource } from '../../src/renderer/src/routes/gallery/types'

function source(imageId: string): FullImageSource {
  return { imageId, src: `naivault-image://full?imageId=${imageId}` }
}

interface Deferred<T> {
  promise: Promise<T>
  resolve: (value: T) => void
  reject: (error: Error) => void
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void
  let reject!: (error: Error) => void
  const promise = new Promise<T>((onResolve, onReject) => {
    resolve = onResolve
    reject = onReject
  })
  return { promise, resolve, reject }
}

async function flushMicrotasks(): Promise<void> {
  for (let index = 0; index < 10; index += 1) await Promise.resolve()
}

describe('full image source cache', () => {
  it('shares one in-flight load between callers and serves the cached result afterwards', async () => {
    const cache = new BoundedFullImageSourceCache(5)
    const pending = deferred<FullImageSource>()
    const loader = vi.fn(() => pending.promise)

    const first = cache.load('image-1', loader)
    const second = cache.load('image-1', loader)
    expect(loader).toHaveBeenCalledTimes(1)

    pending.resolve(source('image-1'))
    await expect(first).resolves.toEqual(source('image-1'))
    await expect(second).resolves.toEqual(source('image-1'))

    const unused = vi.fn(async () => source('unused'))
    await expect(cache.load('image-1', unused)).resolves.toEqual(source('image-1'))
    expect(unused).not.toHaveBeenCalled()
  })

  it('runs the selected image ahead of queued prefetches', async () => {
    const cache = new BoundedFullImageSourceCache(10)
    const active = deferred<FullImageSource>()
    const order: string[] = []
    const track = (imageId: string) => async () => {
      order.push(imageId)
      return source(imageId)
    }

    void cache.load(
      'active-prefetch',
      () => {
        order.push('active-prefetch')
        return active.promise
      },
      'prefetch'
    )
    const queued = cache.load('queued-prefetch', track('queued-prefetch'), 'prefetch')
    const selected = cache.load('selected', track('selected'), 'primary')
    expect(order).toEqual(['active-prefetch'])

    active.resolve(source('active-prefetch'))
    await selected
    await queued
    expect(order).toEqual(['active-prefetch', 'selected', 'queued-prefetch'])
  })

  it('recovers after a failed load instead of caching the failure', async () => {
    const cache = new BoundedFullImageSourceCache(5)
    const failing = vi.fn(async (): Promise<FullImageSource> => {
      throw new Error('decode failed')
    })
    await expect(cache.load('image-1', failing)).rejects.toThrow('decode failed')

    const retry = vi.fn(async () => source('image-1'))
    await expect(cache.load('image-1', retry)).resolves.toEqual(source('image-1'))
    expect(retry).toHaveBeenCalledTimes(1)
  })

  it('cancels queued loads on clear and keeps a stale in-flight result out of the cache', async () => {
    const cache = new BoundedFullImageSourceCache(5)
    const inFlight = deferred<FullImageSource>()
    const running = cache.load('running', () => inFlight.promise)
    const queued = cache.load('queued', async () => source('queued'))

    cache.clear()
    await expect(queued).rejects.toThrow('cancelled')
    inFlight.resolve(source('running'))
    await running
    await flushMicrotasks()

    const reload = vi.fn(async () => source('running-again'))
    await expect(cache.load('running', reload)).resolves.toEqual(source('running-again'))
    expect(reload).toHaveBeenCalledTimes(1)
  })

  it('evicts sources outside the active window and beyond the size bound', async () => {
    const cache = new BoundedFullImageSourceCache(2)
    for (const imageId of ['image-0', 'image-1', 'image-2']) {
      await cache.load(imageId, async () => source(imageId))
    }
    expect(cache.get('image-0')).toBeNull()

    cache.pruneExcept(new Set(['image-2']))
    expect(cache.get('image-1')).toBeNull()
    expect(cache.get('image-2')).toEqual(source('image-2'))
  })
})
