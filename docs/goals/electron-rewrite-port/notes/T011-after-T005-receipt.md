# T011 Phase Audit Receipt After T005

Recorded: 2026-05-15T19:05:54Z

Decision: rejected

Full outcome complete: false

Rationale: Revise phase order. `T005` is a useful native bridge slice and passed PM verification after the N-API artifact existed, but UI shell work should not start while native-dependent Vitest/app startup require a manual prior build. Add a reproducible native build/test/package script slice first. Swift fixture proof and Rust dedupe remain non-blocking but must stay queued acceptance risks.

Evidence:

- PM verification passed: typecheck, lint, Rust tests, N-API build, main/preload Vitest after artifact, and build.
- Feature parity gaps remain: renderer shell/routes, dialogs, clipboard, temp ingest folders, gallery/import/tags/categories/settings, e2e, and performance records.
- Acceptance delta since `T004`: `rust_store` moved from interface-only to partial native create/open/image/category coverage; architecture/testing improved for main/preload/native; UI shadcn policy is registered but not exercised.
- `package.json` has no native build/test script; `native/naivault-node/package.json` has no scripts; `tests/main/native-backend.test.ts` imports `NativeVaultBackend` and requires built native output.
- `.gitignore` now ignores GoalBuddy board output, native targets, and `.node` artifacts.

Next worker: `T012`

Objective: Make the native N-API bridge reproducible for clean checkout development, test, and packaging before UI shell work: add package scripts/build hooks so native artifacts are built before native-dependent tests/app startup, ensure Electron packaging includes/unpacks the `.node` output, and document/defer Swift fixture and Rust-copy risks explicitly.

Allowed files:

- `package.json`
- `pnpm-lock.yaml`
- `native/naivault-node/package.json`
- `native/naivault-node/index.js`
- `native/naivault-node/index.d.ts`
- `src/main/naivault/backend.ts`
- `electron-builder.yml`
- `electron.vite.config.ts`
- `vitest.config.ts`
- `tests/main/**/*.test.ts`
- `tests/preload/**/*.test.ts`
- `tests/fixtures/**`
- `scripts/**`

Verify:

- `rm -f native/naivault-node/*.node`
- `pnpm native:build`
- `pnpm test:main-preload`
- `cargo test --manifest-path native/naivault-node/Cargo.toml`
- `pnpm typecheck`
- `pnpm lint`
- `pnpm build`
- `pnpm build:unpack`

Stop if:

- Need `src/renderer/**` UI changes.
- Need `NaiVaultSwift/**` edits instead of fixture-risk documentation.
- Cannot make native-dependent tests pass from a missing-artifact state via repo scripts.
- Packaged app cannot load native `.node` without redesigning the loader/package layout.
- Verification fails twice for the same underlying cause.
