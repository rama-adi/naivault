import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: '.',
  testMatch: 'tests/e2e/**/*.spec.ts',
  timeout: 30_000,
  expect: {
    timeout: 10_000
  },
  reporter: [['list']]
})
