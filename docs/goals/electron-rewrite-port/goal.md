# NaiVault Electron Rewrite Port

## Objective

Port the NaiVault Swift app into the Electron + React + TypeScript rewrite as a delegated GoalBuddy project, preserving vault compatibility and user-facing behavior while improving renderer and Rust/backend responsiveness.

## Original Request

Prepare a delegated multi-agent GoalBuddy plan for the NaiVault Electron rewrite port from `NaiVaultSwift`, using the supplied source map, target architecture, feature list, performance requirements, and test coverage requirements.

## Intake Summary

- Input shape: `existing_plan`
- Audience: NaiVault maintainer and future app users
- Authority: `requested`
- Proof type: `test`, `demo`, `metric`, `artifact`, `review`
- Completion proof: Electron app opens Swift-created vaults, creates/reopens open and password-protected vaults, supports import/bulk ingest/gallery/tags/categories/settings workflows, records performance results, and passes `pnpm typecheck`, `pnpm lint`, `pnpm build`, Rust tests, renderer/main/preload tests, Electron smoke tests, and performance checks.
- Likely misfire: GoalBuddy could produce planning artifacts or isolated UI/backend pieces while missing the required delegated execution model, Swift feature parity, vault compatibility, performance evidence, or full test coverage.
- Blind spots considered: existing Electron rewrite state is unknown; native Node/Rust binding strategy may already exist or need selection; Swift-compatible vault fixtures and performance baselines may be missing; large-vault test data may need to be generated; multiple workers must avoid overlapping write scopes.
- Existing plan facts: preserve the Rust encrypted SQLite store as source of truth; Electron main/preload is the privileged boundary; renderer uses React Router, shadcn/ui, Tailwind, lucide-react, reactive data, and `@tanstack/react-virtual`; implementation should be delegated through GoalBuddy Scout/Judge/Worker roles; performance-only Swift tweaks are non-goals; all feature and acceptance criteria from the user-provided porting plan must be validated and executed.

## Goal Kind

`existing_plan`

## Current Tranche

Validate and operationalize the provided porting plan, then continuously execute safe verified implementation slices until the full Electron rewrite acceptance checklist is complete. The first phase must map the current repo without editing implementation files, validate existing app/Rust state against the supplied plan, and let Judge choose the largest safe first implementation slice with explicit file ownership, verification, and stop conditions.

## Non-Negotiable Constraints

- The main `/goal` PM coordinates, decomposes, dispatches subagents, reviews receipts, resolves integration conflicts, and verifies acceptance criteria.
- Use GoalBuddy roles explicitly: `goal_scout` for read-only mapping, `goal_worker` for bounded writes, and `goal_judge` for skeptical gates.
- Do not let React access filesystem APIs or native Rust bindings directly; privileged operations go through Electron main/preload and typed `window.naivault`.
- Preserve compatibility with existing `.naivl` vaults created by the Swift app.
- Keep encrypted SQLite data correctness and Rust store behavior as source of truth.
- Improve measured responsiveness for startup, open/create, thumbnail browsing, filters/tags/categories, full-size image loading, and ingest.
- Gallery grid must use `@tanstack/react-virtual`.
- Use shadcn/ui controls first when appropriate; keep the split sidebar/detail layout and Swift-recognizable workflow.
- Every user-facing feature needs appropriate automated coverage and final verification.
- Performance results must be recorded in the repo.

## Acceptance Coverage Register

The detailed machine-readable checklist lives in `state.yaml` under `acceptance_register`. Every Scout, Worker, Judge, and final audit must treat it as required scope, not background context.

Coverage domains:

- Delegation model: PM coordinator role, explicit GoalBuddy Scout/Worker/Judge usage, receipts, non-overlapping write scopes, and phase/final Judge gates.
- Source map: Swift splash, shell, vault client, Rust actor/store, gallery/AppKit actions, bulk ingest, tags, categories, settings, metadata, and shared import support.
- Architecture: Electron main/preload privileged boundary, typed `window.naivault`, React Router routes, shadcn/Tailwind/lucide UI, reactive data, session persistence across renderer reload, and required TypeScript contracts.
- Rust store: Swift vault compatibility, cleaned Electron-friendly Node wrapper, efficient binary transport, stable error codes, explicit one-session lifecycle, and direct Rust tests for store behavior.
- Performance: measured improvement over Swift baseline, virtualized gallery with `@tanstack/react-virtual`, renderer non-blocking long work, Rust/backend benchmarks, smoke measurements, and recorded results.
- Testing: Rust, main/preload, renderer, E2E, CI, and performance coverage for every user-facing feature.
- Routes and shell: locked splash, create/open/unlock flows, default vault path, sidebar sections, dynamic category links, route guards, settings, and lock state clearing.
- Gallery: all items/category/tag contexts, thumbnail and gallery modes, pagination, created-at order, empty/loading/no-match states, multi-select/single-select, keyboard shortcuts, context menus, copy/delete/assign category, stale selection/cache clearing, and inspector updates.
- Filters and sorting: sort modes, time windows, category modes, selected category set, one-action reset, active filter visibility, and consistency across gallery contexts.
- Import and bulk ingest: PNG single import, NovelAI metadata parsing, preview/save validation, thumbnail generation, recursive multi-format ingest, temp folder lifecycle, category chip selection, progress, skip invalid files, and post-ingest refresh.
- Tags/categories/inspector: grouped/searchable tag sidebar, image counts, auto-selection, resync, category CRUD propagation, delete semantics, inspector sections, category assignment pending state, and on-demand metadata parsing.
- Metadata/settings/design: full TypeScript NovelAI metadata model, unknown-field tolerance, V4 compatibility, vault settings, dense work-focused shadcn UI, keyboard/pointer workflows, and explicit non-goals.

Final completion requires a Judge or PM audit that maps receipts and verification output back to every coverage domain above and to the acceptance criteria in `state.yaml`.

## Stop Rule

Stop only when a final audit proves the full original outcome is complete.

Do not stop after planning, discovery, or Judge selection if a safe Worker task can be activated.

Do not stop after a single verified Worker package while the broader Electron rewrite still has safe local follow-up work. Advance the board to the next highest-leverage safe Worker package and continue unless a phase, risk, rejected-verification, ambiguity, or final-completion review is due.

Do not create one Worker/Judge pair per repeated route, component, Rust method, or test. Put repeated same-shape work into coherent packages and review the package as a whole.

Do not stop because a slice needs owner input, credentials, production access, destructive operations, or policy decisions. Mark that exact slice blocked with a receipt, create the smallest safe follow-up or workaround task, and continue all local, non-destructive work that can still move the goal toward the full outcome.

## Slice Sizing

Safe means bounded, explicit, verified, and reversible. It does not mean tiny.

A good task is the largest safe useful slice: a working bridge path, shell route set, gallery vertical slice, import path, tags/categories workflow, test/performance harness, or integration milestone.

Worker tasks must finish the whole assigned slice. Judge tasks should review phase boundaries, high-risk contracts, rejected verification, ambiguity, and final completion rather than every small edit.

## Canonical Board

Machine truth lives at:

`docs/goals/electron-rewrite-port/state.yaml`

If this charter and `state.yaml` disagree, `state.yaml` wins for task status, active task, receipts, verification freshness, and completion truth.

## Run Command

```text
/goal Follow docs/goals/electron-rewrite-port/goal.md.
```

## PM Loop

On every `/goal` continuation:

1. Read this charter.
2. Read `state.yaml`.
3. Run the bundled GoalBuddy update checker when available and mention a newer version without blocking.
4. Re-check the supplied existing plan, likely misfire, non-goals, performance requirements, and test requirements.
5. Work only on the active board task.
6. Assign Scout, Judge, Worker, or PM according to the task, using GoalBuddy subagent roles when spawning.
7. Write a compact task receipt.
8. Update the board.
9. If safe local work remains, choose the next largest reversible Worker package and continue unless blocked.
10. Record external issues, PRs, or follow-up suggestions as supporting artifacts only; `state.yaml` remains authoritative.
11. Review at phase, risk, rejected-verification, ambiguity, or final-completion boundaries.
12. Finish only with a Judge/PM audit receipt that maps receipts and verification back to the original user outcome and records `full_outcome_complete: true`.
