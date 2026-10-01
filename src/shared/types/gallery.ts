export interface Caption {
  id: string
  imageId: string
  type: string
  text: string
  normalizedText: string
}

/** One caption tag. Its images load on demand, see `loadTagImageIds`. */
export interface TagSummary {
  type: string
  text: string
  normalizedText: string
  imageCount: number
}

export interface TagImageIdsRequest {
  sessionId: string
  type: string
  text: string
}

export interface Category {
  id: string
  title: string
  imageCount?: number
}

export interface GalleryFilters {
  sort: 'newest' | 'oldest' | 'caption_asc' | 'caption_desc'
  createdWithin: 'any' | '24h' | '7d' | '30d' | '365d'
  categoryMode: 'any' | 'categorized' | 'uncategorized' | 'selected_any' | 'selected_all'
  categoryIds: string[]
  search?: string
  captionType?: string
  captionText?: string
}

/** One caption of a gallery item, in the vault's order (type first). */
export type ThumbnailCaption = Pick<Caption, 'type' | 'text'>

export interface ImageCaptionsRequest {
  sessionId: string
  imageId: string
}

/**
 * One gallery item. Every open vault's list crosses main → renderer IPC on
 * each refresh, so it carries only what the renderer reads: captions load per
 * item on demand (`loadImageCaptions`), and the image itself through the
 * `naivault-image://` protocol.
 */
export interface Thumbnail {
  imageId: string
  createdAt: string
  primaryCaption?: string
  /**
   * Lowercase captions and category titles, one per line, so typing in the
   * gallery search filters the cached list without a round trip.
   */
  searchText: string
  categories: Category[]
}

export interface ThumbnailPageRequest {
  sessionId: string
  limit: number
  offset?: number
  categoryId?: string
  imageIds?: string[]
  filters?: Partial<GalleryFilters>
}

export interface ThumbnailPage {
  items: Thumbnail[]
  limit: number
  offset: number
  total?: number
  nextOffset?: number
}

export interface AddCategoryRequest {
  sessionId: string
  title: string
}

export interface AddCategoryResponse {
  categoryId: string
}

export interface DeleteCategoryRequest {
  sessionId: string
  categoryId: string
}

export interface DeleteCategoryResponse {
  deleted: boolean
}

export interface AssignCategoryRequest {
  sessionId: string
  imageId: string
  categoryId: string
}

export interface AssignCategoryResponse {
  assigned: true
}
