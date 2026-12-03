export interface NovelAIPromptCaption {
  charCaption?: string
  char_caption?: string
  undesiredContent?: string
  undesired_content?: string
  caption?: string
  base_caption?: string
  centers?: unknown
  characters?: NovelAIPromptCaption[]
  charCaptions?: NovelAIPromptCaption[]
  char_captions?: NovelAIPromptCaption[]
}

/**
 * Any value that may appear inside a raw NovelAI metadata payload decoded from
 * PNG text chunks. NovelAI writes open-ended JSON there, so unrecognized keys
 * are preserved under this concrete recursive value contract instead of
 * `unknown`.
 */
export type NovelAIMetadataValue =
  | string
  | number
  | boolean
  | null
  | undefined
  | NovelAIMetadataValue[]
  | { [key: string]: NovelAIMetadataValue }
  | NovelAIPromptCaption

export type NovelAIMetadataExtra = Record<string, NovelAIMetadataValue>

export interface NovelAIPromptStructure {
  caption?: NovelAIPromptCaption
  characters?: NovelAIPromptCaption[]
  [key: string]: NovelAIMetadataValue
}

export interface NovelAIMetadata {
  prompt?: string
  negativePrompt?: string
  uc?: string
  undesiredContent?: string
  characterPrompts?: NovelAICharacterPrompt[]
  legacyUnifiedCharacters?: boolean
  seed?: number | string
  steps?: number
  width?: number
  height?: number
  sampler?: string
  scale?: number
  cfgScale?: number
  requestType?: string
  signedHash?: string
  promptStructure?: NovelAIPromptStructure
  referenceInformationExtractedMultiple?: unknown[]
  referenceStrengthMultiple?: unknown[]
  directorReferenceStrength?: number
  controlnetStrength?: number
  loraUnetWeights?: unknown[]
  loraClipWeights?: unknown[]
  version?: number | string
  extra: NovelAIMetadataExtra
}

export interface NovelAICharacterPrompt {
  index: number
  prompt?: string
  undesiredContent?: string
  centers?: unknown
}
