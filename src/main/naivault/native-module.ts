import { createRequire } from 'node:module'
import { join } from 'node:path'

const requireNative = createRequire(import.meta.url)

export function loadNativeModule<T>(): T {
  const candidates = nativeModuleCandidates()
  const errors: unknown[] = []

  for (const modulePath of candidates) {
    try {
      // SAFETY: createRequire returns whatever addon the path resolves to; the
      // caller of loadNativeModule declares its shape as T (e.g. the
      // NativeImageSupportModule interface below) after building it with
      // "pnpm native:build".
      return requireNative(modulePath) as T
    } catch (error) {
      errors.push(error)
    }
  }

  throw new Error(
    `Unable to load NaiVault native module from ${candidates.join(', ')}. ` +
      `Run "pnpm native:build" before tests or app startup. ${formatLoadErrors(errors)}`
  )
}

export function nativeModuleCandidates(): string[] {
  const configuredPath = process.env['NAIVAULT_NATIVE_MODULE']
  return configuredPath
    ? [configuredPath]
    : [
        join(process.cwd(), 'native/naivault-node'),
        ...packagedNativeModuleCandidates(process.resourcesPath)
      ]
}

function packagedNativeModuleCandidates(resourcesPath: string | undefined): string[] {
  if (!resourcesPath) return []
  return [
    join(resourcesPath, 'app.asar/native/naivault-node'),
    join(resourcesPath, 'app/native/naivault-node')
  ]
}

function formatLoadErrors(errors: unknown[]): string {
  return errors
    .flatMap((error) => {
      const message = error instanceof Error ? error.message : String(error)
      return message ? [message] : []
    })
    .join(' | ')
}
