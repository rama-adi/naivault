# T003 Judge Receipt

Recorded: 2026-05-15T18:36:12Z

Decision: approve_next

Full outcome complete: false

Rationale: Revise first phase sizing. Scout evidence shows the repo lacks both typed preload and native Rust bridge. The safest useful first Worker is the typed Electron boundary and main/preload contract, without choosing a native binding strategy yet. This preserves the implementation order by establishing the required privileged API before renderer work and before the riskier Rust wrapper phase.

Evidence:

- `T001`: Electron rewrite is starter scaffold; main/preload only expose ping/window.api and no `window.naivault`.
- `T001`: package has typecheck/lint/build but no test/e2e/perf harness.
- `T002`: Swift behavior requires session close clearing, default vault fallback, lock modes, normalized password errors, metadata/caption contracts, and temp ingest lifecycle.
- `goal.md` and `state.yaml`: renderer must not access filesystem/native Rust directly; main/preload typed boundary is non-negotiable.

Next allowed task: `T004`

Objective: Implement the typed Electron main/preload boundary foundation: define shared NaiVault API/types/errors, expose typed `window.naivault` from preload, register main IPC/session lifecycle handlers behind a `VaultBackend` interface with normalized `not_implemented`/`closed_session` errors, and add main/preload contract tests. Do not implement renderer workflows or Rust/native binding in this phase.

Allowed files:

- `src/main/index.ts`
- `src/main/naivault/**/*.ts`
- `src/preload/index.ts`
- `src/preload/index.d.ts`
- `src/shared/**/*.ts`
- `tests/main/**/*.test.ts`
- `tests/preload/**/*.test.ts`
- `vitest.config.ts`
- `package.json`
- `pnpm-lock.yaml`
- `tsconfig*.json`

Verify:

- `pnpm typecheck`
- `pnpm lint`
- `pnpm build`
- `pnpm exec vitest run tests/main tests/preload`

Stop if:

- Need files outside allowed files, including `src/renderer/**`, `native/**`, or `NaiVaultSwift/**`.
- Need to choose or install a native Rust binding strategy to complete the slice.
- API shape conflicts with `acceptance_register` architecture/rust_store or T002 Swift behavior evidence.
- Cannot keep filesystem/native access restricted to main/preload.
- Verification fails twice for the same underlying cause.

Domains covered:

- Architecture: typed `window.naivault`, privileged boundary, session lifecycle contract, normalized errors.
- Testing: initial main/preload contract test harness.
- Rust store: interface contract only, no native implementation.

Domains deferred:

- Rust store native wrapper and Swift vault compatibility tests.
- Routes shell and create/open/lock UI.
- Gallery and filters/sorting.
- Import and bulk ingest.
- Tags/categories/inspector.
- Metadata/settings/design UI/model depth.
- Performance and e2e coverage.

Parallel safety: no parallel Worker now. `T004` owns shared package/config plus main/preload/shared API files, so parallel work would likely overlap dependency and contract surfaces.
