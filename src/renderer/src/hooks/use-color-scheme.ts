import { useEffect, useState } from 'react'

export type ColorScheme = 'light' | 'dark'

function resolveScheme(): ColorScheme {
  if (typeof window === 'undefined') return 'light'
  return window.matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

export function useColorScheme(): ColorScheme {
  const [scheme, setScheme] = useState<ColorScheme>(() => resolveScheme())

  useEffect(() => {
    if (typeof window === 'undefined') return undefined
    const query = window.matchMedia('(prefers-color-scheme: dark)')
    const handle = (event: MediaQueryListEvent): void => setScheme(event.matches ? 'dark' : 'light')

    if (typeof query.addEventListener === 'function') {
      query.addEventListener('change', handle)
      return () => query.removeEventListener('change', handle)
    }
    query.addListener(handle)
    return () => query.removeListener(handle)
  }, [])

  useEffect(() => {
    if (typeof document === 'undefined') return
    document.documentElement.classList.toggle('dark', scheme === 'dark')
  }, [scheme])

  return scheme
}
