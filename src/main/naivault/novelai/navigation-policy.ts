import {
  NOVELAI_ORIGIN,
  NOVELAI_PAGES,
  type NovelAiPage
} from '../../../shared/types/novelai-embed'

/**
 * Where an embedded NovelAI guest may go. Each guest is confined to the tool it embeds
 * (image generation or inspect) plus the login flow that guards it; other NovelAI
 * sections bounce back to that tool, and foreign links open in the system browser
 * instead of inside the vault app.
 */
export type NavigationDecision = 'allow' | 'redirect-home' | 'open-external' | 'block'

const LOGIN_PATH = /^\/login(\/|$)/

/** Which embedded tool a URL shows, if any (login and other sections are neither). */
export function novelAiPageForUrl(rawUrl: string): NovelAiPage | null {
  try {
    const url = new URL(rawUrl)
    if (url.origin !== NOVELAI_ORIGIN) return null
    return NOVELAI_PAGES.find((page) => pagePattern(page).test(url.pathname)) ?? null
  } catch {
    return null
  }
}

/** `home` is the tool the guest embeds; before it is known, either tool is allowed. */
export function decideNovelAiNavigation(rawUrl: string, home?: NovelAiPage): NavigationDecision {
  let url: URL
  try {
    url = new URL(rawUrl)
  } catch {
    return 'block'
  }
  if (url.origin === NOVELAI_ORIGIN) {
    if (LOGIN_PATH.test(url.pathname)) return 'allow'
    const page = novelAiPageForUrl(rawUrl)
    if (!page) return 'redirect-home'
    return home === undefined || page === home ? 'allow' : 'redirect-home'
  }
  return url.protocol === 'https:' || url.protocol === 'http:' ? 'open-external' : 'block'
}

function pagePattern(page: NovelAiPage): RegExp {
  return new RegExp(`^/${page}(/|$)`)
}

/** Downloads NovelAI starts are blob: URLs of its own origin or its own https hosts. */
export function isNovelAiDownloadUrl(rawUrl: string): boolean {
  const target = rawUrl.startsWith('blob:') ? rawUrl.slice('blob:'.length) : rawUrl
  try {
    const url = new URL(target)
    return (
      url.protocol === 'https:' &&
      (url.hostname === 'novelai.net' || url.hostname.endsWith('.novelai.net'))
    )
  } catch {
    return false
  }
}
