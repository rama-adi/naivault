import type { IpcRendererEvent } from 'electron'
import { useEffect } from 'react'
import { SHELL_COMMAND_CHANNEL, isShellCommand, type ShellCommand } from '../../../../shared'
import { getAppLocked } from '../../stores/app-lock'
import {
  activateAdjacentTab,
  closeTab,
  getTabsState,
  goTab,
  openTab,
  reopenClosedTab,
  toggleSplit
} from '../../stores/tabs'

interface ShellCommandIpcRenderer {
  on(channel: string, listener: (event: IpcRendererEvent, command: unknown) => void): void
  removeListener(
    channel: string,
    listener: (event: IpcRendererEvent, command: unknown) => void
  ): void
}

/** Mouse buttons 4 and 5, which browsers map to Back and Forward. */
const MOUSE_BACK = 3
const MOUSE_FORWARD = 4

export function runShellCommand(command: ShellCommand): void {
  // The passcode lock covers the window; nothing behind it may change.
  if (getAppLocked()) return
  const { activeTabId } = getTabsState()
  switch (command) {
    case 'new-tab':
      openTab()
      return
    case 'reopen-closed-tab':
      reopenClosedTab()
      return
    case 'next-tab':
      activateAdjacentTab(1)
      return
    case 'previous-tab':
      activateAdjacentTab(-1)
      return
    case 'toggle-split':
      toggleSplit()
      return
  }
  if (!activeTabId) return
  if (command === 'close-tab') closeTab(activeTabId)
  else goTab(activeTabId, command === 'back' ? -1 : 1)
}

/**
 * Runs the app menu's tab and history commands while the shell is mounted, and maps the
 * mouse's back and forward buttons onto the active tab.
 */
export function useShellCommands(): void {
  useEffect(() => {
    const ipc = getIpc()
    const listener = (_event: IpcRendererEvent, command: unknown): void => {
      if (isShellCommand(command)) runShellCommand(command)
    }
    ipc?.on(SHELL_COMMAND_CHANNEL, listener)

    const onMouseUp = (event: MouseEvent): void => {
      if (event.button !== MOUSE_BACK && event.button !== MOUSE_FORWARD) return
      event.preventDefault()
      runShellCommand(event.button === MOUSE_BACK ? 'back' : 'forward')
    }
    window.addEventListener('mouseup', onMouseUp)
    return () => {
      ipc?.removeListener(SHELL_COMMAND_CHANNEL, listener)
      window.removeEventListener('mouseup', onMouseUp)
    }
  }, [])
}

function getIpc(): ShellCommandIpcRenderer | null {
  // SAFETY: contextBridge exposes @electron-toolkit/preload's electronAPI on window.electron;
  // its IpcRenderer structurally satisfies ShellCommandIpcRenderer.
  const electron = (window as { electron?: { ipcRenderer?: ShellCommandIpcRenderer } }).electron
  return electron?.ipcRenderer ?? null
}
