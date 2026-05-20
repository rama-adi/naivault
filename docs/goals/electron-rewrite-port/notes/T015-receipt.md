# T015 Worker Receipt - Pre-Final Evidence And Dialogs

Date: 2026-05-16 05:12:40 WITA

Result: done

Changed files:

- `src/shared/types.ts`
- `src/main/naivault/ipc.ts`
- `src/preload/index.ts`
- `src/renderer/src/routes/locked.tsx`
- `tests/main/ipc.test.ts`
- `tests/main/import-support.test.ts`
- `tests/preload/api.test.ts`
- `tests/renderer/shell.test.tsx`
- `tests/e2e/electron-smoke.spec.ts`
- `docs/goals/electron-rewrite-port/notes/T015-evidence.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/01-locked-shell.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/02-gallery-grid.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/03-inspector.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/04-tags.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/05-categories.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/06-bulk-ingest.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/07-settings.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/T015-visual-qa-report.md`
- `docs/goals/electron-rewrite-port/notes/artifacts/T010-performance-results.json`

Summary:

- Added typed native vault save/open dialog IPC and preload APIs.
- Wired renderer create/open forms to `Save As` and `Browse` actions.
- Added deterministic main/preload/renderer tests for dialog behavior.
- Added Playwright visual QA artifacts for locked shell, gallery, inspector, tags, categories, bulk ingest, and settings.
- Documented non-PNG/HEIC deterministic limitations and added discovery-only tests.
- Attempted Swift baseline discovery via `xcodebuild -list`; documented hard blocker because no benchmark scheme or harness is available.

Verification:

- `xcodebuild -list -project NaiVaultSwift/NaiVault.xcodeproj` passed and found only the `NaiVault` target/scheme.
- `pnpm typecheck` passed.
- `pnpm lint` passed with the existing non-fatal TanStack Virtual warning in `src/renderer/src/components/gallery-view.tsx`.
- `pnpm build` passed with existing native Rust dead-code warnings.
- `pnpm test:main-preload` passed: 4 files / 18 tests.
- `pnpm exec vitest run tests/renderer` passed: 4 files / 25 tests.
- `pnpm exec vitest run tests/performance tests/smoke` passed: 3 files / 5 tests after rerun once native build finished.
- `pnpm exec playwright test tests/e2e` passed: 2 tests.

Dialog evidence:

- Native dialog APIs use Electron `showSaveDialog`/`showOpenDialog`.
- Deterministic evidence is in `tests/main/ipc.test.ts`, `tests/preload/api.test.ts`, and `tests/renderer/shell.test.tsx`.
- Native modal UI automation is documented as non-deterministic outside Playwright Electron DOM control.

Remaining risks:

- Non-PNG full metadata import parity is not proven; JPG/WebP/GIF/BMP/TIFF are discovery-only and HEIC/HEIF remains platform-codec-limited.
- Swift app performance baseline is blocked by lack of local benchmark/performance harness or benchmark scheme; no Electron-over-Swift improvement is claimed.
