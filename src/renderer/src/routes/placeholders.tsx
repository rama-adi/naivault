import {
  BoxesIcon,
  FolderOpenIcon,
  ImageIcon,
  TagsIcon,
  UploadIcon,
  type LucideIcon
} from 'lucide-react'
import { Badge } from '../components/ui/badge'
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle
} from '../components/ui/empty'

type PlaceholderKind = 'items' | 'bulk' | 'tags' | 'categories' | 'category'

const icons: Record<PlaceholderKind, LucideIcon> = {
  items: ImageIcon,
  bulk: UploadIcon,
  tags: TagsIcon,
  categories: BoxesIcon,
  category: FolderOpenIcon
}

export function PlaceholderPage({
  page,
  kind
}: {
  page: string
  kind: PlaceholderKind
}): React.JSX.Element {
  const Icon = icons[kind]

  return (
    <Empty className="min-h-[calc(100svh-6rem)] border">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <Icon />
        </EmptyMedia>
        <EmptyTitle>{page}</EmptyTitle>
        <EmptyDescription>
          This route is wired into the unlocked shell. The workflow content lands in later slices.
        </EmptyDescription>
      </EmptyHeader>
      <EmptyContent>
        <Badge variant="secondary">Route ready</Badge>
      </EmptyContent>
    </Empty>
  )
}
