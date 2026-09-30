import { ReactNode } from 'react'
import { cn } from '../lib/utils'

export function PrivacyText({
  hidden,
  children,
  className
}: {
  hidden: boolean
  children: ReactNode
  className?: string
}): React.JSX.Element {
  const displayChildren = hidden ? privatePlaceholder(children) : children

  return (
    <span
      className={cn(
        'inline-block max-w-full truncate align-bottom',
        hidden && 'select-none blur-[3px]',
        className
      )}
      aria-hidden={hidden ? true : undefined}
      // Always truncated, so expose the full text on hover (never when redacted).
      title={!hidden && typeof children === 'string' ? children : undefined}
    >
      {displayChildren}
    </span>
  )
}

function privatePlaceholder(value: ReactNode): string {
  const text = String(value ?? '')
  if (!text.trim()) return 'redacted'
  let visibleIndex = 0
  return Array.from(text)
    .map((character) => {
      if (/\s/.test(character)) return character
      const replacement = placeholderCharacter(visibleIndex)
      visibleIndex += 1
      return replacement
    })
    .join('')
}

function placeholderCharacter(index: number): string {
  const seed = 'redacted'
  if (index < seed.length) return seed[index]
  return 'x'
}
