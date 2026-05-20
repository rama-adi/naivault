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

export function shouldIgnoreAppShortcutTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false
  if (isEditableKeyboardTarget(target)) return true
  if (target.closest('[data-app-shortcuts="allow"]')) return false
  return Boolean(target.closest(APP_SHORTCUT_IGNORE_SELECTOR))
}
