/// <reference types="vite/client" />

import type {} from 'react'

// React applies unknown style keys verbatim to the DOM, so CSS custom
// properties (`--sidebar-width`, `--gap`, …) work at runtime even though
// csstype does not model them. Teach React.CSSProperties about them so
// component style objects stay fully checked without assertions.
declare module 'react' {
  export interface CSSProperties {
    [key: `--${string}`]: string | number | undefined
  }
}
