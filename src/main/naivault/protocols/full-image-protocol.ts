import { protocol } from 'electron'
import { normalizeNaiVaultError, type NaiVaultSerializedError } from '../../../shared/errors'
import type { NaiVaultSessionService } from '../session'

export const FULL_IMAGE_PROTOCOL = 'naivault-image'

export function registerFullImageProtocol(service: NaiVaultSessionService): void {
  protocol.handle(FULL_IMAGE_PROTOCOL, (request) => serveVaultImage(service, request))
}

/**
 * Serves `naivault-image://{full,thumbnail}?sessionId=&imageId=` for any open
 * vault, not only the active one: a switch can leave a background vault's
 * tiles on screen for a moment. Failures become HTTP statuses instead of
 * protocol errors, so a vault that closed mid-load just shows a broken tile.
 */
export async function serveVaultImage(
  service: Pick<NaiVaultSessionService, 'loadThumbnailPage' | 'loadFullImage'>,
  request: Pick<Request, 'url'>
): Promise<Response> {
  try {
    return await loadVaultImage(service, request)
  } catch (error) {
    // SAFETY: session and backend calls reject with NaiVault envelopes or Errors.
    const { code } = normalizeNaiVaultError(error as NaiVaultSerializedError | Error)
    if (code === 'closed_session') return new Response('Vault closed', { status: 410 })
    if (code === 'invalid_vault' || code === 'missing_file') {
      return new Response('Not found', { status: 404 })
    }
    if (code === 'access_denied') return new Response('Forbidden', { status: 403 })
    return new Response('Vault error', { status: 502 })
  }
}

async function loadVaultImage(
  service: Pick<NaiVaultSessionService, 'loadThumbnailPage' | 'loadFullImage'>,
  request: Pick<Request, 'url'>
): Promise<Response> {
  const url = new URL(request.url)
  if (url.hostname !== 'full' && url.hostname !== 'thumbnail') {
    return new Response('Not found', { status: 404 })
  }
  const sessionId = url.searchParams.get('sessionId')
  const imageId = url.searchParams.get('imageId')
  if (!sessionId || !imageId) return new Response('Bad request', { status: 400 })

  if (url.hostname === 'thumbnail') {
    const page = await service.loadThumbnailPage({
      sessionId,
      imageIds: [imageId],
      limit: 1,
      includeThumbnailBytes: true
    })
    const thumbnail = page.items[0]
    if (!thumbnail) return new Response('Not found', { status: 404 })
    // Copied into a standalone ArrayBuffer so the response outlives the
    // cached thumbnail entry it came from.
    const body = new Uint8Array(thumbnail.thumbnail)
    return new Response(body, {
      headers: {
        'content-type': thumbnail.mimeType,
        'cache-control': 'private, max-age=300'
      }
    })
  }

  const image = await service.loadFullImage({ sessionId, imageId })
  // Copied into a standalone ArrayBuffer so the response outlives the
  // cache entry it came from.
  const body = new Uint8Array(image.data)
  return new Response(body, {
    headers: {
      'content-type': image.mimeType,
      'cache-control': 'private, max-age=20'
    }
  })
}
