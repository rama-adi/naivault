import { vi } from 'vitest'

/**
 * jsdom lacks the layout and media APIs the renderer touches. These stand-ins are inert:
 * observers never fire, media queries never match, images decode immediately.
 */
class ResizeObserverStub {
  observe(): void {
    // jsdom has no layout, so observed sizes never change.
  }
  unobserve(): void {
    // Nothing is tracked.
  }
  disconnect(): void {
    // Nothing is tracked.
  }
}

class IntersectionObserverStub {
  readonly root = null
  readonly rootMargin = ''
  readonly thresholds: number[] = []
  observe(): void {
    // jsdom has no layout, so nothing ever intersects.
  }
  unobserve(): void {
    // Nothing is tracked.
  }
  disconnect(): void {
    // Nothing is tracked.
  }
  takeRecords(): IntersectionObserverEntry[] {
    return []
  }
}

class ImmediateImage {
  decoding = 'auto'
  src = ''
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  decode(): Promise<void> {
    return Promise.resolve()
  }
}

interface MediaQueryListStub {
  matches: boolean
  media: string
  onchange: null
  addEventListener(): void
  removeEventListener(): void
  addListener(): void
  removeListener(): void
  dispatchEvent(): boolean
}

function mediaQuery(query: string): MediaQueryListStub {
  const ignore = (): void => {
    // Media queries never change in tests.
  }
  return {
    matches: false,
    media: query,
    onchange: null,
    addEventListener: ignore,
    removeEventListener: ignore,
    addListener: ignore,
    removeListener: ignore,
    dispatchEvent: () => false
  }
}

function define<Owner extends object, Value>(owner: Owner, key: string, value: Value): void {
  Object.defineProperty(owner, key, { configurable: true, writable: true, value })
}

const noop = (): void => {
  // Pointer capture and scrolling have no effect without layout.
}

export function installBrowserStubs(): void {
  for (const owner of [window, globalThis]) {
    define(owner, 'ResizeObserver', ResizeObserverStub)
    define(owner, 'IntersectionObserver', IntersectionObserverStub)
    define(owner, 'Image', ImmediateImage)
  }
  define(window, 'matchMedia', mediaQuery)
  // Virtualized lists size their window from offset dimensions, which jsdom reports as 0 (and
  // an empty window renders no rows at all). Give every element a desktop-sized box.
  Object.defineProperty(window.HTMLElement.prototype, 'offsetWidth', {
    configurable: true,
    get: () => 1024
  })
  Object.defineProperty(window.HTMLElement.prototype, 'offsetHeight', {
    configurable: true,
    get: () => 768
  })
  define(window.HTMLElement.prototype, 'scrollIntoView', noop)
  define(window.HTMLElement.prototype, 'hasPointerCapture', () => false)
  define(window.HTMLElement.prototype, 'setPointerCapture', noop)
  define(window.HTMLElement.prototype, 'releasePointerCapture', noop)
  if (!('createObjectURL' in URL)) define(URL, 'createObjectURL', () => 'blob:naivault-test')
  if (!('revokeObjectURL' in URL)) define(URL, 'revokeObjectURL', noop)
  define(navigator, 'clipboard', { writeText: vi.fn(() => Promise.resolve()) })
  // The welcome dialog would otherwise cover the splash in every locked test.
  window.localStorage.setItem('naivault.hasSeenWelcome', '1')
}
