import { PanelLeftCloseIcon, PanelLeftOpenIcon } from 'lucide-react'
import { usePlatform } from '../hooks/use-platform'
import { modifierShortcutHint } from '../lib/keyboard-shortcuts'
import { cn } from '../lib/utils'
import { Button } from './ui/button'
import { useOptionalSidebar } from './ui/sidebar'
import { Tooltip, TooltipContent, TooltipTrigger } from './ui/tooltip'

/**
 * Shows or hides the detail sidebar. It sits at the start of a page's top row, mirroring the
 * gallery's inspector toggle at the end. Outside the shell (a page rendered on its own) it
 * renders nothing.
 */
export function SidebarToggleButton({
  className
}: {
  className?: string
}): React.JSX.Element | null {
  const sidebar = useOptionalSidebar()
  const platform = usePlatform()
  if (!sidebar) return null
  const { open, toggleSidebar } = sidebar
  const Icon = open ? PanelLeftCloseIcon : PanelLeftOpenIcon
  const label = open ? 'Hide sidebar' : 'Show sidebar'
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <Button
          variant="ghost"
          size="icon-xs"
          onClick={toggleSidebar}
          aria-label={label}
          aria-expanded={open}
          className={cn('size-[30px] shrink-0 rounded-item text-muted-foreground', className)}
        >
          <Icon />
        </Button>
      </TooltipTrigger>
      <TooltipContent>
        {label} ({modifierShortcutHint('B', platform)})
      </TooltipContent>
    </Tooltip>
  )
}
