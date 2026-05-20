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

export interface NovelAIPromptStructure {
  caption?: NovelAIPromptCaption
  characters?: NovelAIPromptCaption[]
  [key: string]: unknown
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
  extra: Record<string, unknown>
}

export interface NovelAICharacterPrompt {
  index: number
  prompt?: string
  undesiredContent?: string
  centers?: unknown
}
