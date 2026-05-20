# T008 Worker Receipt - Import And Bulk Ingest

Date: 2026-05-16 04:12:37 WITA

Result: done

Changed files:

- `src/shared/errors.ts`
- `src/shared/types.ts`
- `src/main/naivault/import-support.ts`
- `src/main/naivault/ipc.ts`
- `src/main/naivault/session.ts`
- `src/preload/index.ts`
- `src/renderer/src/App.tsx`
- `src/renderer/src/routes/bulk-ingest.tsx`
- `src/renderer/src/components/ui/table.tsx`
- `src/renderer/src/components/ui/progress.tsx`
- `src/renderer/src/components/ui/checkbox.tsx`
- `tests/main/import-support.test.ts`
- `tests/preload/api.test.ts`
- `tests/renderer/gallery.test.tsx`
- `tests/renderer/shell.test.tsx`
- `tests/renderer/import-ingest.test.tsx`

Summary:

- Added typed main/preload APIs for single-image import and bulk ingest.
- Added deterministic PNG NovelAI metadata extraction for PNG `Comment` and description JSON.
- Added import preview/save path through the existing native `insertImage` backend.
- Added temp upload folder creation/open/recursive scan/cleanup, valid-only bulk ingest, category assignment, and progress state.
- Added the bulk ingest route and single import dialog using shadcn UI components.
- Added main/preload and renderer tests for metadata parsing, bulk scan, API surface, single import, missing metadata, bulk ingest, category assignment, and cleanup.

Verification:

- `pnpm typecheck` passed.
- `pnpm lint` passed with the existing non-fatal TanStack Virtual warning in `src/renderer/src/components/gallery-view.tsx`.
- `pnpm build` passed.
- `pnpm test:main-preload` passed: 4 files / 13 tests.
- `pnpm exec vitest run tests/renderer` passed: 3 files / 17 tests.

Shadcn/UI evidence:

- Worker loaded the repo shadcn skill before UI changes.
- Worker used shadcn Dialog, Table, Progress, Checkbox, Badge, Button, Tooltip, Empty, Card, and ScrollArea primitives for import and ingest UI.
- Custom primitive exception: category chips use a native button wrapping shadcn Badge because no installed shadcn chip-toggle primitive covers that interaction.

Remaining risks:

- HEIC/HEIF files are recursively discovered and clearly marked, but deterministic metadata preview/import is not enabled; behavior is documented as platform-dependent.
- Thumbnail generation currently keeps deterministic test behavior by passing stable image/thumbnail payloads through native insert for supported preview data; broader format-specific thumbnail resizing still needs final parity/performance validation.
- Import flow now covers PNG metadata as required for single-image import, while non-PNG bulk candidates remain visible and skipped when metadata is unavailable.
