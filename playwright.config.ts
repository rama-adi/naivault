import { defineConfig } from '@playwright/test'

// Every test launches its own Electron app (see tests/e2e/harness/fixtures.ts),
// so keep parallelism modest. Run `npm run test:e2e`, which builds `out/` first.
export default defineConfig({
  testDir: '.',
  testMatch: 'tests/e2e/**/*.spec.ts',
  // Agent worktrees under .claude/ hold their own copies of the specs.
  testIgnore: '.claude/**',
  timeout: 60_000,
  expect: {
    timeout: 10_000
  },
  workers: process.env['CI'] ? 1 : 2,
  retries: 0,
  reporter: [['list']]
})
