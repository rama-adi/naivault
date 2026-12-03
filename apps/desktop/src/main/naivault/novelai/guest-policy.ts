import type { Event, Session, Shell, WebContents, WebPreferences } from 'electron'
import { NOVELAI_PAGE_URLS, NOVELAI_PARTITION, type NovelAiPage } from '../../../shared/types'
import type { NovelAiDownloadManager } from './download-manager'
import { decideNovelAiNavigation, novelAiPageForUrl } from './navigation-policy'

/**
 * Security boundary for the embedded NovelAI page, which is untrusted remote code. It
 * gets no preload, no Node, a sandbox, and one fixed partition; navigation is confined
 * to the embedded tool and login. Patterns follow t3code's desktop browser preview.
 */

/** Only NovelAI, in its own partition, may attach to the app window as a <webview>. */
export function hardenWebviewAttach(
  event: Event,
  webPreferences: WebPreferences,
  params: Record<string, string>
): void {
  if (
    params['partition'] !== NOVELAI_PARTITION ||
    decideNovelAiNavigation(params['src'] ?? '') !== 'allow'
  ) {
    event.preventDefault()
    return
  }
  delete webPreferences.preload
  webPreferences.nodeIntegration = false
  webPreferences.nodeIntegrationInSubFrames = false
  webPreferences.contextIsolation = true
  webPreferences.sandbox = true
  webPreferences.webSecurity = true
}

/** Applied to every webview guest when it is created. */
export function applyNovelAiGuestPolicy(
  contents: WebContents,
  shell: Pick<Shell, 'openExternal'>
): void {
  // The tool this guest embeds, learned from its first load (the webview's src).
  let home: NovelAiPage | undefined
  const goHome = (): void => void contents.loadURL(NOVELAI_PAGE_URLS[home ?? 'image'])
  const openExternally = (url: string): void => {
    void shell.openExternal(url).catch(() => undefined)
  }
  const guardNavigation = (event: Event, url: string): void => {
    const decision = decideNovelAiNavigation(url, home)
    if (decision === 'allow') return
    event.preventDefault()
    if (decision === 'open-external') openExternally(url)
    if (decision === 'redirect-home') goHome()
  }

  contents.on('did-start-navigation', (details) => {
    if (home === undefined && details.isMainFrame)
      home = novelAiPageForUrl(details.url) ?? undefined
  })

  contents.on('will-navigate', (event, url) => guardNavigation(event, url))
  contents.on('will-redirect', (event, url) => guardNavigation(event, url))
  // Client-side routing never fires will-navigate; bounce SPA moves out of /image too.
  contents.on('did-navigate-in-page', (_event, url, isMainFrame) => {
    if (isMainFrame && decideNovelAiNavigation(url, home) === 'redirect-home') goHome()
  })
  contents.setWindowOpenHandler(({ url }) => {
    if (decideNovelAiNavigation(url, home) === 'open-external') openExternally(url)
    return { action: 'deny' }
  })
  // Guest reload shortcut stays inside the guest instead of reloading the vault app.
  contents.on('before-input-event', (event, input) => {
    if (
      input.type === 'keyDown' &&
      (input.meta || input.control) &&
      input.key.toLowerCase() === 'r'
    ) {
      event.preventDefault()
      contents.reload()
    }
  })
}

/** Both the request and the check handler must agree, or clipboard writes silently fail. */
const ALLOWED_PERMISSIONS = new Set(['clipboard-read', 'clipboard-sanitized-write'])

export function configureNovelAiSession(ses: Session, downloads: NovelAiDownloadManager): void {
  ses.setPermissionRequestHandler((_contents, permission, callback) =>
    callback(ALLOWED_PERMISSIONS.has(permission))
  )
  ses.setPermissionCheckHandler((_contents, permission) => ALLOWED_PERMISSIONS.has(permission))
  // The user agent is deliberately left as Electron's: rewriting it trips Cloudflare
  // challenges that NovelAI's login may sit behind.
  ses.on('will-download', (_event, item) => {
    downloads.handle(item)
  })
}
