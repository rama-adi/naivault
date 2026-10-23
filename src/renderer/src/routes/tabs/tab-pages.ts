import {
  BoxesIcon,
  FolderIcon,
  FolderOpenIcon,
  ImageIcon,
  LibraryIcon,
  ScanSearchIcon,
  SettingsIcon,
  TagsIcon,
  UploadIcon,
  WandSparklesIcon,
  type LucideIcon
} from 'lucide-react'
import type { Category } from '../../../../shared'

/** Every page a shell tab can show. The window's own router matches these to keep the shell. */
export const SHELL_ROUTE_PATHS = [
  'items',
  'bulk-ingest',
  'tags',
  'categories',
  'categories/:categoryId',
  'uncategorized',
  'settings',
  'novelai',
  'inspect'
] as const

export interface PageDescription {
  label: string
  icon: LucideIcon
  /** The label names something private to the vault (a category), hidden in privacy mode. */
  private?: boolean
}

/** What a tab and the detail sidebar call the page at `pathname`. */
export function describePage(pathname: string, categories: Category[]): PageDescription {
  const [root, sub] = pathname.split('/').filter(Boolean)
  switch (root) {
    case undefined:
    case 'items':
      return { label: 'All Items', icon: ImageIcon }
    case 'bulk-ingest':
      return { label: 'Bulk Ingest', icon: UploadIcon }
    case 'tags':
      return { label: 'All Tags', icon: TagsIcon }
    case 'uncategorized':
      return { label: 'Uncategorized', icon: FolderOpenIcon }
    case 'settings':
      return { label: 'Vault Settings', icon: SettingsIcon }
    case 'novelai':
      return { label: 'NovelAI', icon: WandSparklesIcon }
    case 'inspect':
      return { label: 'Inspect', icon: ScanSearchIcon }
    case 'categories': {
      if (!sub) return { label: 'Manage Categories', icon: BoxesIcon }
      const category = categories.find((entry) => entry.id === sub)
      return { label: category?.title ?? 'Category', icon: FolderIcon, private: true }
    }
    default:
      return { label: 'NaiVault', icon: LibraryIcon }
  }
}
