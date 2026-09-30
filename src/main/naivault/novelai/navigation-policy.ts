import { NOVELAI_ORIGIN } from '../../../shared/types/novelai-embed'

/**
 * Where the embedded NovelAI guest may go. For now it is confined to image generation
 * plus the login flow that guards it; other NovelAI sections bounce back to /image and
 * foreign links open in the system browser instead of inside the vault app.
 */
export type NavigationDecision = 'allow' | 'redirect-home' | 'open-external' | 'block'

const ALLOWED_PATHS = [/^\/image(\/|$)/, /^\/login(\/|$)/]

export function decideNovelAiNavigation(rawUrl: string): NavigationDecision {
  let url: URL
  try {
    url = new URL(rawUrl)
  } catch {
    return 'block'
  }
  if (url.origin === NOVELAI_ORIGIN) {
    return ALLOWED_PATHS.some((pattern) => pattern.test(url.pathname)) ? 'allow' : 'redirect-home'
  }
  return url.protocol === 'https:' || url.protocol === 'http:' ? 'open-external' : 'block'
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
