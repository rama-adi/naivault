# T010 Smoke Results

Status: passed locally on 2026-05-16 WITA.

Smoke coverage added:

- `tests/smoke/electron-workflows.test.ts` covers temp vault create/open/reopen, thumbnail browsing, full-result filtering, category page loading, full-image loading, category assignment, image delete, NovelAI PNG preview, bulk folder scan, and temp bulk cleanup.
- `tests/smoke/swift-fixture-compatibility.test.ts` copies committed Swift-created fixtures from `tests/fixtures/swift-vaults/` into temp directories, opens them with the native backend, and verifies the expected two-image/category assignment shape without mutating the source fixtures.
- `tests/e2e/electron-smoke.spec.ts` launches the built Electron app with Playwright, creates a temp vault through the UI, seeds images through the typed preload API, reloads the renderer, browses the virtualized grid, filters captions, closes the session through preload, and verifies the locked splash returns.

Verification results:

- `pnpm exec vitest run tests/performance tests/smoke`: passed, 3 files, 5 tests.
- `pnpm exec playwright test tests/e2e`: passed, 1 test.

Notes:

- Playwright emitted a non-fatal `NO_COLOR`/`FORCE_COLOR` environment warning.
- The full required command list is recorded in the T010 Worker receipt.
