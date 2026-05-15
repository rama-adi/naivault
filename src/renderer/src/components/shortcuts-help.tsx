import { KeyboardIcon } from 'lucide-react'
import { useEffect, useState } from 'react'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog'
import { Table, TableBody, TableCell, TableRow } from './ui/table'

interface Shortcut {
  keys: string
  description: string
}

const shortcuts: Shortcut[] = [
  { keys: '⌘ B', description: 'Toggle sidebar' },
  { keys: '⌘ A', description: 'Select all visible thumbnails' },
  { keys: '⌘ ⌫', description: 'Delete selection' },
  { keys: '← →', description: 'Move to previous / next image' },
  { keys: '↑ ↓', description: 'Move up / down in grid' },
  { keys: 'Enter', description: 'Open gallery view / toggle inspector' },
  { keys: 'Esc', description: 'Clear selection' },
  { keys: '?', description: 'Open this shortcut sheet' }
]

export function ShortcutsHelpProvider({
  children
}: {
  children: React.ReactNode
}): React.JSX.Element {
  const [open, setOpen] = useState(false)

  useEffect(() => {
    const handler = (event: KeyboardEvent): void => {
      const target = event.target as HTMLElement | null
      const isEditable =
        target?.isContentEditable ||
        target?.tagName === 'INPUT' ||
        target?.tagName === 'TEXTAREA' ||
        target?.tagName === 'SELECT'
      if (isEditable) return
      if (event.key === '?' || (event.key === '/' && (event.metaKey || event.ctrlKey))) {
        event.preventDefault()
        setOpen((current) => !current)
      }
    }
    window.addEventListener('keydown', handler)
    return () => window.removeEventListener('keydown', handler)
  }, [])

  return (
    <>
      {children}
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <KeyboardIcon className="size-5" />
              Keyboard shortcuts
            </DialogTitle>
            <DialogDescription>Press ? at any time to open this sheet.</DialogDescription>
          </DialogHeader>
          <Table>
            <TableBody>
              {shortcuts.map((shortcut) => (
                <TableRow key={shortcut.keys}>
                  <TableCell className="w-24 font-mono text-xs">{shortcut.keys}</TableCell>
                  <TableCell>{shortcut.description}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </DialogContent>
      </Dialog>
    </>
  )
}
