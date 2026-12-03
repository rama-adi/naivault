# Swift Vault Compatibility Fixtures

T005 ports the Rust store into `crates/naivault-node` and validates temp vaults created by that port.

Swift-created `.naivl` compatibility fixtures are now committed under `crates/naivault-vault/tests/fixtures/swift-vaults/`:

- `vault-unlocked.naivl`: open/unlocked.
- `vault-locked.naivl`: password `123456`.

Expected contents for each fixture:

- 2 images.
- Category `category1`.
- 1 image assigned to `category1`.
- 1 image unassigned.
- The two images are identical content-wise between the locked and unlocked fixtures.

The compatibility smoke test copies each fixture into an OS temp directory before opening it, so the committed fixture sources are not mutated.

## Remaining Risks

- Rust copy drift: the Electron native crate currently carries a ported copy of Rust store behavior. The committed fixtures reduce compatibility risk, but broader schema, metadata-caption extraction, and stable error-code coverage should still be tracked by later compatibility tests.
- Swift app performance baseline: these fixtures prove open/read compatibility, not Electron-over-Swift performance improvement.
