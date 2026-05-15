# T010 Fixture Report

Generated: 2026-05-15T20:49:04.668Z

## Local Fixture Strategy

- Deterministic TypeScript fixture builder: `tests/fixtures/local-vault-fixtures.ts`.
- Vault writes are limited to OS temp directories during tests.
- Repo fixture writes are limited to `tests/fixtures/**` when explicitly generated later.
- Seeded data includes NovelAI-style PNG metadata, captions, three categories, category assignments, and deterministic image IDs.
- Default smoke fixture size: 48 images.
- Default performance fixture size: 160 images.

## Swift Compatibility Baseline

Swift-created `.naivl` fixture status: available as user-provided repo-root inputs.

- `tests/fixtures/swift-vaults/vault-unlocked.naivl`: open/unlocked.
- `tests/fixtures/swift-vaults/vault-locked.naivl`: password `123456`.
- Expected contents for each: 2 images, category `category1`, 1 assigned image, 1 unassigned image.
- Smoke compatibility test: `tests/smoke/swift-fixture-compatibility.test.ts`.
- The test copies each user-provided fixture into an OS temp directory before opening, then reads only from the copy.

Swift app performance baseline status: unavailable. T010 does not run the Swift app or claim Electron-over-Swift improvement.

## Destructive Write Check

The fixture harness uses `mkdtemp(...tmpdir())` and cleanup with recursive removal of the generated temp root only. No test fixture generation writes outside temp directories or allowed repo fixture/artifact paths.
