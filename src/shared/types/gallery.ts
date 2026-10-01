export interface Caption {
  id: string
  imageId: string
  type: string
  text: string
  normalizedText: string
}

export interface TagSummary {
  type: string
  text: string
  normalizedText: string
  imageCount: number
  imageIds: string[]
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

/** One caption of a gallery item, as the gallery shows and filters it. */
export type ThumbnailCaption = Pick<Caption, 'type' | 'text'>

/**
 * One gallery item. Every open vault's list crosses main → renderer IPC on
 * each refresh, so it carries only what the renderer reads; the image itself
 * loads through the `naivault-image://` protocol.
 */
export interface Thumbnail {
  imageId: string
  createdAt: string
  primaryCaption?: string
  /** Lowercase captions and category titles, one per line, for substring search. */
  searchText?: string
  captions: ThumbnailCaption[]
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
