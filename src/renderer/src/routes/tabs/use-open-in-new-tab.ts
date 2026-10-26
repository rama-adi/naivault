import type { MouseEvent } from 'react'
import { openTab } from '../../stores/tabs'

/**
 * ⌘/Ctrl-click and middle-click open a link in a new background tab, ⇧⌘-click in a new tab
 * that shows, as in a browser.
 */
export function useOpenInNewTab(to: string): {
  onClick: (event: MouseEvent<HTMLElement>) => void
  onAuxClick: (event: MouseEvent<HTMLElement>) => void
} {
  return {
    onClick: (event) => {
      if (!(event.metaKey || event.ctrlKey) || event.button !== 0) return
      event.preventDefault()
      openTab(to, { activate: event.shiftKey })
    },
    onAuxClick: (event) => {
      if (event.button !== 1) return
      event.preventDefault()
      openTab(to, { activate: false })
    }
  }
}
