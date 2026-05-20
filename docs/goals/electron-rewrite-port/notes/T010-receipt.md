# T010 Worker/PM Receipt - Fixtures, Smoke, Performance

Date: 2026-05-16 04:58:48 WITA

Result: done

Changed files:

- `package.json`
- `pnpm-lock.yaml`
- `playwright.config.ts`
- `tests/fixtures/local-vault-fixtures.ts`
- `tests/fixtures/swift-vault-fixture-requirement.md`
- `tests/fixtures/swift-vaults/vault-locked.naivl`
- `tests/fixtures/swift-vaults/vault-unlocked.naivl`
- `tests/smoke/electron-workflows.test.ts`
- `tests/smoke/swift-fixture-compatibility.test.ts`
- `tests/performance/backend-benchmark.test.ts`
- `tests/e2e/electron-smoke.spec.ts`
- `scripts/write-t010-fixture-report.mjs`
- `docs/performance/electron-rewrite-baseline.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-fixture-report.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-smoke-results.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-performance-results.json`

Summary:

- Added deterministic temp vault fixtures for smoke/performance tests.
- Added committed Swift-created compatibility fixtures under `tests/fixtures/swift-vaults/`.
- Added smoke tests covering Electron workflows and Swift-created vault compatibility by copying fixtures to temp directories before opening.
- Added backend performance benchmarks and recorded machine-readable results.
- Added Playwright Electron E2E smoke workflow.
- Recorded fixture, smoke, and performance artifacts without claiming Electron beats Swift because no Swift app performance baseline was produced.
- PM moved user-provided root `.naivl` files into the fixture directory and updated `.gitignore` so ad-hoc vault files stay ignored while committed fixture vaults are tracked.

Verification:

- `pnpm typecheck` passed.
- `pnpm lint` passed with the existing non-fatal TanStack Virtual warning in `src/renderer/src/components/gallery-view.tsx`.
- `pnpm build` passed with existing native Rust dead-code warnings.
- `pnpm test:main-preload` passed: 4 files / 15 tests.
- `pnpm exec vitest run tests/renderer` passed: 4 files / 23 tests.
- `pnpm exec vitest run tests/performance tests/smoke` passed: 3 files / 5 tests.
- `pnpm exec playwright test tests/e2e` passed: 1 test.

Artifacts:

- `docs/performance/electron-rewrite-baseline.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-fixture-report.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-smoke-results.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-performance-results.json`

Remaining risks:

- Swift app performance baseline remains unavailable; no Electron-over-Swift improvement is claimed.
- Non-PNG/HEIC parity and visual/browser QA remain open.
