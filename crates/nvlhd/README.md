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
- [`examples/`](examples): runnable programs. `basic.rs` covers create, write, query, read, stream, delete and reopen. `app_tables.rs` covers migrations, raw SQL, the authorizer, compaction, checks and password changes. `custom_auth.rs` covers `app_id` branding, mixed key slots (password + recovery `RawKey` + custom FIDO2/hardware-token KEK), `SlotId` revocation, `Codec::ZstdSeekable` streaming writes, and a read-only open with the recovery key.

## Features

- **Pure userspace, no kernel drivers:** Runs entirely inside your application on macOS, Linux, and Windows with no OS filesystem driver (NTFS/exFAT/APFS), FUSE/WinFsp install, mounting, or admin privileges required. You *can* build a virtual-filesystem driver on top of `nvlhd` if you ever want a mounted folder view, but you don't have to.
- **Full-container page encryption:** Every page after the superblock (index and payloads alike) is encrypted with AES-256-GCM (`ring`) using a fresh random 12-byte nonce per write and AAD bound to the container UUID, domain, page number, and key epoch.
- **LUKS-style multi-key slots (up to 16 mixed slots):** Like LUKS, a single vault key encrypts all pages while up to **16 independent key slots** in the dual-slot superblock wrap that vault key—so enrolling, rotating, or revoking credentials never re-encrypts data pages. Mix `Password` (Argon2id, or your own `PasswordKdf`), direct 32-byte `RawKey` (recovery keys, OS keychain, DPAPI), and extensible `Custom` slots (16-byte tag + up to 4 KiB of public metadata, unlocked by your own `Unlocker`: FIDO2/YubiKey `hmac-secret`, Touch ID, Windows Hello, KMS, or X25519), printable `RecoveryKey`s, each tracked by a stable `SlotId` and inspectable via `Container::peek()` before unlock.
- **Dual-slot superblock & authenticated `app_id`:** Two alternating plaintext header slots protected by CRC32C and HMAC-SHA256, with a 16-byte `app_id` field (`AppId::new("MY-APP-V1")`) so applications can brand and isolate their own `.nvlhd` containers while staying compatible with generic `nvlhd` tooling. **If you add custom SQL tables, custom auth slots, or app-specific conventions, set your own `app_id` and pass it on open too** (`Container::options().app_id(MY_APP)`) so your app refuses containers created by other apps cleanly (`Error::AppIdMismatch`).
- **Embedded SQLite index & concurrent in-process readers:** Runs bundled SQLite (`rusqlite`, no system SQLite or OpenSSL required) over a custom VFS with write-combining checkpoints, in-memory VFS SHM (zero `-shm` files on disk), and an encrypted WAL (`WalLocation::Sidecar` or strictly single-file `WalLocation::Embedded`). Get `Send` read-only `Reader` handles from `Container::reader()` (or lend them from a `ReadPool`) to read concurrently while the writer commits, with `Reader::read` for several reads on one snapshot; `Container::into_shared()` gives a `Clone + Send + Sync` handle for many threads, and `subscribe()` reports every commit.
- **Objects, streams, tags, and collections:** Flat object namespace with named streams (extent-allocated, with automatic 1 MiB small-object segment packing under 64 KiB), compression (`Codec::None`, `Codec::Zstd`, `Codec::ZstdMax`, and framed `Codec::ZstdSeekable` for O(log F) random-access seeking inside compressed streams), constant-memory streaming writes (`tx.write_stream(..).reader(..)`), buffer-reusing reads (`stream(..).read_into(..)`), inline metadata blobs, collections, namespaced tags, and a CSR/SOA in-memory `ReadCache`.
- **Detached streaming reads with extent pinning:** `stream(..).open()` (on a `Container`, `Reader` or `Tx`) returns a `'static + Send` `StreamReader`, `Read + Seek` over the plain bytes for every codec, that pins its extents so concurrent writes and compaction never overwrite pages still being read.
- **Pluggable stream codecs:** Implement `StreamCodec` (a name, a streaming encoder and decoder) and register it with `Options::codec` to store streams and metadata with `Codec::Custom(name)`. The index records each stream's codec by name; a container opened without a codec it holds data in still compacts, backs up and checks, and decoding that data fails with `Error::CodecUnavailable`.
- **Pluggable storage:** A container lives in a file by default (pass a path), in memory (`MemoryStorage`, for tests and containers that arrive and leave as bytes), or anywhere you implement the `Storage` trait: open, read and write at an offset, sync, lock. A storage that holds just the one container file supports everything, crash recovery included.
- **Network-drive & NAS support:** `IoProfile::Network` switches to single-RPC contiguous reads (also used automatically on Windows), coarse TOC read-ahead, 1 MiB stream read-ahead, single-file `WalLocation::Embedded`, cooperative `LockStrategy::LockFile`, and superblock generation fencing.
- **Application tables & migrations:** Store your own SQLite tables alongside the container index via `raw_query`, `prepare_raw_query`, `raw_execute`, `prepare_raw_execute`, `raw_execute_batch`, `raw_query_each`, typed `Setting<T>`s, and `migrate`. A SQLite authorizer keeps application SQL away from the internal `nvlhd_*` tables, which the typed API reads and writes.
- **Crash recovery, stats & online backups:** Deferred coalesced free lists, automatic free-space reconciliation after an unclean close, space `stats()` that predict what compaction gives back, atomic online backups (`backup()`, to a path or a writer) and rekeyed copies for revoking keys, online compaction (`compact`, with time budgets), tail trimming (`trim`), integrity checking (`check`, with typed, actionable problems), and free-list repair (`repair`). Long operations share one progress-and-cancel callback.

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

use nvlhd::prelude::*;
use nvlhd::Sort;

fn main() -> nvlhd::Result<()> {
    let path = "example.nvlhd";
    # let dir = tempfile::tempdir()?;
    # let path = dir.path().join(path);
    // Create a password-protected container (`.unprotected()` for none).
    let mut c = Container::options()
        .password("correct horse battery staple")
        .create(&path)?;

    // Compress payloads outside the transaction if you want to minimize lock time.
    let payload = Encoded::compress(b"hello world", Codec::Zstd)?;

    // Write objects, streams, metadata, tags, and collections in one atomic commit.
    let (obj_id, fav_id) = c.write(|tx| {
        let fav = tx.create_collection("Favorites")?;
        // A time-ordered UUID v7 id; NewObject::new(kind).id(..) picks one.
        let id = tx.create_object("text/plain")?;

        tx.write_stream(&id, "body").encoded(&payload)?;
        tx.put_meta(&id, "note", b"small inline blob", Codec::None)?;

        let tag = tx.ensure_tag(("topic", "greeting"))?; // get-or-create
        tx.link_tag(&id, &tag)?;
        tx.add_to_collection(&id, &fav)?;

        Ok((id, fav))
    })?;

    // Query objects using the builder + in-memory read cache.
    let page = c
        .query()
        .in_collection(&fav_id)
        .tag("topic", "greeting")
        .text("greet") // substring match over tags and collection titles
        .sort(Sort::Newest)
        .limit(50)
        .page()?;
    assert_eq!(page.total, 1);

    // Read a stream in full (verifies the stream's seal)...
    let plain = c.stream(&obj_id, "body").read()?.expect("written above");
    assert_eq!(plain, b"hello world");

    // ...or incrementally with Read + Seek over the plain bytes.
    let mut streamed = String::new();
    c.stream(&obj_id, "body")
        .open()?
        .expect("written above")
        .read_to_string(&mut streamed)?;
    assert_eq!(streamed, "hello world");

    // Explicit close marks the superblock clean and returns any I/O error.
    // (Drop also closes, but ignores errors.)
    c.close()?;

    // Inspect the plaintext header before unlocking, then reopen.
    let header = Container::peek(&path)?;
    assert!(header.has_password() && header.clean);

    let reopened = Container::options()
        .password("correct horse battery staple")
        .open(&path)?;
    assert_eq!(reopened.query().count()?, 1);
    reopened.close()?;

    Ok(())
}
```

## Application Tables and Settings

Applications can store custom tables and key-value settings inside the same encrypted SQLite index. **Recommended:** whenever you add custom tables, custom auth slots, or app-specific behavior on top of `nvlhd`, stamp your containers with your own `app_id` (`const MY_APP: AppId = AppId::new("MY-APP-V1");`, then `.app_id(MY_APP)` on both create and open) so different apps using `.nvlhd` cannot accidentally open each other's files.

```rust
use nvlhd::prelude::*;
use nvlhd::Migration;
use nvlhd::rusqlite::params;

// Versioned application schema migrations: a container at version `n` has
// run the first `n` steps. Append new steps; never rename or edit shipped ones.
const THEME: Setting<String> = Setting::new("theme");
const MIGRATIONS: &[Migration] = &[Migration::new("notes table", |tx| {
    tx.raw_execute_batch("CREATE TABLE app_notes (id TEXT PRIMARY KEY, body TEXT NOT NULL);")
})];
# let dir = tempfile::tempdir()?;
# let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
c.migrate(MIGRATIONS)?;

// Write to application tables inside a transaction.
c.write(|tx| {
    tx.raw_execute(
        "INSERT INTO app_notes (id, body) VALUES (?1, ?2)",
        params!["n1", "stored encrypted in the index"],
    )?;
    tx.set_setting(THEME, "dark")?;
    Ok(())
})?;

// Read application tables with `raw_query`.
let bodies = c.raw_query(
    "SELECT body FROM app_notes WHERE id = ?1",
    params!["n1"],
    |row| row.get::<_, String>(0),
)?;
let theme: Option<String> = c.setting(THEME)?;
# assert_eq!(bodies, ["stored encrypted in the index"]);
# assert_eq!(theme.as_deref(), Some("dark"));
# Ok::<(), nvlhd::Error>(())
```

Authorizer rules enforced on `raw_*` methods:
- `raw_query`, `raw_query_first` and `prepare_raw_query` (on a `Container`, `Reader` or `Tx`) are strictly read-only and may read only application tables; the container's `nvlhd_*` tables are read through the typed API.
- `Tx::raw_execute`, `Tx::raw_execute_batch` and `Tx::prepare_raw_execute` may only write or alter application tables; DDL/DML on `nvlhd_*` tables, explicit transactions/savepoints, `ATTACH`/`DETACH`, and mutating `PRAGMA`s are denied (`Error::Denied`).

## Maintenance and Integrity

- **Compaction:** `c.compact().run()` (with `.progress(cb)` and `.budget(duration)` for idle-time slices) relocates live streams, small-object segments, and index extents toward the front of the file and truncates trailing free space. `c.trim()` truncates trailing free space without moving extents.
- **Verification:** `c.check(CheckDepth::Quick)` checks SQLite integrity, foreign keys, extent bounds, non-overlapping page ranges, and leaked pages. `c.check(CheckDepth::Deep)` also decrypts every stream, authenticating each of its pages and verifying both its seal and the BLAKE3 content digest of its stored bytes. The `CheckReport` says which problems `repair` fixes (`needs_repair()`) and which streams are damaged (`damaged_streams()`); `c.check_with(depth).progress(cb)` reports progress and can stop early with a partial report.
- **Repair:** `c.repair()` rebuilds the free lists from live index references and trims trailing free pages (the same reconciliation run automatically when opening an uncleanly closed container for writing).
- **Password & key slot management:** `c.add_key_slot(KeySpec::..)` and `c.remove_key_slot(slot_id)` manage up to 16 mixed key slots without rewriting data pages. `c.enroll(&unlocker)` adds a custom slot, `c.replace_key_slot(id, KeySpec::..)` swaps one, `c.set_keys(&[..])` replaces them all, and `c.remove_protection()` makes the container unprotected. None of these rotate the vault key, so older copies of the file still open with their old credentials.
- **Stats & online backups:** `c.stats()` returns page counts by use, `reclaimable_bytes()`, `trimmable_bytes()` and `fragmentation()`. `c.backup().to(dest)` writes a clean standalone copy atomically (temp file, sync, link into place, for a path) without closing the container; `.to_writer(w)` streams it; `.rekey(keys)` re-encrypts the copy under a fresh key, and `c.rekey(keys)` does that in place to revoke old credentials for good.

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

- **Single writer, multi-reader in process:** Opening a container at a path takes an OS file lock (`LockStrategy::OsLock`: `flock` on Unix, `LockFileEx` on Windows) or an atomic cooperative lockfile (`LockStrategy::LockFile`, default for `IoProfile::Network`). Inside the owning process, `Container::reader()` returns `Send`, read-only `Reader` handles that share the in-memory WAL/SHM and read consistent snapshots concurrently while `Container` writes. `StreamReader` is also `'static + Send` and can be moved to worker threads freely.
- **Threading:** `Container` is `Send` but `!Sync`, and every write takes `&mut self`. For many threads, `Container::into_shared()` returns a `Shared`: writes take turns through a mutex, reads come from a pool of readers and never wait on a write. Keep writes short by running `Encoded::compress` first and batching objects into one transaction.

## Running Tests

From the repository root (the Cargo workspace):

```bash
cargo test -p nvlhd
cargo run -p nvlhd --example basic
cargo run -p nvlhd --example app_tables
cargo run -p nvlhd --example custom_auth
cargo run -p nvlhd --example kitchen_sink
```
