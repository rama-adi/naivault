/** Window-level commands the app menu sends to the renderer (its accelerators also work while
 * a NovelAI webview has focus, where the renderer never sees the keystroke). */
export const SHELL_COMMAND_CHANNEL = 'shell:command'

export const SHELL_COMMANDS = [
  'new-tab',
  'close-tab',
  'reopen-closed-tab',
  'next-tab',
  'previous-tab',
  'back',
  'forward',
  'toggle-split'
] as const

export type ShellCommand = (typeof SHELL_COMMANDS)[number]

export function isShellCommand(value: unknown): value is ShellCommand {
  return SHELL_COMMANDS.some((command) => command === value)
}
