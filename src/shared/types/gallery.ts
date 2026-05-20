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

export interface Thumbnail {
  id: string
  imageId: string
  mimeType: string
  width: number
  height: number
  thumbnail: Uint8Array
  createdAt: string
  primaryCaption?: string
  searchText?: string
  captions: Caption[]
  categories: Category[]
}

export interface ThumbnailPageRequest {
  sessionId: string
  limit: number
  offset?: number
  categoryId?: string
  imageIds?: string[]
  filters?: Partial<GalleryFilters>
  includeThumbnailBytes?: boolean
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
