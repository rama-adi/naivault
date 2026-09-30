import type {
  BaseWindow,
  OpenDialogOptions,
  OpenDialogReturnValue,
  SaveDialogOptions,
  SaveDialogReturnValue
} from 'electron'
import type { DialogApis } from '../ipc/dialog-handlers'
import type { ScriptedDialogCall, ScriptedDialogResult } from './types'

type OpenDialogArgs = [OpenDialogOptions] | [BaseWindow, OpenDialogOptions]
type SaveDialogArgs = [SaveDialogOptions] | [BaseWindow, SaveDialogOptions]

/**
 * Replaces native file dialogs in e2e runs: tests queue the answers, and any
 * dialog without a queued answer is canceled, so a stray dialog can never
 * block the run or point the app at a real user file.
 */
export class ScriptedDialogs implements DialogApis {
  private readonly queue: ScriptedDialogResult[] = []
  private readonly log: ScriptedDialogCall[] = []

  readonly dialog: DialogApis['dialog'] = {
    showOpenDialog: async (...args: OpenDialogArgs): Promise<OpenDialogReturnValue> => {
      this.log.push({
        method: 'showOpenDialog',
        title: (args.length === 2 ? args[1] : args[0]).title
      })
      const next = this.queue.shift()
      return { canceled: next?.canceled ?? true, filePaths: next?.filePaths ?? [] }
    },
    showSaveDialog: async (...args: SaveDialogArgs): Promise<SaveDialogReturnValue> => {
      this.log.push({
        method: 'showSaveDialog',
        title: (args.length === 2 ? args[1] : args[0]).title
      })
      const next = this.queue.shift()
      return { canceled: next?.canceled ?? true, filePath: next?.filePath ?? '' }
    }
  }

  constructor(private readonly assertAllowedPath: (filePath: string) => void) {}

  enqueue(result: ScriptedDialogResult): void {
    const paths = [...(result.filePaths ?? []), ...(result.filePath ? [result.filePath] : [])]
    for (const filePath of paths) this.assertAllowedPath(filePath)
    this.queue.push(result)
  }

  calls(): ScriptedDialogCall[] {
    return this.log.map((call) => ({ ...call }))
  }
}
