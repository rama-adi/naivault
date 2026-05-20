import type { ReactNode } from 'react'
import type { GalleryFilters, Thumbnail } from '../../../shared'

export type GalleryMode = 'grid' | 'gallery'
export type FullImageStatus = 'idle' | 'loading' | 'ready' | 'error'
export type Direction = -1 | 1
export type FullImageLoadPriority = 'primary' | 'prefetch'

export interface FullImageSource {
  imageId: string
  src: string
}

export interface GalleryViewProps {
  title: string
  titleBadge?: ReactNode
  sessionId: string
  categoryId?: string
  imageIds?: string[]
  tagFilter?: { type: string; text: string }
  reloadKey?: number
  categories: import('../../../shared').Category[]
  onCategoriesChanged?: () => Promise<void>
  initialFilters?: Partial<GalleryFilters>
  className?: string
}

export interface GalleryImageMetrics {
  item: Thumbnail
}
