# Electron Rewrite Performance Baseline

This baseline is produced by T010 test/performance harnesses only. It records Electron-side measurements that can be compared across future commits.

## Scope

- Startup/open: native backend create/open/close temp vault loop.
- Browsing: 50-item thumbnail page against a 160-image deterministic local vault.
- Filtering and tags: full-result caption search and exact caption selection.
- Category navigation: category thumbnail page.
- Full image: full-size binary load.
- Mutations: category assignment loop and insert/delete loop.
- Import: NovelAI PNG preview and insert path.

## Swift Baseline

Status: unavailable.

No Swift app performance baseline was produced in T010 because `NaiVaultSwift/**` is outside the Worker allowed files and the T010 harness does not launch or measure the Swift app. Do not interpret T010 numbers as evidence that Electron beats Swift.

Swift-created vault compatibility fixtures are committed under `tests/fixtures/swift-vaults/` and covered by `tests/smoke/swift-fixture-compatibility.test.ts`.

## Running

- `pnpm exec vitest run tests/performance tests/smoke`
- `pnpm exec playwright test tests/e2e`

The Vitest performance run writes machine-readable results to `docs/goals/electron-rewrite-port/notes/artifacts/T010-performance-results.json`.
