import { toast } from 'sonner'
import type { NovelAiFileChooserChoice } from '../../../../shared'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import { closeNovelAiPicker, requestNovelAiFocus, useNovelAiPicker } from '../../stores/novelai'
import { useVaultSession } from '../session'
import { ImagePicker } from './image-picker'

/**
 * The vault image picker over NovelAI. It opens in place of the system dialog whenever a
 * NovelAI page asks for a file.
 */
export function NovelAiPickerHost(): React.JSX.Element | null {
  const request = useNovelAiPicker()
  const { session, sessions, categories } = useVaultSession()
  if (!session) return null

  const sessionId = session.id

  const answerChooser = (choice: NovelAiFileChooserChoice, sourceSessionId = sessionId): void => {
    if (!request) return
    void window.naivault
      .resolveNovelAiFileChooser({
        sessionId: sourceSessionId,
        chooserId: request.chooser.id,
        choice
      })
      .catch((resolveError) => {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(resolveError as CaughtError))
      })
  }

  const pick = (imageIds: string[], sourceSessionId: string): void => {
    closeNovelAiPicker()
    answerChooser({ kind: 'vault', imageIds }, sourceSessionId)
  }

  const cancel = (): void => {
    closeNovelAiPicker()
    answerChooser({ kind: 'cancel' })
  }

  return (
    <ImagePicker
      open={request !== null}
      sessionId={sessionId}
      categories={categories}
      vaults={sessions}
      multiple={request?.chooser.multiple ?? false}
      title="Choose from your vault"
      description="NovelAI asked for an image. Pick one from your vault, or browse your computer."
      confirmLabel="Use"
      onPick={pick}
      onCancel={cancel}
      onBrowseSystem={() => {
        closeNovelAiPicker()
        answerChooser({ kind: 'system' })
      }}
      onCloseAutoFocus={(event) => {
        // Back to NovelAI, which is showing whatever it made of the images.
        event.preventDefault()
        requestNovelAiFocus()
      }}
    />
  )
}
