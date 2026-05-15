# T015 Evidence - Pre-final Acceptance Gaps

Date: 2026-05-16 WITA

## Native Vault Dialogs

Implemented typed IPC/preload APIs for vault path selection:

- `naivault:vault:select-create-path` uses Electron `dialog.showSaveDialog` with `.naivl` filtering, create-directory support, and overwrite confirmation.
- `naivault:vault:select-open-path` uses Electron `dialog.showOpenDialog` with `.naivl` filtering.
- Renderer create/open forms now expose `Save As` and `Browse` actions using the typed preload API.

Deterministic OS dialog automation is not used because native modal picker UI is outside stable Playwright Electron DOM control. Fallback evidence is deterministic:

- `tests/main/ipc.test.ts` mocks Electron dialogs and asserts save/open dialog options, selected path propagation, and cancel-to-null behavior.
- `tests/preload/api.test.ts` asserts both typed preload methods invoke their stable IPC channels.
- `tests/renderer/shell.test.tsx` asserts the create/open forms consume returned native dialog paths.

## Browser Visual QA

Playwright Electron captures visual evidence from a real temp vault seeded through the preload API:

- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/01-locked-shell.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/02-gallery-grid.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/03-inspector.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/04-tags.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/05-categories.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/06-bulk-ingest.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/07-settings.png`
- `docs/goals/electron-rewrite-port/notes/artifacts/T015-visual-qa/T015-visual-qa-report.md`

## Non-PNG and HEIC/HEIF Parity

Deterministic support remains discovery-only for non-PNG formats in this slice:

- Bulk ingest scans `png/jpg/jpeg/webp/gif/bmp/tiff/tif/heic/heif`.
- PNG with NovelAI metadata previews and imports.
- JPG/WebP/GIF/BMP/TIFF are discovered with mime type but blocked from metadata import with an explicit PNG-only message.
- HEIC/HEIF are discovered with mime type but blocked with an explicit platform-dependent codec limitation.

Evidence:

- `tests/main/import-support.test.ts` covers HEIC discovery and platform limitation.
- `tests/main/import-support.test.ts` covers JPG/WebP/GIF/BMP/TIFF/HEIF discovery-only behavior.

Acceptance impact: non-PNG/HEIC full import parity is not proven. The app does not overclaim it; it surfaces deterministic limitations.

## Swift Baseline

Attempted local Swift baseline discovery without editing `NaiVaultSwift/**`:

- `NaiVaultSwift` is a symlink to `/Users/ramaadi/XCProject/NaiVault`.
- `xcodebuild -list -project NaiVaultSwift/NaiVault.xcodeproj` succeeds and reports only one target/scheme: `NaiVault`.
- Source search found app code and performance-oriented AppKit views, but no benchmark/performance test target or script.

Hard blocker: no local, deterministic Swift performance harness or benchmark scheme is available to measure startup/open/browse/import/filter/tag/full-image workflows. No Electron-over-Swift improvement is claimed.
