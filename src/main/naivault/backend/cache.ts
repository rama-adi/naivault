import type { FullImage, ThumbnailPage } from '../../../shared/types'

export class BackendFullImageCache {
  private entries = new Map<string, { image: FullImage; bytes: number }>()
  private totalBytes = 0

  constructor(
    private readonly maxEntries: number,
    private readonly maxBytes: number
  ) {}

  get(imageId: string): FullImage | null {
    const entry = this.entries.get(imageId)
    if (!entry) return null
    this.entries.delete(imageId)
    this.entries.set(imageId, entry)
    return entry.image
  }

  set(imageId: string, image: FullImage): void {
    const existing = this.entries.get(imageId)
    if (existing) this.totalBytes -= existing.bytes
    const bytes = Math.max(1, image.data.byteLength)
    this.entries.set(imageId, { image, bytes })
    this.totalBytes += bytes
    this.evict()
  }

  delete(imageId: string): void {
    const entry = this.entries.get(imageId)
    if (!entry) return
    this.entries.delete(imageId)
    this.totalBytes -= entry.bytes
  }

  clear(): void {
    this.entries.clear()
    this.totalBytes = 0
  }

  private evict(): void {
    while (
      this.entries.size > this.maxEntries ||
      (this.totalBytes > this.maxBytes && this.entries.size > 1)
    ) {
      const oldest = this.entries.entries().next().value as
        | [string, { image: FullImage; bytes: number }]
        | undefined
      if (!oldest) return
      this.entries.delete(oldest[0])
      this.totalBytes -= oldest[1].bytes
    }
  }
}

export class BackendThumbnailCache {
  private entries = new Map<string, { thumbnail: ThumbnailPage['items'][number]; bytes: number }>()
  private totalBytes = 0

  constructor(
    private readonly maxEntries: number,
    private readonly maxBytes: number
  ) {}

  get(imageId: string): ThumbnailPage['items'][number] | null {
    const entry = this.entries.get(imageId)
    if (!entry) return null
    this.entries.delete(imageId)
    this.entries.set(imageId, entry)
    return entry.thumbnail
  }

  set(imageId: string, thumbnail: ThumbnailPage['items'][number]): void {
    const existing = this.entries.get(imageId)
    if (existing) this.totalBytes -= existing.bytes
    const bytes = Math.max(1, thumbnail.thumbnail.byteLength)
    this.entries.set(imageId, { thumbnail, bytes })
    this.totalBytes += bytes
    this.evict()
  }

  delete(imageId: string): void {
    const entry = this.entries.get(imageId)
    if (!entry) return
    this.entries.delete(imageId)
    this.totalBytes -= entry.bytes
  }

  clear(): void {
    this.entries.clear()
    this.totalBytes = 0
  }

  private evict(): void {
    while (
      this.entries.size > this.maxEntries ||
      (this.totalBytes > this.maxBytes && this.entries.size > 1)
    ) {
      const oldest = this.entries.entries().next().value as
        | [string, { thumbnail: ThumbnailPage['items'][number]; bytes: number }]
        | undefined
      if (!oldest) return
      this.entries.delete(oldest[0])
      this.totalBytes -= oldest[1].bytes
    }
  }
}
