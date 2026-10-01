/**
 * Checks for values that cross a trust boundary (renderer IPC payloads, remote
 * server replies). Structured clone and JSON keep strings primitive, so the
 * prototype identifies them exactly.
 */
export function isString(value: string | null | undefined): value is string {
  return value !== null && value !== undefined && Object.getPrototypeOf(value) === String.prototype
}

/** Cosmetic labels (vault and computer names): short, non-blank strings only. */
export function parseLabel(value: string | null | undefined): string | undefined {
  if (!isString(value)) return undefined
  const trimmed = value.trim()
  return trimmed ? trimmed.slice(0, 200) : undefined
}
