import { KeyboardIcon } from 'lucide-react'
import { useEffect, useState } from 'react'
import { usePlatform } from '../hooks/use-platform'
import { formatShortcut, isEditableKeyboardTarget } from '../lib/keyboard-shortcuts'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from './ui/dialog'
import { Table, TableBody, TableCell, TableRow } from './ui/table'

interface Shortcut {
  keys: string
  /** Where Windows and Linux use a different chord, not just Ctrl for ⌘. */
  otherKeys?: string
  description: string
}

const shortcuts: Shortcut[] = [
  { keys: '⌘ A', description: 'Select all visible thumbnails' },
  { keys: '⌘ ⌫', description: 'Delete selection' },
  { keys: '← →', description: 'Move to previous / next image' },
  { keys: '↑ ↓', description: 'Move up / down in grid' },
  { keys: 'Enter', description: 'Open gallery view / toggle inspector' },
  { keys: 'Esc', description: 'Clear selection' },
  { keys: '⌘ 1–9', description: 'Switch to open vault 1–9' },
  { keys: '⌘ ⇧ [ ]', description: 'Switch to previous / next open vault' },
  { keys: '⌘ T', description: 'New tab' },
  { keys: '⌘ W', description: 'Close tab' },
  { keys: '⌘ ⇧ T', description: 'Reopen closed tab' },
  { keys: '⌃ Tab', otherKeys: 'Ctrl Tab', description: 'Next tab (⇧ for previous)' },
  { keys: '⌘ [ ]', otherKeys: 'Alt ← →', description: 'Back / forward in the tab' },
  { keys: '⌘ click', description: 'Open a sidebar link in a new tab' },
  { keys: '⌘ \\', description: 'Split view (drag a tab onto the page to snap it)' },
  { keys: '?', description: 'Open this shortcut sheet' }
]

export function ShortcutsHelpProvider({
  children
}: {
  children: React.ReactNode
}): React.JSX.Element {
  const [open, setOpen] = useState(false)
  const platform = usePlatform()

  useEffect(() => {
    const handler = (event: KeyboardEvent): void => {
      if (isEditableKeyboardTarget(event.target)) return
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
                  <TableCell className="w-28 font-mono text-xs">
                    {shortcut.otherKeys && platform !== 'darwin'
                      ? shortcut.otherKeys
                      : formatShortcut(shortcut.keys, platform)}
                  </TableCell>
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
