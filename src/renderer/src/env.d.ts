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

/**
 * Electron's <webview> (enabled on the main window for the NovelAI embed). React passes
 * these as plain attributes; Electron reads `partition` and `webpreferences` once, at
 * attach, and parses `webpreferences` as comma-separated `key=true|false` with no spaces.
 */
declare module 'react' {
  // eslint-disable-next-line @typescript-eslint/no-namespace -- React's JSX lives in a namespace
  namespace JSX {
    interface IntrinsicElements {
      webview: React.DetailedHTMLProps<React.HTMLAttributes<HTMLElement>, HTMLElement> & {
        src?: string
        partition?: string
        webpreferences?: string
      }
    }
  }
}
