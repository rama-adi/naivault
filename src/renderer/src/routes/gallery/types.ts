import type { ReactNode } from 'react'
import type { Category, GalleryFilters, Thumbnail } from '../../../../shared'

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
  /** Show the title above the toolbar. Routed galleries leave it to the shell sidebar. */
  showTitle?: boolean
  sessionId: string
  categoryId?: string
  imageIds?: string[]
  tagFilter?: { type: string; text: string }
  reloadKey?: number
  categories: Category[]
  onCategoriesChanged?: () => Promise<void>
  initialFilters?: Partial<GalleryFilters>
  className?: string
}

export interface GalleryImageMetrics {
  item: Thumbnail
}
