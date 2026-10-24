import { BrowserWindow, Menu, type MenuItemConstructorOptions } from 'electron'
import { SHELL_COMMAND_CHANNEL, type ShellCommand } from '../shared/types/shell'

/**
 * The app menu, with the tab and history commands the renderer's tab bar runs. Menu
 * accelerators also fire while a NovelAI webview has focus, whose keystrokes never reach the
 * window's page. ⌘/Ctrl+W closes a tab; ⇧⌘/Ctrl+Shift+W closes the window.
 */
export function installAppMenu(platform: NodeJS.Platform = process.platform): void {
  Menu.setApplicationMenu(Menu.buildFromTemplate(appMenuTemplate(platform)))
}

export function appMenuTemplate(platform: NodeJS.Platform): MenuItemConstructorOptions[] {
  const mac = platform === 'darwin'
  const command = (
    label: string,
    shellCommand: ShellCommand,
    accelerator: string,
    extra: Partial<MenuItemConstructorOptions> = {}
  ): MenuItemConstructorOptions => ({
    label,
    accelerator,
    click: () => sendShellCommand(shellCommand),
    ...extra
  })
  // Alternate shortcuts work without cluttering the menu (hidden accelerators are macOS-only).
  const alternate = (
    label: string,
    shellCommand: ShellCommand,
    accelerator: string
  ): MenuItemConstructorOptions =>
    command(label, shellCommand, accelerator, { visible: false, acceleratorWorksWhenHidden: true })

  return [
    ...(mac ? [{ role: 'appMenu' } satisfies MenuItemConstructorOptions] : []),
    {
      label: 'File',
      submenu: [
        command('New Tab', 'new-tab', 'CmdOrCtrl+T'),
        command('Reopen Closed Tab', 'reopen-closed-tab', 'CmdOrCtrl+Shift+T'),
        { type: 'separator' },
        command('Close Tab', 'close-tab', 'CmdOrCtrl+W'),
        { role: 'close', label: 'Close Window', accelerator: 'CmdOrCtrl+Shift+W' },
        ...(mac ? [] : [{ type: 'separator' } as const, { role: 'quit' } as const])
      ]
    },
    { role: 'editMenu' },
    { role: 'viewMenu' },
    {
      label: 'Go',
      submenu: [
        command('Back', 'back', mac ? 'Cmd+[' : 'Alt+Left'),
        command('Forward', 'forward', mac ? 'Cmd+]' : 'Alt+Right'),
        { type: 'separator' },
        command('Show Next Tab', 'next-tab', 'Ctrl+Tab'),
        command('Show Previous Tab', 'previous-tab', 'Ctrl+Shift+Tab'),
        command('Split View', 'toggle-split', 'CmdOrCtrl+\\'),
        ...(mac
          ? [
              alternate('Show Next Tab', 'next-tab', 'Cmd+Alt+Right'),
              alternate('Show Previous Tab', 'previous-tab', 'Cmd+Alt+Left')
            ]
          : [
              command('Show Next Tab', 'next-tab', 'Ctrl+PageDown', { visible: false }),
              command('Show Previous Tab', 'previous-tab', 'Ctrl+PageUp', { visible: false })
            ])
      ]
    },
    { role: 'windowMenu' }
  ]
}

function sendShellCommand(command: ShellCommand): void {
  const window = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0]
  if (!window || window.isDestroyed()) return
  window.webContents.send(SHELL_COMMAND_CHANNEL, command)
}
