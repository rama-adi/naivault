# NaiVault Electron Rewrite Porting Plan

This document tracks what must be ported from `NaiVaultSwift` into the Electron rewrite. The target app is Electron + React + TypeScript, with React Router, shadcn/ui, Tailwind, and a reactive client data layer. The Rust store code in `NaiVaultSwift/naivault_store_core` remains the source of truth for encrypted SQLite access, though the bridge/API should be cleaned up for Electron.

Performance-only Swift tweaks do not need to be ported as standalone work. The Electron rewrite is only worth doing if both the UI and the Rust backend perform materially better than the baseline Mac app for browsing, importing, filtering, tag/category navigation, and full-size image loading. Keep the user-facing behavior and data model, then optimize the Electron/Rust implementation where it improves measured responsiveness. The gallery must use `@tanstack/react-virtual`.

Modifying the Rust code is allowed and expected where it improves the Electron rewrite, as long as the result keeps full feature parity, preserves existing vault compatibility and data correctness, stays reactive from the UI's point of view, performs better than the baseline Mac app, and has a nicer developer experience for future app work.

## Source Map

- Swift shell and app state: `NaiVaultSwift/NaiVault/Views/Splash/ContentView.swift`, `NaiVaultSwift/NaiVault/Views/Splash/VaultStore.swift`, `NaiVaultSwift/NaiVault/Dependencies/VaultClient.swift`
- Rust store bridge: `NaiVaultSwift/NaiVault/NaiVaultActor.swift`, `NaiVaultSwift/naivault_store_core/src`
- Splash/unlock/create flow: `NaiVaultSwift/NaiVault/Views/Splash`
- Main navigation: `NaiVaultSwift/NaiVault/Views/Unlocked/HomeView.swift`
- Gallery and image actions: `NaiVaultSwift/NaiVault/Views/Unlocked/ImageGalleryView.swift`, `NaiVaultSwift/NaiVault/Views/AppKitUI`
- Bulk ingest: `NaiVaultSwift/NaiVault/Views/Unlocked/BulkIngestView.swift`, `NaiVaultSwift/NaiVault/Views/Unlocked/BulkIngest/BulkIngestViewModel.swift`
- Tags/categories/settings: `NaiVaultSwift/NaiVault/Views/Unlocked/TagsView.swift`, `CategoriesView.swift`, `VaultSettingsView.swift`
- NovelAI metadata parsing/import support: `NaiVaultSwift/NaiVault/Models/NovelAICommentMetadata.swift`, `NaiVaultSwift/NaiVault/Views/Shared/ImageImportSupport.swift`

## Target Architecture

Use Electron main/preload as the only privileged boundary. React should never access the filesystem or native Rust binding directly.

- Main process owns vault sessions, native module loading, file dialogs, clipboard image writes, temporary ingest folder management, and filesystem/image metadata reads.
- Preload exposes a typed `window.naivault` API for vault operations and file actions.
- Renderer uses React Router for locked/unlocked routes and nested detail routes.
- Renderer UI uses Tailwind and shadcn/ui primitives, with lucide-react icons.
- UI work should use the shadcn workflow/skill and available shadcn components first. Do not build a custom control when an appropriate shadcn component exists and can be composed or lightly styled.
- Data should be reactive: mutations invalidate/refetch affected queries and visible UI updates without manual full-window reloads.

Acceptance criteria:

- App boots into a locked splash route when no vault session exists and into the unlocked shell after create/open.
- Renderer can be reloaded without losing the main-process vault session unless the user locks/closes it.
- All privileged operations are reachable only through typed preload APIs.
- TypeScript types exist for `VaultSession`, thumbnail pages, thumbnails, captions, categories, full images, metadata, filters, and import previews.
- `pnpm typecheck`, `pnpm lint`, and `pnpm build` pass.

## Agent Execution Model

The implementation should be run as a delegated multi-agent project. The main agent should act as coordinator only: it owns the overall plan, decomposes the work, dispatches focused subagents, reviews their receipts/patches, resolves integration conflicts, and verifies final acceptance criteria. The main agent should avoid doing feature implementation directly except for small integration fixes, unblockers, or final polish that cannot be safely delegated.

Use the GoalBuddy subagent roles explicitly:

- `goal_scout`: use for read-only mapping tasks, source discovery, dependency/API inventory, Swift feature tracing, Rust behavior analysis, and test gap discovery. Scouts should return compact evidence receipts, not implementation plans.
- `goal_worker`: use for bounded implementation tasks with clear ownership, allowed files, verification commands, and expected receipts. Workers should edit files directly in their assigned scope and avoid touching unrelated work.
- `goal_judge`: use as the skeptical review gate before major phase transitions, after worker patches land, before declaring acceptance criteria complete, and whenever scope/reliability/performance tradeoffs are unclear.

Suggested delegation boundaries:

- Rust/native bridge subagent: Rust crate cleanup, Node/Electron binding, binary payload handling, store tests.
- Main/preload API subagent: Electron main process session lifecycle, dialogs, clipboard, filesystem, typed preload contract.
- App shell subagent: React Router, locked/unlocked route guards, sidebar layout, settings.
- Gallery subagent: virtualized thumbnail grid, gallery mode, selection, shortcuts, context menus.
- Import/ingest subagent: single-image import, metadata extraction, thumbnail generation, bulk ingest.
- Tags/categories subagent: category management, tag browser, filters, inspector assignment flows.
- QA/polish subagent: performance measurements, smoke tests, UI consistency, acceptance checklist verification.

Acceptance criteria:

- The work is split into independently reviewable subagent tasks with clear ownership and non-overlapping write scopes where practical.
- Each subagent returns changed files, verification run, remaining risks, and any contract assumptions.
- The main agent maintains a live integration checklist and verifies that cross-cutting behavior still works after merging subagent work.
- The main agent only implements direct changes when they are small, cross-cutting integration fixes or necessary to unblock/reconcile delegated work.

## Rust Store Port

Keep the Rust SQLite/encryption implementation, but expose it in a cleaner Electron-friendly form. The current Rust API supports:

- `create(path, lockMode, masterPassword?)`
- `unlock(path, masterPassword?)`
- `close(handle)`
- `insertImage(imageID?, metadataJSON, imageType, imageBytes, thumbnailBytes, createdAt?)`
- `deleteImage(id)`
- `addCategory(title)`
- `deleteCategory(id)`
- `assignImageToCategory(imageID, categoryID)`
- `loadThumbnails(limit, offset)`
- `loadThumbnailsByCategoryID(categoryID, limit, offset)`
- `loadCategories()`
- `loadCaptions()`
- `loadFullImage(id)`

Needed cleanup:

- Prefer a Node-native wrapper around the Rust crate instead of leaking C-style handle details into renderer code.
- Preserve the existing encrypted SQLite schema and migration behavior.
- Return binary image/thumbnail data efficiently. Avoid base64 for large full-size image payloads where practical.
- Normalize errors into stable codes/messages for the UI.
- Make session lifecycle explicit: one active session, close on lock/app quit, reject calls after close.
- It is acceptable to change Rust APIs, query shape, pagination strategy, indexes, serialization, and binary transport when doing so improves feature parity, reactivity, performance, or developer experience, provided the public Electron behavior and existing vault compatibility remain intact.

Acceptance criteria:

- Existing `.naivl` vault files created by the Swift app can be opened.
- New open-mode and password-protected vaults can be created and reopened.
- Wrong password, missing password, unexpected password, missing file, invalid vault, and closed-session calls produce useful UI errors.
- Image/category/caption data round-trips through the Electron app and remains readable by the Rust store.
- Rust bridge tests cover create/open, password unlock failure, insert/load/delete image, add/delete category, category assignment, captions, pagination, and full-image loading.
- Rust changes do not break reactive invalidation/refetch behavior in the Electron UI after imports, deletes, category changes, or tag resync.
- Rust APIs are easier to consume from Electron than the Swift-era FFI shape: typed request/response contracts, stable error codes, clear session semantics, and minimal caller-side data massaging.

## Performance Requirements

The Electron rewrite should outperform the baseline Swift/Mac app in normal usage, not merely match it. This applies to both sides of the app: renderer UI responsiveness and Rust/backend data operations. If either side is not materially faster, the rewrite has not met its goal.

Performance priorities:

- Faster perceived startup from launch to actionable splash screen.
- Faster vault open/create feedback and no renderer blocking during Rust or filesystem work.
- Faster thumbnail browsing on large vaults through virtualized rendering and efficient payloads.
- Faster filter/sort/category/tag transitions through memoized/reactive derived data or backend-supported queries where useful.
- Faster full-size image load path with binary transfer and cancellation/stale-result handling.
- Bulk ingest should avoid freezing the renderer while scanning, parsing metadata, generating thumbnails, and inserting images.
- Rust/backend operations should improve query latency, payload size, binary transfer cost, pagination behavior, and ingest throughput compared with the Swift-era Rust bridge and usage pattern.

Acceptance criteria:

- Define baseline measurements against the current Mac app before or during implementation.
- Electron smoke/performance checks include startup, open vault, initial thumbnail render, scroll smoothness on a large vault, filter application, tag selection, full-size image load, single import, and bulk ingest.
- Rust/backend benchmarks cover create/open, thumbnail page load, category-filtered thumbnail load, caption/category load, full-image load, image insert, image delete, category assignment, and bulk ingest loops.
- Thumbnail grid keeps scrolling responsive with large image counts because only visible rows/items are mounted.
- Long-running Rust/filesystem/image work runs off the renderer thread and exposes progress/loading state.
- Performance changes must not trade away correctness, existing vault compatibility, or reactive UI updates.
- Performance results are recorded in the repo so regressions can be detected later.

## Test Coverage Requirements

The Swift app has no meaningful test coverage, so the rewrite must not inherit that risk. The Electron rewrite needs full practical test coverage across Rust, Electron main/preload, React UI behavior, and end-to-end workflows.

Required coverage:

- Rust unit/integration tests for schema initialization/migration, encryption/decryption, open/password lock modes, metadata extraction into captions, category CRUD, image CRUD, pagination, filtering helpers, binary full-image loading, and error cases.
- Rust compatibility tests using at least one vault fixture created by the Swift app.
- Main-process/preload tests for typed API contracts, session lifecycle, dialog result handling, clipboard writes, temp folder creation/cleanup, filesystem scans, and error normalization.
- Renderer tests for route guards, sidebar navigation, gallery filters, selection state, inspector behavior, import preview states, category management, tags, and settings.
- End-to-end tests for create vault, open vault, import image, browse gallery, copy image, assign category, delete image, create/delete category, tag browsing, bulk ingest, and lock vault.
- Performance/benchmark tests for both renderer and Rust/backend critical paths.

Acceptance criteria:

- Every user-facing feature listed in this document has automated coverage at the most appropriate layer.
- Critical Rust store behavior has direct tests rather than relying only on UI tests.
- React components with branching states have tests for loading, empty, success, error, and disabled states where applicable.
- End-to-end tests run against a realistic seeded vault fixture and verify actual persisted state after mutations.
- CI runs typecheck, lint, Rust tests, renderer tests, main/preload tests, end-to-end smoke tests, and performance checks or benchmark baselines.
- No feature is considered ported until its acceptance criteria and corresponding tests are implemented.

## Routing And Shell

Mirror the Swift structure without changing the information architecture too much:

- Locked route: splash screen with actions for "Open Existing Vault" and "Create New Vault".
- Create route/dialog: security mode, password field when needed, file save dialog for `.naivl`.
- Unlock route/dialog: file picker for `.naivl`, default vault location fallback, security mode, password field when needed.
- Unlocked layout: left sidebar with sections:
  - Vault: All Items, Bulk Ingest, All Tags, Manage Categories
  - Categories: dynamic category list
  - Settings: Vault Settings
- Detail routes:
  - `/items`
  - `/bulk-ingest`
  - `/tags`
  - `/categories`
  - `/categories/:categoryId`
  - `/settings`

Acceptance criteria:

- The sidebar structure and route destinations match the Swift app.
- Category sidebar links update when categories are created/deleted.
- Locked users cannot navigate into unlocked routes.
- Locking the vault returns to splash and clears sensitive renderer state.
- Layout remains recognizable from Swift but visually more polished: better spacing, clearer empty states, consistent shadcn controls, no major structural redesign.

## Vault Create/Open/Lock

Port `VaultStore` behavior:

- Default vault path equivalent to the user's documents folder with `naivault.naivl`.
- Select/open an explicit `.naivl` file.
- Create an open vault or password-protected vault.
- Password validation before create/open.
- Busy/status states for create/open/lock.
- Clear password and loaded data on lock.

Acceptance criteria:

- User can create an open vault and lands in the unlocked app.
- User can create a password-protected vault and must provide the password to reopen it.
- User can open an existing vault from a file dialog.
- User can fall back to the default vault path from the open screen.
- User can lock the vault from settings, and categories/captions/thumbnails/full images are cleared from renderer state.

## Gallery: All Items And Categories

Port `ImageGalleryView`, `ThumbnailGridView`, `GalleryView`, `CategoryGalleryView`, and shared gallery actions.

Required views:

- Thumbnail grid mode.
- Gallery mode with large image preview and horizontal thumbnail strip.
- Category-specific gallery using the same component with a category filter.
- Loading, no images, and no filter matches states.
- Inspector side panel for selected image.

Required behavior:

- Load thumbnails paginated from Rust, preserve created-at ordering, and support category filtering.
- Use `@tanstack/react-virtual` for the thumbnail grid.
- Use virtualization/windowing for the gallery thumbnail strip when useful.
- Select single image in gallery mode.
- Support multi-select in grid mode.
- Keyboard shortcuts:
  - `Cmd/Ctrl+A` selects all thumbnails in grid mode.
  - `Cmd/Ctrl+C` copies selected/current full-size image(s).
  - `Cmd/Ctrl+Backspace` or platform delete shortcut deletes selected/current image(s).
  - Left/right arrows navigate gallery mode.
- Context menu for copy, add to category, and delete.
- Copy writes the full-size image to the OS clipboard and shows a temporary "Copied full-size image" overlay.
- Delete removes images from the vault, clears stale selection/cache, and refreshes visible data.
- Assign category updates thumbnail/category state and inspector state.

Acceptance criteria:

- All Items displays every imported image in thumbnail mode.
- Category pages display only images assigned to that category.
- Grid scrolling remains smooth with large vaults and only renders visible rows/items through `@tanstack/react-virtual`.
- Selection survives filter/sort changes when the selected image remains visible.
- Copy, delete, and assign category work from toolbar/context menu/keyboard where applicable.
- Full-size gallery image loads on selection and shows a loading state while pending.
- Empty, loading, and no-match states match the Swift app's behavior with improved styling.

## Gallery Filters And Sorting

Port `GalleryFilters` and `GalleryFilterMenu`.

Filter/sort options:

- Sort: newest first, oldest first, caption A-Z, caption Z-A.
- Created within: any time, last 24 hours, last 7 days, last 30 days, last 365 days.
- Category mode: any, categorized only, uncategorized only, in selected any, in selected all.
- Selected category set.
- Reset filters.

Acceptance criteria:

- Filters produce the same results as Swift for the same thumbnail data.
- Active filters are visible in the UI and can be reset in one action.
- No-match state appears when filters hide all images.
- Sort order is applied consistently in All Items, category galleries, and tag detail galleries.

## Image Import

Port single-image import from `HomeViewModel`, `ImagePreviewSheet`, and `ImageImportSupport`.

Required behavior:

- Upload button appears on All Items.
- File picker accepts PNG for the single-image flow, matching Swift.
- Read image bytes, extract PNG NovelAI `Comment` or PNG description JSON, parse metadata, and extract created timestamp from EXIF/TIFF or filesystem fallback.
- Show import preview sheet/dialog with image preview and metadata summary.
- Save generates a PNG thumbnail and inserts full image, thumbnail, metadata JSON, image type, and created timestamp into Rust.
- Gallery and tags refresh after save.

Acceptance criteria:

- PNG with NovelAI metadata can be previewed and saved.
- PNG without metadata cannot be saved and shows a clear metadata missing state.
- Preview shows prompt, negative prompt, seed, steps, width, height, sampler, and CFG scale when present.
- Saved image appears in All Items without restarting.
- Captions/tags are created from metadata exactly through the Rust store.

## Bulk Ingest

Port `BulkIngestView` and `BulkIngestViewModel`.

Required behavior:

- Start screen explains the flow and creates a temporary `UPLOAD IMAGES HERE` folder.
- Open the upload folder in the OS file manager.
- Refresh scans the upload folder recursively.
- Supported scan extensions: `png`, `jpg`, `jpeg`, `webp`, `gif`, `bmp`, `tiff`, `heic`, `heif`.
- Table/list shows preview, relative name, metadata status, and prompt preview.
- Category selection bar supports selecting/clearing all categories and individual category chips.
- Ingest only files with metadata.
- Generate thumbnails and insert images into Rust.
- Assign selected categories to each imported image.
- Show ingest progress and disable conflicting controls while ingesting.
- Cleanup temporary upload folder on completion and when leaving the flow.

Acceptance criteria:

- Nested folders are scanned recursively and sorted by path.
- Files without metadata remain visible as missing/invalid and are skipped during ingest.
- Progress increments per attempted valid image.
- Selected categories are assigned to each successfully imported image.
- After ingest, All Items, Tags, and category pages reflect the imported images.
- Temporary folder is deleted after cleanup.

## Tags

Port `TagsView` and `TagDetailView`.

Required behavior:

- Sidebar list of captions grouped by caption type.
- Caption type labels/icons:
  - `generic` -> "Generic Tags"
  - `chara` -> "Character Tags"
  - default -> capitalized type + " Tags"
- Search tags by text.
- Show per-tag image counts.
- Auto-select first valid tag when selection is missing.
- Toggle tag sidebar visibility.
- Detail header shows selected tag text and image count.
- Detail area supports thumbnail mode, gallery mode, filters, inspector, copy, delete, and assign category.
- Resync Tags reloads captions and thumbnails from the vault.

Acceptance criteria:

- Tags appear after importing images with NovelAI metadata.
- Search filters the tag list case-insensitively.
- Selecting a tag shows all images linked to that caption.
- Image counts match the number of linked thumbnails.
- Deleting an image refreshes tag counts and removes unused captions through the store.
- Resync rebuilds tag index without app reload.

## Categories

Port `CategoriesView` and category management behavior.

Required behavior:

- Add category form with trimmed non-empty title validation.
- Category list with title and ID.
- Delete category with confirmation.
- Status/busy feedback.
- Deleting a category removes assignments but does not delete images.

Acceptance criteria:

- Empty title cannot be submitted.
- Added category appears in Manage Categories, sidebar, filter menus, inspector assignment controls, context menus, and bulk ingest category selection.
- Deleting a category removes it everywhere and refreshes affected galleries.
- Images formerly in a deleted category remain in All Items.

## Inspector

Port `ImageInspectorView`.

Required sections:

- Info: created timestamp and relative time, or "Unknown".
- Captions/Tags:
  - Generic chips from linked generic captions, falling back to split `baseCaption`.
  - Character chips from linked `chara` captions.
- Categories:
  - Assigned category list.
  - Assign category controls for unassigned categories.
  - Pending state per assignment.
- NovelAI Comment:
  - Prompt and negative prompt when metadata is available.
  - Empty metadata state when unavailable.

Acceptance criteria:

- Inspector opens from All Items, category gallery, and tag detail.
- Inspector follows the current selection and clears when selection is deleted.
- Assigning a category from the inspector updates the current thumbnail and all category-dependent UI.
- Metadata is parsed from the full-size image on demand when not already available.

## Metadata Model

Port the `NovelAICommentMetadata` TypeScript model.

Required fields include the Swift model's basic generation parameters, reference images, director references, V4 prompts, sampler configuration, ControlNet, LoRA, advanced settings, stream/version fields, `uc`, request type, signed hash, and extra passthrough fields.

Acceptance criteria:

- JSON keys match the NovelAI comment JSON snake_case fields used by Swift.
- Parser tolerates unknown fields and partial metadata.
- Import preview and inspector can read at least prompt, negative prompt, seed, steps, width, height, sampler, and CFG scale.
- V4 base/character captions remain compatible with Rust caption extraction.

## Settings

Port `VaultSettingsView`.

Required behavior:

- Show vault file location/name.
- Show status as unlocked/locked.
- Show lock mode as open or password protected.
- Lock Vault action closes the session.

Acceptance criteria:

- Settings reflects the active vault path and lock mode.
- Lock Vault is disabled when no vault is open.
- Locking returns to the splash flow and clears renderer state.

## Design Requirements

Preserve structure, improve polish:

- Keep the split sidebar/detail layout.
- Keep the two gallery modes.
- Keep the same core screen set and task flow.
- Use shadcn/ui controls for buttons, dialogs, dropdown menus, context menus, forms, tables, scroll areas, sheets, separators, badges/chips, and tooltips.
- Before making any custom UI primitive, check the available shadcn component set and use that component first when it fits the interaction.
- Use Tailwind for layout and responsive styling.
- Use lucide-react icons.
- Prefer dense, work-focused UI over a marketing-style redesign.

Acceptance criteria:

- A user familiar with the Swift app can identify every screen and workflow.
- Visual hierarchy, spacing, empty states, and dialogs are cleaner than the Swift prototype.
- UI primitives are mostly shadcn-provided or shadcn-composed; custom primitives are documented by exception when shadcn does not cover the needed interaction.
- No toolbar/action text wraps badly at normal desktop window sizes.
- The UI supports keyboard and pointer workflows for gallery actions.

## Explicit Non-Goals For Initial Port

- Do not port Swift-only AppKit implementation details.
- Do not port macOS 26 Liquid Glass conditionals.
- Do not port the "Performance > Fast Metadata Path" toggle as a required feature.
- Do not prioritize extra runtime image prefetch/cache tuning beyond what is needed for correctness and basic responsiveness.
- Do not redesign the information architecture.

## Suggested Implementation Order

1. Rust native wrapper and typed preload API.
2. Vault create/open/lock state and React Router shell.
3. Category/caption loading and sidebar.
4. All Items thumbnail gallery with `@tanstack/react-virtual`.
5. Single-image import and save.
6. Full-size gallery mode, copy/delete/category assignment, context menus, shortcuts.
7. Inspector and metadata parsing.
8. Filters/sorting.
9. Category gallery routes.
10. Manage Categories.
11. Tags browser and tag detail gallery.
12. Bulk ingest.
13. Settings, route guards, polish, and end-to-end verification.

## Final Acceptance Checklist

- A Swift-created vault can be opened and browsed in Electron.
- Electron can create open and password-protected vaults.
- Single image import works and creates captions/tags.
- Bulk ingest works recursively and assigns selected categories.
- All Items, category pages, and tags show the correct image sets.
- Thumbnail grid uses `@tanstack/react-virtual`.
- Gallery mode supports full-size viewing, left/right navigation, copy, delete, and category assignment.
- Inspector shows created date, tags, categories, assignment controls, and NovelAI prompt/negative prompt.
- Filters and sorting work across gallery contexts.
- Category creation/deletion propagates through sidebar, filters, context menus, inspector, and bulk ingest.
- Locking the vault clears sensitive state and returns to splash.
- Main/preload/renderer boundaries are typed and no privileged API is exposed directly to React.
- Typecheck, lint, build, Rust tests, and Electron smoke tests pass.
