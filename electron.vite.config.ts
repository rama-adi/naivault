import { resolve } from 'path'
import { defineConfig } from 'electron-vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

export default defineConfig({
  main: {
    build: {
      // Bundle yauzl (and its fd-slicer/buffer-crc32 deps) into out/main: with pnpm's
      // isolated node_modules the packaged app would ship yauzl without its dependencies.
      externalizeDeps: { exclude: ['yauzl'] }
    }
  },
  preload: {},
  renderer: {
    resolve: {
      alias: {
        '@': resolve('src/renderer/src'),
        '@renderer': resolve('src/renderer/src')
      }
    },
    plugins: [react(), tailwindcss()]
  }
})
