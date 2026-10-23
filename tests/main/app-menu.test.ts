import type { MenuItemConstructorOptions } from 'electron'
import { describe, expect, it, vi } from 'vitest'

const send = vi.fn()
vi.mock('electron', () => ({
  BrowserWindow: {
    getFocusedWindow: () => ({ isDestroyed: () => false, webContents: { send } }),
    getAllWindows: () => []
  },
  Menu: { setApplicationMenu: vi.fn(), buildFromTemplate: vi.fn() }
}))

const { appMenuTemplate } = await import('../../src/main/app-menu')

function items(template: MenuItemConstructorOptions[]): MenuItemConstructorOptions[] {
  return template.flatMap((item) => [
    item,
    ...(Array.isArray(item.submenu) ? items(item.submenu) : [])
  ])
}

function byAccelerator(platform: NodeJS.Platform, accelerator: string): MenuItemConstructorOptions {
  const item = items(appMenuTemplate(platform)).find((entry) => entry.accelerator === accelerator)
  if (!item) throw new Error(`No menu item for ${accelerator}`)
  return item
}

function click(item: MenuItemConstructorOptions): void {
  // SAFETY: the shell command items ignore every click argument.
  ;(item.click as () => void)()
}

describe('app menu', () => {
  it('sends tab commands to the focused window, keeping a shortcut to close it', () => {
    click(byAccelerator('darwin', 'CmdOrCtrl+W'))
    click(byAccelerator('darwin', 'CmdOrCtrl+T'))
    click(byAccelerator('darwin', 'CmdOrCtrl+Shift+T'))
    click(byAccelerator('darwin', 'Cmd+['))
    click(byAccelerator('darwin', 'Cmd+Alt+Right'))
    expect(send.mock.calls).toEqual([
      ['shell:command', 'close-tab'],
      ['shell:command', 'new-tab'],
      ['shell:command', 'reopen-closed-tab'],
      ['shell:command', 'back'],
      ['shell:command', 'next-tab']
    ])
    expect(byAccelerator('darwin', 'CmdOrCtrl+Shift+W').role).toBe('close')
  })

  it('uses Alt+arrows for history and adds Quit off macOS', () => {
    send.mockClear()
    click(byAccelerator('win32', 'Alt+Left'))
    click(byAccelerator('win32', 'Ctrl+PageDown'))
    expect(send.mock.calls).toEqual([
      ['shell:command', 'back'],
      ['shell:command', 'next-tab']
    ])
    expect(items(appMenuTemplate('win32')).some((item) => item.role === 'quit')).toBe(true)
    expect(items(appMenuTemplate('win32')).some((item) => item.role === 'appMenu')).toBe(false)
  })
})
