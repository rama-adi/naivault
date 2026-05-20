# T002 Scout Receipt

Recorded: 2026-05-15T18:36:12Z

Result: done

Summary: Swift workflow tracing found the core parity targets for create/open/lock, shell routes, gallery/tag/category/settings flows, import, bulk ingest, and store CRUD. Important nuance remains: Swift keeps a broad NovelAI metadata schema and strict parser path while Rust indexing currently reduces metadata to caption fields. Other parity details include local filtering behavior, security-scoped file access semantics, thumbnail/full-image cache and prefetch behavior, copy overlays, confirmation/progress semantics, and missing fixture/benchmark needs.

Evidence:

- `NaiVaultSwift/NaiVault/Dependencies/VaultClient.swift`: `live.create` and `live.unlock` delegate into `NaiVaultActor` initializers and expose async session operations.
- `NaiVaultSwift/NaiVault/Views/Splash/VaultStore.swift`: `closeVault` resets session, clears vault URL/password/category fields/categories/captions, invalidates cached thumbnails, and closes the session.
- `NaiVaultSwift/NaiVault/Views/Splash/VaultStore.swift`: default vault fallback is Documents `naivault.naivl`; create/unlock respect lock mode and explicit or default URL.
- `NaiVaultSwift/NaiVault/Views/Splash/ContentView.swift` and `NaiVaultSwift/NaiVault/Views/Unlocked/HomeView.swift`: sidebar routes for items, bulk ingest, tags, categories, settings, and selected category detail.
- `NaiVaultSwift/NaiVault/Views/Unlocked/ImageGalleryView.swift`: thumbnail/grid/full modes, inspector toggle, copy overlay, debounced full-image load, on-demand metadata decode, and adjacent prefetch.
- `NaiVaultSwift/NaiVault/Views/Unlocked/BulkIngest/BulkIngestViewModel.swift`: temp folder named `UPLOAD IMAGES HERE`, recursive extension scan, refresh/ingest-only-valid flow, category chip assignment, cleanup on exit.
- `NaiVaultSwift/NaiVault/Views/Unlocked/TagsView.swift`: case-insensitive search, caption-type grouping labels/icons, auto-selection, resync rebuild, tag detail gallery and inspector actions.
- `NaiVaultSwift/NaiVault/Views/Shared/ImageImportSupport.swift`: metadata extraction checks PNG `Comment`, then PNG description JSON; created timestamp prefers EXIF/TIFF DateTime then file attributes fallback.
- `NaiVaultSwift/NaiVault/Models/NovelAICommentMetadata.swift`: broad strict `Codable` model for NovelAI generation, prompt, sampler, LoRA, ControlNet, and related fields.
- `NaiVaultSwift/naivault_store_core/src/metadata.rs`: Rust parser inputs are prompt and `prompt_structure.caption` with base and character captions; token split is comma/lowercase/trim.
- `NaiVaultSwift/naivault_store_core/src/schema.rs`, `store.rs`, and `ffi.rs`: encrypted schema with vault metadata lock mode, key wrapping, created-at migration/backfill, thumbnail pagination, category/caption tables, and Swift-era FFI pointer/string contracts.

Facts:

- Rust pagination currently exposes `limit` and `offset`, with category-specific load by category ID; rich sort/filter APIs are not present.
- Rust tag/caption model deduplicates by lowercase hash.
- Rust image deletion removes orphan captions.
- Rust supports open/password modes with explicit missing/unexpected/password-not-expected errors.
- Single-image Swift import is PNG-only; bulk ingest scans png, jpg, jpeg, webp, gif, bmp, tiff, heic, and heif.
- No local compatibility fixture set or benchmark harness was found by the Scout.

Nuances to preserve or decide:

- Electron should preserve Swift-compatible vault behavior while likely replacing macOS security-scoped URL details with Electron-appropriate platform handling.
- Metadata parity must include the full TypeScript NovelAI model, while Rust indexing can continue using the reduced caption extraction contract if stored metadata remains intact.
- Client-side filters/sorts may be acceptable initially because Swift did them locally, but large-vault performance may later justify backend query support.
- Fast metadata path toggle is an explicit non-goal, but on-demand metadata parsing behavior still matters.

Fixture and benchmark needs:

- Create/open failure matrix, KDF/lock-mode corruption cases, metadata variants, mixed tags, duplicate captions, pagination over 1000 thumbnails, category assignment/deletion, and orphan caption cleanup.
- Startup/open, first paint, large thumbnail scrolling, filter application, full image decode/copy, single import, and bulk ingest throughput.
