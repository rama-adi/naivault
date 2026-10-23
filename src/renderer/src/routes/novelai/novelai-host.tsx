import { AlertCircleIcon, Loader2Icon, RefreshCwIcon } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { NOVELAI_PAGE_URLS, NOVELAI_PARTITION, type NovelAiPage } from '../../../../shared'
import { Button } from '../../components/ui/button'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../../components/ui/empty'
import { cn } from '../../lib/utils'
import {
  novelAiGuestKey,
  resetNovelAiVisited,
  useNovelAiFocusRequest,
  useNovelAiVisited
} from '../../stores/novelai'
import { currentEntry, useActiveTab, useTabs } from '../../stores/tabs'
import { NovelAiPickerHost } from './novelai-picker'

/** Parsed by Electron as comma-separated `key=true|false`; no spaces allowed. */
const WEBVIEW_PREFERENCES = 'contextIsolation=true,sandbox=true,nodeIntegration=false'
/** Electron-only attributes, read once at attach; spread so React passes them verbatim. */
const WEBVIEW_ATTRIBUTES = { partition: NOVELAI_PARTITION, webpreferences: WEBVIEW_PREFERENCES }
const CRASH_WINDOW_MS = 30_000
const MAX_CRASH_RESTARTS = 3

/** The slice of Electron's WebviewTag this host drives. */
interface WebviewElement extends HTMLElement {
  reload(): void
}

/** Shape of the `did-fail-load` event Electron dispatches on a <webview>. */
interface WebviewLoadFailure extends Event {
  errorCode: number
  errorDescription: string
  isMainFrame: boolean
}

type GuestStatus = 'loading' | 'ready' | 'failed' | 'crashed'

/** The NovelAI tool a tab location shows, if any. */
function novelAiPageAt(pathname: string): NovelAiPage | null {
  if (pathname === '/novelai') return 'image'
  if (pathname === '/inspect') return 'inspect'
  return null
}

/**
 * Keeps each NovelAI tool opened in a tab warm until that tab closes, so several tabs can run
 * their own NovelAI session. Mounted once by the shell (never by the route, never reparented:
 * moving a <webview> in the DOM reloads it) after a tool is first opened. Hidden webviews
 * stay laid out behind the opaque page instead of `display: none`, which Electron can leave
 * blank after re-showing.
 */
export function NovelAiHost(): React.JSX.Element | null {
  const visited = useNovelAiVisited()
  const tabs = useTabs()
  const activeTab = useActiveTab()
  const activePage = activeTab ? novelAiPageAt(currentEntry(activeTab).pathname) : null
  const showingKey =
    activeTab && activePage ? novelAiGuestKey({ tabId: activeTab.id, page: activePage }) : null
  const active = showingKey !== null
  const liveTabIds = new Set(tabs.map((tab) => tab.id))

  // Locking unmounts the shell; the next unlock starts cold until the page is opened.
  useEffect(() => resetNovelAiVisited, [])

  if (visited.length === 0) return null
  return (
    <div
      className={cn(
        'absolute inset-0 flex flex-col bg-background',
        active ? 'z-10' : '-z-10 pointer-events-none'
      )}
      aria-hidden={!active}
      inert={!active}
      data-testid="novelai-host"
    >
      {visited.map((guest) => {
        const key = novelAiGuestKey(guest)
        // A closing tab's guest goes in the same render as the tab.
        if (!liveTabIds.has(guest.tabId)) return null
        const showing = key === showingKey
        return (
          <div
            key={key}
            className={cn(
              'absolute inset-0 flex flex-col bg-background',
              showing ? 'z-10' : 'z-0 pointer-events-none'
            )}
            aria-hidden={!showing}
            inert={!showing}
            data-novelai-page={guest.page}
            data-tab-id={guest.tabId}
          >
            <NovelAiWebview page={guest.page} active={showing} />
          </div>
        )
      })}
      <NovelAiPickerHost />
    </div>
  )
}

function NovelAiWebview({
  page,
  active
}: {
  page: NovelAiPage
  active: boolean
}): React.JSX.Element {
  // Frozen at mount: a changing src attribute would navigate the guest on re-render.
  const [src] = useState(NOVELAI_PAGE_URLS[page])
  const focusRequest = useNovelAiFocusRequest()
  const [generation, setGeneration] = useState(0)
  const [status, setStatus] = useState<GuestStatus>('loading')
  const [hasPainted, setHasPainted] = useState(false)
  const [failure, setFailure] = useState<string | null>(null)
  const webviewRef = useRef<WebviewElement | null>(null)
  const crashTimesRef = useRef<number[]>([])

  useEffect(() => {
    const webview = webviewRef.current
    if (!webview) return undefined
    let restartTimer: number | undefined

    const onStartLoading = (): void => {
      setStatus((current) => (current === 'crashed' ? current : 'loading'))
      setFailure(null)
    }
    const onStopLoading = (): void => {
      // Electron fires did-stop-loading after did-fail-load; keep the failure visible.
      setStatus((current) => (current === 'failed' || current === 'crashed' ? current : 'ready'))
      setHasPainted(true)
    }
    const onFailLoad = (event: Event): void => {
      // SAFETY: Electron dispatches did-fail-load with these fields on the webview element.
      const failed = event as WebviewLoadFailure
      // -3 is an aborted load (a redirect or a newer navigation), not a failure.
      if (!failed.isMainFrame || failed.errorCode === -3) return
      setStatus('failed')
      setFailure(failed.errorDescription || 'NovelAI could not be reached.')
    }
    const onGone = (): void => {
      const now = Date.now()
      const recent = crashTimesRef.current.filter((time) => now - time < CRASH_WINDOW_MS)
      crashTimesRef.current = [...recent, now]
      if (recent.length >= MAX_CRASH_RESTARTS) {
        setStatus('crashed')
        return
      }
      setStatus('loading')
      restartTimer = window.setTimeout(
        () => setGeneration((value) => value + 1),
        250 * 2 ** recent.length
      )
    }
    // Clicks inside the guest never reach the host document, so host popovers would stay
    // open; replay a pointerdown so their outside-click handling runs.
    const onFocus = (): void => {
      webview.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))
    }

    webview.addEventListener('did-start-loading', onStartLoading)
    webview.addEventListener('did-stop-loading', onStopLoading)
    webview.addEventListener('did-fail-load', onFailLoad)
    webview.addEventListener('render-process-gone', onGone)
    webview.addEventListener('focus', onFocus)
    return () => {
      window.clearTimeout(restartTimer)
      webview.removeEventListener('did-start-loading', onStartLoading)
      webview.removeEventListener('did-stop-loading', onStopLoading)
      webview.removeEventListener('did-fail-load', onFailLoad)
      webview.removeEventListener('render-process-gone', onGone)
      webview.removeEventListener('focus', onFocus)
    }
  }, [generation])

  // Also re-focus on request, e.g. after the image picker closes over the page.
  useEffect(() => {
    if (active && status === 'ready') webviewRef.current?.focus()
  }, [active, focusRequest, status])

  const retry = (): void => {
    crashTimesRef.current = []
    setFailure(null)
    if (status === 'crashed') {
      setStatus('loading')
      setGeneration((value) => value + 1)
    } else {
      setStatus('loading')
      webviewRef.current?.reload()
    }
  }

  return (
    <div className="relative flex min-h-0 flex-1">
      <webview
        key={generation}
        ref={webviewRef}
        src={src}
        {...WEBVIEW_ATTRIBUTES}
        className={cn(
          'min-h-0 flex-1 transition-opacity duration-300 ease-soft',
          // Revealed after the first paint so the guest's blank frame never flashes.
          hasPainted && status !== 'failed' && status !== 'crashed' ? 'opacity-100' : 'opacity-0'
        )}
      />
      {status === 'loading' && (
        <div
          className="pointer-events-none absolute inset-x-0 top-0 h-0.5 overflow-hidden"
          role="status"
          aria-label="Loading NovelAI"
        >
          <div className="h-full w-1/3 animate-pulse rounded-full bg-secondary/80" />
        </div>
      )}
      {!hasPainted && status === 'loading' && (
        <div className="absolute inset-0 flex items-center justify-center">
          <Loader2Icon className="size-6 animate-spin text-muted-foreground" aria-hidden />
        </div>
      )}
      {(status === 'failed' || status === 'crashed') && (
        <Empty className="absolute inset-0 animate-in fade-in-0 duration-300">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <AlertCircleIcon />
            </EmptyMedia>
            <EmptyTitle>
              {status === 'crashed' ? 'NovelAI stopped responding' : 'NovelAI could not load'}
            </EmptyTitle>
            <EmptyDescription>
              {status === 'crashed'
                ? 'The page crashed several times in a row.'
                : (failure ?? 'Check your connection and try again.')}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <Button onClick={retry}>
              <RefreshCwIcon data-icon="inline-start" />
              Try again
            </Button>
          </EmptyContent>
        </Empty>
      )}
    </div>
  )
}
