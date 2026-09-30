const EDITABLE_INPUT_TYPES = new Set([
  '',
  'date',
  'datetime-local',
  'email',
  'month',
  'number',
  'password',
  'search',
  'tel',
  'text',
  'time',
  'url',
  'week'
])

const APP_SHORTCUT_IGNORE_SELECTOR = [
  '[data-app-shortcuts="ignore"]',
  '[data-app-shortcuts="arrows"]',
  '[role="alertdialog"]',
  '[role="combobox"]',
  '[role="dialog"]',
  '[role="listbox"]',
  '[role="menu"]',
  '[role="menuitem"]',
  '[role="menuitemcheckbox"]',
  '[role="menuitemradio"]',
  '[role="option"]',
  '[role="searchbox"]',
  '[role="slider"]',
  '[role="spinbutton"]',
  '[role="textbox"]'
].join(',')

export function isEditableKeyboardTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false
  if (target.closest('[contenteditable=""], [contenteditable="true"]')) return true
  if (target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement) return true
  if (target instanceof HTMLInputElement) return EDITABLE_INPUT_TYPES.has(target.type)
  return false
}

/**
 * `data-app-shortcuts="arrows"` marks controls (viewer chevrons, strip thumbnails) that keep
 * their own Enter/Space activation but should not swallow arrow-key navigation once clicked.
 */
export function shouldIgnoreAppShortcutTarget(target: EventTarget | null, key?: string): boolean {
  if (!(target instanceof Element)) return false
  if (isEditableKeyboardTarget(target)) return true
  if (target.closest('[data-app-shortcuts="allow"]')) return false
  if (key?.startsWith('Arrow') && target.closest('[data-app-shortcuts="arrows"]')) return false
  return Boolean(target.closest(APP_SHORTCUT_IGNORE_SELECTOR))
}

/** Platforms whose primary shortcut modifier is ⌘ rather than Ctrl. */
function usesCommandKey(platform: string): boolean {
  return platform === 'darwin'
}

/**
 * A shortcut written with mac glyphs (`⌘ ⇧ [`) in the platform's own notation: unchanged on
 * macOS, `Ctrl Shift [` elsewhere.
 */
export function formatShortcut(keys: string, platform: string): string {
  if (usesCommandKey(platform)) return keys
  return keys.replaceAll('⌘', 'Ctrl').replaceAll('⇧', 'Shift').replaceAll('⌫', 'Backspace')
}

/** The compact hint a menu row shows for `⌘<key>`, e.g. `⌘1` or `Ctrl+1`. */
export function modifierShortcutHint(key: string, platform: string): string {
  return usesCommandKey(platform) ? `⌘${key}` : `Ctrl+${key}`
}
