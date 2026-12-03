import { readFileSync } from 'node:fs'
import { mkdir, rename, writeFile } from 'node:fs/promises'
import { dirname } from 'node:path'
import type { NovelAiConfig } from '../../../shared/types'
import type { JsonValue } from '../import-support'

const DEFAULT_CONFIG: NovelAiConfig = { autoCategoryIds: [] }

/**
 * NovelAI capture settings, one entry per vault (category ids are vault-local). Stored as
 * JSON beside the app profile; a missing or unreadable file means defaults, never a crash.
 */
export class NovelAiConfigStore {
  private readonly configs: Map<string, NovelAiConfig>
  private writeChain: Promise<void> = Promise.resolve()

  constructor(private readonly filePath: string) {
    this.configs = readConfigs(filePath)
  }

  get(vaultKey: string): NovelAiConfig {
    const config = this.configs.get(vaultKey) ?? DEFAULT_CONFIG
    return { autoCategoryIds: [...config.autoCategoryIds] }
  }

  set(vaultKey: string, config: NovelAiConfig): Promise<NovelAiConfig> {
    const next = { autoCategoryIds: uniqueStrings(config.autoCategoryIds) }
    this.configs.set(vaultKey, next)
    const snapshot = JSON.stringify(Object.fromEntries(this.configs), null, 2)
    // Serialize writes and replace atomically so a crash mid-write keeps the old file.
    this.writeChain = this.writeChain.then(async () => {
      await mkdir(dirname(this.filePath), { recursive: true })
      const temporary = `${this.filePath}.tmp`
      await writeFile(temporary, snapshot)
      await rename(temporary, this.filePath)
    })
    return this.writeChain.then(() => this.get(vaultKey))
  }
}

function readConfigs(filePath: string): Map<string, NovelAiConfig> {
  const configs = new Map<string, NovelAiConfig>()
  let parsed: JsonValue
  try {
    // SAFETY: JSON.parse only produces JsonValue; every field is checked below.
    parsed = JSON.parse(readFileSync(filePath, 'utf8')) as JsonValue
  } catch {
    return configs
  }
  if (!isJsonObject(parsed)) return configs
  for (const [vaultKey, value] of Object.entries(parsed)) {
    if (!isJsonObject(value) || !Array.isArray(value.autoCategoryIds)) continue
    configs.set(vaultKey, {
      autoCategoryIds: uniqueStrings(value.autoCategoryIds.filter(isJsonString))
    })
  }
  return configs
}

// JSON.parse only yields plain objects, strings, numbers, booleans and null, so the
// prototype separates them exactly.
function isJsonObject(value: JsonValue): value is { [key: string]: JsonValue } {
  return value !== null && Object.getPrototypeOf(value) === Object.prototype
}

function isJsonString(value: JsonValue): value is string {
  return value !== null && Object.getPrototypeOf(value) === String.prototype
}

function uniqueStrings(values: string[]): string[] {
  return [...new Set(values.filter((value) => value.length > 0 && value.length <= 200))]
}
