# nvlhd

**NVLHD** (*NaiVault Hard Disk*) is a standalone Rust library implementing a single-file encrypted container (`.nvlhd`) that stores named object streams and an embedded SQLite index inside 4 KiB AES-256-GCM encrypted pages.

`nvlhd` has no NovelAI- or NaiVault-specific dependencies and can be linked into any Rust application. Think of it as a **random-access encrypted storage container paired with a fast SQLite database** for storing and querying your own metadata and tables, all inside one file.

## Why NVLHD?

Storing lots of binary files (images, audio, documents, thumbnails) alongside structured, searchable metadata inside **one single encrypted file** usually forces an awkward compromise:

- **Encrypted blobs in a regular SQLite database** bloat B-trees, force full-file `VACUUM` rewrites to reclaim space or change compression, prevent byte-range seeking, and break SQL indexing/search over encrypted columns while still leaking schema, row counts, and payload sizes.
- **Virtual disk images (VHD/VHDX) or OS filesystems (NTFS/exFAT)** require kernel drivers, FUSE/WinFsp, or admin privileges to mount, and once mounted, decrypted files are visible to every process on the machine.
- **Archives (zip/tar)** don't support crash-safe random writes or fast indexed queries.

`nvlhd` was built to solve this for NaiVault, which originally took the first approach (storing every image, thumbnail, and encrypted metadata column in a single SQLite file) and ran straight into those `VACUUM`, B-tree bloat, and search-over-ciphertext walls. We looked at that, decided it wasn't good enough, and started from scratch to tackle all of it at once. `nvlhd` solves it in pure userspace by treating one file as an **array of 4 KiB AES-256-GCM encrypted pages**, with raw object streams in an extent arena and a real SQLite database (for the table of contents, tags, collections, and your own app tables) mapped into those same encrypted pages via a custom VFS.

For detailed documentation, see:
- [`docs/quickstart.md`](docs/quickstart.md): step-by-step developer guide (setup, batching, streams, querying, custom SQL tables, maintenance, error handling)
- [`docs/architecture.md`](docs/architecture.md): first-principles walkthrough of how the page layer, SQLite VFS, seeking, crash recovery, and compaction work
- [`docs/format.md`](docs/format.md): on-disk binary specification, superblock, key derivation, page/log encryption, schema DDL, and threat model
- [`docs/extensions.md`](docs/extensions.md): design note for future superblock extensions (contiguous hash-verified arena extent + partitioned TLV records)
- [`examples/`](examples): runnable programs. `basic.rs` covers create, write, query, read, stream, delete and reopen. `app_tables.rs` covers migrations, raw SQL, the authorizer, compaction, checks and password changes. `custom_auth.rs` covers `app_id` branding, mixed key slots (password + recovery `RawKey` + custom FIDO2/hardware-token KEK), `SlotId` revocation, `Codec::ZstdSeekable` streaming writes, and standalone `Reader`.

## Features

- **Pure userspace, no kernel drivers:** Runs entirely inside your application on macOS, Linux, and Windows with no OS filesystem driver (NTFS/exFAT/APFS), FUSE/WinFsp install, mounting, or admin privileges required. You *can* build a virtual-filesystem driver on top of `nvlhd` if you ever want a mounted folder view, but you don't have to.
- **Full-container page encryption:** Every page after the superblock (index and payloads alike) is encrypted with AES-256-GCM (`ring`) using a fresh random 12-byte nonce per write and AAD bound to the container UUID, domain, page number, and key epoch.
- **LUKS-style multi-key slots (up to 16 mixed slots):** Like LUKS, a single vault key encrypts all pages while up to **16 independent key slots** in the dual-slot superblock wrap that vault key—so enrolling, rotating, or revoking credentials never re-encrypts data pages. Mix `Password` (Argon2id), direct 32-byte `RawKey` (recovery keys, OS keychain, DPAPI), and extensible `Custom` slots (16-byte tag + up to 48 bytes of public metadata for FIDO2/YubiKey `hmac-secret`, Touch ID, Windows Hello, KMS, or X25519), each tracked by a stable `SlotId` and inspectable via `Container::peek()` before unlock.
- **Dual-slot superblock & authenticated `app_id`:** Two alternating plaintext header slots protected by CRC32C and HMAC-SHA256, with a 16-byte `app_id` field (`app_id_from_str`) so applications can brand and isolate their own `.nvlhd` containers while staying compatible with generic `nvlhd` tooling. **If you add custom SQL tables, custom auth slots, or app-specific conventions, set your own `app_id` and pass `expected_app_id` on open** so your app refuses containers created by other apps cleanly (`Error::AppIdMismatch`).
- **Embedded SQLite index & concurrent in-process readers:** Runs bundled SQLite (`rusqlite`, no system SQLite or OpenSSL required) over a custom VFS with write-combining checkpoints, in-memory VFS SHM (zero `-shm` files on disk), and an encrypted WAL (`WalLocation::Sidecar` or strictly single-file `WalLocation::Embedded`). Spawn `Send` read-only `Reader` handles via `Container::reader()` to query consistent WAL snapshots concurrently while the writer commits.
- **Objects, streams, tags, and collections:** Flat object namespace with named streams (extent-allocated, with automatic 1 MiB small-object segment packing under 64 KiB), compression (`Codec::None`, `Codec::Zstd`, `Codec::ZstdMax`, and framed `Codec::ZstdSeekable` for O(log F) random-access seeking inside compressed streams), constant-memory streaming writes (`Tx::put_stream_reader`), buffer-reusing reads (`read_stream_into`), inline metadata blobs, collections, namespaced tags, and a CSR/SOA in-memory `ReadCache`.
- **Detached streaming reads with extent pinning:** `Container::open_stream` and `Reader::open_stream` return a `'static + Send` `StreamReader` (`Read + Seek`, plus `.decoded()` and `.decoded_seekable()`) that pins its extents so concurrent writes and compaction never overwrite pages still being read.
- **Network-drive & NAS support:** `IoProfile::Network` switches to single-RPC contiguous reads (also used automatically on Windows), coarse TOC read-ahead, 1 MiB stream read-ahead, single-file `WalLocation::Embedded`, cooperative `LockStrategy::LockFile`, and superblock generation fencing.
- **Application tables & migrations:** Store your own SQLite tables alongside the container index via `raw_query`, `prepare_raw_query`, `raw_execute`, `prepare_raw_execute`, `raw_execute_batch`, `app_setting`, and `migrate_app`. A SQLite authorizer prevents application SQL from modifying internal `nvlhd_*` tables.
- **Crash recovery, stats & online backups:** Deferred coalesced free lists, automatic free-space reconciliation after an unclean close, space/fragmentation `stats()`, online single-file `backup_to()`, online compaction (`compact`), tail trimming (`trim`), integrity checking (`check`), and free-list repair (`repair`).

## Adding `nvlhd` to Your Project

`nvlhd` is currently unpublished (`publish = false`) while the format stabilizes and uses Rust edition 2024. Link against it as a path or git dependency:

```toml
[dependencies]
nvlhd = { path = "path/to/naivault/crates/nvlhd" }
```

`rusqlite` is re-exported as `nvlhd::rusqlite` so callers using `raw_query` / `raw_execute` do not need to match versions manually.

## Quick Start

```rust
use std::io::Read;
use nvlhd::{
    Codec, Container, CreateOptions, Encoded, KdfParams, NewKey, NewObject,
    OpenOptions, Sort, Unlock, unix_now,
};

fn main() -> nvlhd::Result<()> {
    // Create a password-protected container (use NewKey::Open for no password).
    let c = Container::create(
        "example.nvlhd",
        NewKey::Password {
            password: "correct horse battery staple",
            kdf: KdfParams::default(),
        },
        CreateOptions::default(),
    )?;

    // Compress payloads outside the transaction if you want to minimize lock time.
    let payload = Encoded::encode(b"hello world", Codec::Zstd)?;

    // Write objects, streams, metadata, tags, and collections in one atomic commit.
    let (obj_id, fav_id) = c.write(|tx| {
        let fav = tx.create_collection("Favorites")?;
        let id = tx.create_object(NewObject {
            id: None, // generates a time-ordered UUID v7 when None
            kind: "text/plain",
            created_at: unix_now(),
        })?;

        tx.put_stream(&id, "body", &payload)?;
        tx.put_meta(&id, "note", b"small inline blob", Codec::None)?;

        let tag = tx.tag("topic", "greeting")?; // get-or-create
        tx.link_tag(&id, &tag, None)?;
        tx.add_to_collection(&id, &fav)?;

        Ok((id, fav))
    })?;

    // Query objects using the builder + in-memory read cache.
    let page = c
        .query()
        .collections_all(&[fav_id])
        .tag("topic", "greeting")
        .text("greet") // substring match over tags and collection titles
        .sort(Sort::Newest)
        .page(0, 50)?;
    assert_eq!(page.total, 1);

    // Read a stream in full (verifies the stream's seal)...
    let plain = c.read_stream(&obj_id, "body")?;
    assert_eq!(plain, b"hello world");

    // ...or stream it incrementally with Read + Seek (stored bytes) / decoded() (plain bytes).
    let mut streamed = String::new();
    c.open_stream(&obj_id, "body")?
        .decoded()?
        .read_to_string(&mut streamed)?;
    assert_eq!(streamed, "hello world");

    // Explicit close marks the superblock clean and returns any I/O error.
    // (Drop also closes, but ignores errors.)
    c.close()?;

    // Inspect the plaintext header before unlocking, then reopen.
    let header = Container::peek("example.nvlhd")?;
    assert!(header.password && header.clean);

    let reopened = Container::open(
        "example.nvlhd",
        Unlock::Password("correct horse battery staple"),
        OpenOptions::default(),
    )?;
    assert_eq!(reopened.object_count()?, 1);
    reopened.close()?;

    Ok(())
}
```

## Application Tables and Settings

Applications can store custom tables and key-value settings inside the same encrypted SQLite index. **Recommended:** whenever you add custom tables, custom auth slots, or app-specific behavior on top of `nvlhd`, stamp your containers with your own `app_id` (`CreateOptions { app_id: app_id_from_str("MY-APP-V1")?, .. }`) and check `OpenOptions { expected_app_id: Some(...), .. }` on open so different apps using `.nvlhd` cannot accidentally open each other's files.

```rust
use nvlhd::rusqlite::params;

// Run versioned application schema migrations (tracked in `nvlhd_app_settings`).
c.migrate_app(1, |tx, from| {
    if from == 0 {
        tx.raw_execute_batch(
            "CREATE TABLE app_notes (id TEXT PRIMARY KEY, body TEXT NOT NULL);",
        )?;
    }
    Ok(())
})?;

// Write to application tables inside `Container::write`.
c.write(|tx| {
    tx.raw_execute(
        "INSERT INTO app_notes (id, body) VALUES (?1, ?2)",
        params!["n1", "stored encrypted in the index"],
    )?;
    tx.set_app_setting("theme", b"dark")?;
    Ok(())
})?;

// Read from any table (including `nvlhd_*` tables) with `raw_query`.
let bodies = c.raw_query(
    "SELECT body FROM app_notes WHERE id = ?1",
    params!["n1"],
    |row| row.get::<_, String>(0),
)?;
let theme = c.app_setting_str("theme")?;
```

Authorizer rules enforced on `raw_*` methods:
- `Container::raw_query` and `Tx::raw_query` are strictly read-only and may read any table.
- `Tx::raw_execute` and `Tx::raw_execute_batch` may only write or alter application tables; DDL/DML on `nvlhd_*` tables, explicit transactions/savepoints, `ATTACH`/`DETACH`, and mutating `PRAGMA`s are denied (`Error::Denied`).

## Maintenance and Integrity

- **Compaction:** `c.compact(|stats| { ... })` relocates live streams, small-object segments, and index extents toward the front of the file and truncates trailing free space. `c.trim()` truncates trailing free space without moving extents.
- **Verification:** `c.check(false)` checks SQLite integrity, foreign keys, extent bounds, and non-overlapping page ranges. `c.check(true)` (deep check) also decrypts every stream, authenticating each of its pages and verifying both its seal and the BLAKE3 content digest of its stored bytes.
- **Repair:** `c.repair()` rebuilds the free lists from live index references and trims trailing free pages (the same reconciliation run automatically when opening an uncleanly closed container for writing).
- **Password & key slot management:** `c.add_password_slot(..)`, `c.add_raw_key_slot(..)`, `c.add_custom_slot(..)`, and `c.remove_key_slot(slot_id)` manage up to 16 mixed key slots without rewriting data pages. `c.set_key(..)` replaces all slots with a single password or open slot. None of these rotate the vault key, so older copies of the file still open with their old credentials.
- **Stats & online backups:** `c.stats()` returns live/free page counts and `fragmentation_ratio()`. `c.backup_to(dest)` checkpoints the WAL and writes a clean standalone single-file copy without closing the container.

## Container Layout & Security Notes

```text
file.nvlhd  (4 KiB physical pages)
+-----------------------------------------+ page 0:  Superblock slot A (plaintext)
+-----------------------------------------+ page 1:  Superblock slot B (plaintext)
+-----------------------------------------+ pages 2..15: reserved
+-----------------------------------------+ page 16+: Encrypted arena
|  4064 B ciphertext | 12 B nonce | 16 B GCM tag | 4 B key_epoch   (per page)
+-----------------------------------------+
```

- **Visible without the password:** format magic (`NVLHD\r\n\x1a`), `app_id`, key mode, key slot metadata (slot IDs, kinds, KDF parameters, custom tags and public metadata), container UUID, clean/incomplete flags, write counters (`generation`, `key_epoch`), file size, approximate index size (`toc_map`), optional embedded WAL extent, and each page's key epoch. Object metadata, tags, collections, and stream payloads are all encrypted.
- **Not prevented by page encryption:** whole-file or per-page rollback to an older valid snapshot (stream seals catch mixed pages within a single stream, but not a full rollback), and the existence/size of the encrypted write-ahead log (`<file>-wal` in sidecar mode) while the container is open for writing.
- **Open mode is not confidential:** an open container stores its vault key in the superblock. Anyone with the file can read it, and the GCM tags / HMAC only catch accidental corruption, not deliberate tampering.

See [`docs/format.md`](docs/format.md) §6 for the full threat model.

## Locking and Concurrency

- **Single writer, multi-reader in process:** Opening a container takes an OS file lock (`LockStrategy::OsLock`: `flock` on Unix, `LockFileEx` on Windows) or an atomic cooperative lockfile (`LockStrategy::LockFile`, default for `IoProfile::Network`). Inside the owning process, `Container::reader()` spawns `Send`, compile-time read-only `Reader` handles that share the in-memory WAL/SHM and read consistent snapshots concurrently while `Container` writes. `StreamReader` is also `'static + Send` and can be moved to worker threads freely.
- **Threading:** `Container` is `Send` but `!Sync`. Keep write lock times short by running `Encoded::encode` outside the lock, using `Reader` handles for concurrent read threads, and batching writes into a single `Container::write` transaction.

## Running Tests

From the repository root (the Cargo workspace):

```bash
cargo test -p nvlhd
cargo run -p nvlhd --example basic
cargo run -p nvlhd --example app_tables
cargo run -p nvlhd --example custom_auth
```
