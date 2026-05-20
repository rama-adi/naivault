# T012 Worker Receipt

Recorded: 2026-05-15T19:18:48Z

Result: done

Summary: Added reproducible native build scripts/hooks for clean checkout tests, dev/start, app build, and packaging. Updated packaged native loading candidates and Electron Builder unpack/exclude rules. Documented Swift fixture and Rust-copy drift risks in the allowed fixture note.

Changed files:

- `package.json`
- `native/naivault-node/package.json`
- `src/main/naivault/backend.ts`
- `electron-builder.yml`
- `tests/fixtures/swift-vault-fixture-requirement.md`

Verification:

- `rm -f native/naivault-node/*.node`: passed
- `pnpm native:build`: passed; rebuilt `index.darwin-arm64.node` from missing-artifact state
- `pnpm test:main-preload`: passed, 3 files and 8 tests
- `cargo test --manifest-path native/naivault-node/Cargo.toml`: passed, 9 tests
- `pnpm typecheck`: passed
- `pnpm lint`: passed
- `pnpm build`: passed
- `pnpm build:unpack`: passed

Remaining blockers:

- Swift-created `.naivl` fixture still needs to be generated or recovered under `tests/fixtures` for compatibility proof.
- Rust-copy drift remains a deferred risk until fixture and broader compatibility tests cover schema, metadata captions, and stable errors.

Contract assumptions:

- Compiled `.node` output is generated locally and ignored by git.
- `pnpm test:main-preload`, `pnpm dev`, `pnpm start`, `pnpm build`, and packaging build the native artifact before it is needed.
- Electron Builder unpacks native `.node` files and excludes Rust source/target output from packaged app contents.
