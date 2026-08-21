import { protocol } from 'electron'
import type { NaiVaultSessionService } from '../session'

export const FULL_IMAGE_PROTOCOL = 'naivault-image'

export function registerFullImageProtocol(service: NaiVaultSessionService): void {
  protocol.handle(FULL_IMAGE_PROTOCOL, async (request) => {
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
  })
}
