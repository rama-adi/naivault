import { toast } from 'sonner'
import type { NovelAiFileChooserChoice } from '../../../../shared'
import { errorMessage, type CaughtError } from '../../lib/session-utils'
import {
  closeNovelAiPicker,
  requestNovelAiFocus,
  useNovelAiPicker,
  type NovelAiPickerRequest
} from '../../stores/novelai'
import { useVaultSession } from '../session'
import { ImagePicker } from './image-picker'

/**
 * The vault image picker over NovelAI. It opens from the top bar's insert button, and in
 * place of the system dialog whenever a NovelAI page asks for a file.
 */
export function NovelAiPickerHost(): React.JSX.Element | null {
  const request = useNovelAiPicker()
  const { session, sessions, categories } = useVaultSession()
  if (!session) return null

  const copy = pickerCopy(request)
  const sessionId = session.id

  const answerChooser = (choice: NovelAiFileChooserChoice, sourceSessionId = sessionId): void => {
    if (request?.kind !== 'chooser') return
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
    if (request?.kind === 'chooser') {
      answerChooser({ kind: 'vault', imageIds }, sourceSessionId)
      return
    }
    if (request?.kind !== 'insert') return
    void window.naivault
      .insertNovelAiImages({ sessionId: sourceSessionId, page: request.page, imageIds })
      .catch((insertError) => {
        // SAFETY: IPC rejections are Error instances or structured-clone vault-error envelopes.
        toast.error(errorMessage(insertError as CaughtError))
      })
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
      multiple={copy.multiple}
      title={copy.title}
      description={copy.description}
      confirmLabel={copy.confirmLabel}
      onPick={pick}
      onCancel={cancel}
      onBrowseSystem={
        request?.kind === 'chooser'
          ? () => {
              closeNovelAiPicker()
              answerChooser({ kind: 'system' })
            }
          : undefined
      }
      onCloseAutoFocus={(event) => {
        // Back to NovelAI, which is showing whatever it made of the images.
        event.preventDefault()
        requestNovelAiFocus()
      }}
    />
  )
}

interface PickerCopy {
  multiple: boolean
  title: string
  description: string
  confirmLabel: string
}

function pickerCopy(request: NovelAiPickerRequest | null): PickerCopy {
  if (request?.kind === 'chooser') {
    return {
      multiple: request.chooser.multiple,
      title: 'Choose from your vault',
      description: 'NovelAI asked for an image. Pick one from your vault, or browse your computer.',
      confirmLabel: 'Use'
    }
  }
  if (request?.page === 'inspect') {
    return {
      multiple: false,
      title: 'Inspect an image',
      description: 'NovelAI reads the prompt and settings stored in the image.',
      confirmLabel: 'Inspect'
    }
  }
  return {
    multiple: true,
    title: 'Insert into image generation',
    description: 'NovelAI then asks how to use the image, as if you had pasted it.',
    confirmLabel: 'Insert'
  }
}
