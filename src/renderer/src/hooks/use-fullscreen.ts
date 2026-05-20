import { useEffect, useState } from 'react'

export function useIsFullscreen(): boolean {
  const [fullscreen, setFullscreen] = useState<boolean>(() => detectFullscreen())

  useEffect(() => {
    if (typeof window === 'undefined') return

    const update = (): void => setFullscreen(detectFullscreen())
    update()

    const fullscreenMq = window.matchMedia('(display-mode: fullscreen)')
    fullscreenMq.addEventListener('change', update)

    window.addEventListener('resize', update)
    document.addEventListener('fullscreenchange', update)

    return () => {
      fullscreenMq.removeEventListener('change', update)
      window.removeEventListener('resize', update)
      document.removeEventListener('fullscreenchange', update)
    }
  }, [])

  return fullscreen
}

function detectFullscreen(): boolean {
  if (typeof window === 'undefined') return false
  if (window.matchMedia('(display-mode: fullscreen)').matches) return true
  if (document.fullscreenElement) return true
  if (typeof screen !== 'undefined' && window.outerHeight >= screen.height) return true
  return false
}
