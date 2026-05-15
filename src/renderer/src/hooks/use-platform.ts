import { useEffect, useState } from 'react'

export type Platform = 'darwin' | 'win32' | 'linux' | 'web'

interface ElectronProcessLike {
  platform?: string
}

interface ElectronApiLike {
  process?: ElectronProcessLike
}

function detectPlatform(): Platform {
  if (typeof window !== 'undefined') {
    const electron = (window as unknown as { electron?: ElectronApiLike }).electron
    const nodePlatform = electron?.process?.platform
    if (nodePlatform === 'darwin') return 'darwin'
    if (nodePlatform === 'win32') return 'win32'
    if (nodePlatform === 'linux') return 'linux'
  }
  if (typeof navigator !== 'undefined') {
    const ua = navigator.userAgent.toLowerCase()
    if (ua.includes('mac')) return 'darwin'
    if (ua.includes('win')) return 'win32'
    if (ua.includes('linux')) return 'linux'
  }
  return 'web'
}

export function usePlatform(): Platform {
  const [platform] = useState<Platform>(detectPlatform)

  useEffect(() => {
    document.documentElement.dataset.platform = platform
  }, [platform])

  return platform
}
