# NVLHD Quickstart & Developer Guide

A practical, step-by-step guide to using `nvlhd` in your Rust application, from creating your first container to batching writes, streaming reads, custom SQL tables, maintenance, and error handling.

- Want to understand how `nvlhd` works under the hood? Read [`architecture.md`](architecture.md).
- Need exact byte offsets, crypto details, or SQL DDL? Read [`format.md`](format.md).
- Prefer running code? See [`examples/basic.rs`](../examples/basic.rs), [`examples/app_tables.rs`](../examples/app_tables.rs), and [`examples/custom_auth.rs`](../examples/custom_auth.rs) (`cargo run --example basic`).

---

## 1. Setup

`nvlhd` uses Rust edition 2024 and bundles SQLite via `rusqlite` (no system SQLite or OpenSSL required). Add it to your `Cargo.toml`:

```toml
[dependencies]
nvlhd = { path = "path/to/naivault/crates/nvlhd" }
```

`rusqlite` is re-exported as `nvlhd::rusqlite`, so you don't need to add a separate `rusqlite` dependency when using `raw_query` or `raw_execute`.

---

## 2. Creating, Peeking, and Opening a Container

### Create a new container

`Container::create` creates a brand-new `.nvlhd` file (failing if the path already exists):

```rust
use nvlhd::{Container, CreateOptions, KdfParams, NewKey};

// Option A: Password-protected (Argon2id-wrapped vault key)
let c = Container::create(
    "vault.nvlhd",
    NewKey::Password {
        password: "correct horse battery staple",
        kdf: KdfParams::default(), // 64 MiB, 3 iterations, 1 lane
    },
    CreateOptions::default(),
)?;

// Option B: Open container (no password). Pages are still encrypted, but the
// key is stored in the file, so anyone with the file can read it.
let open_c = Container::create("open.nvlhd", NewKey::Open, CreateOptions::default())?;
```

Use open mode only when you don't need confidentiality. Its checksums catch accidental corruption, not deliberate tampering (see [`format.md`](format.md) §6).

`CreateOptions { incomplete: true, .. }` marks a container `INCOMPLETE` (for example, while converting from another store). Normal opens refuse it until `c.set_incomplete(false)` clears the flag. `NewKey::Existing { vault_key, slot }` creates a container around a vault key and key slot you already have (see `KeySlot::from_wrapped`).

### Peek before unlocking

Before prompting a user for a password, inspect the plaintext superblock with `Container::is_container` and `Container::peek`:

```rust
use nvlhd::Container;

if Container::is_container("vault.nvlhd")? {
    let header = Container::peek("vault.nvlhd")?;
    println!(
        "password={}, clean={}, incomplete={}",
        header.password, header.clean, header.incomplete
    );
    // header.kdf holds the Argon2id parameters of a password-protected container.
}
```

### Open an existing container

```rust
use nvlhd::{Container, OpenOptions, SyncMode, Unlock};

// Read-write open
let c = Container::open(
    "vault.nvlhd",
    Unlock::Password("correct horse battery staple"),
    OpenOptions::default(),
)?;

// Read-only open (compile-time read-only `Reader`, or `OpenOptions { read_only: true, .. }`)
let ro = nvlhd::Reader::open_read_only(
    "vault.nvlhd",
    Unlock::from_option(Some("correct horse battery staple")),
    OpenOptions::default(),
)?;

// Network / SMB / NFS / cloud-sync friendly open (single-file embedded WAL,
// lockfile locking, contiguous reads, generation fencing):
let nas = Container::open(
    "vault.nvlhd",
    Unlock::Password("correct horse battery staple"),
    OpenOptions {
        io: nvlhd::IoProfile::Network,
        ..OpenOptions::default()
    },
)?;
```

> **Recommended — set an `app_id` for custom apps:** If your application adds custom SQL tables, custom key-slot authenticators, or app-specific stream/metadata conventions, stamp every container with your own 16-byte `app_id` (`CreateOptions { app_id: nvlhd::app_id_from_str("MY-APP-V1")?, .. }`) and require it on open (`OpenOptions { expected_app_id: Some(...), .. }`). That way different apps using `.nvlhd` never accidentally open each other's containers (`Error::AppIdMismatch` before any KDF runs), while generic `nvlhd` tools (`peek`, `check`, `compact`, `repair`) still recognize the file.
>
> **Other tips:**
> - On macOS/Apple platforms, set `sync: SyncMode::Full` in `CreateOptions` / `OpenOptions` for `F_FULLFSYNC` durability across power loss.
> - Use LUKS-style mixed key slots (`Password`, `RawKey`, `Custom`) to combine passwords, recovery keys, OS keychains, and hardware tokens on one container — see [§7 LUKS-style key slots](#luks-style-key-slots--custom-authentication) and [`examples/custom_auth.rs`](../examples/custom_auth.rs).

A writable open takes an exclusive OS lock. A read-only open takes a shared lock, so several processes can read the same container while nobody is writing it. Within one process, a file can be open through only one `Container` at a time; a second open returns `Error::Locked`.

### Closing cleanly

Always prefer calling `c.close()?` at the end of a session. `Drop` also closes the container, but ignores errors. `close()` returns any I/O error, truncates trailing free space, and marks the superblock `clean = 1` so the next open skips free-list reconciliation. If a rolled-back write could not return its pages or a `-wal` is left behind, the container stays unclean and the next writable open reconciles it.

---

## 3. Writing Objects, Streams, and Metadata

Every mutation runs inside `c.write(|tx| { ... })`, which executes one atomic SQLite transaction with copy-on-write stream pages and deferred free.

### Pre-compress outside the transaction

Compression (`Codec::Zstd` level 3, `Codec::ZstdMax` level 19, or `Codec::None`) is CPU-bound and independent of the container lock. Encode payloads **before** calling `c.write(...)`:

```rust
use nvlhd::{Codec, Encoded, NewObject, unix_now};

let image_bytes = std::fs::read("photo.png")?;
let thumb_bytes = std::fs::read("thumb.webp")?;

// Automatically keeps Codec::None if zstd does not shrink the bytes.
let encoded_image = Encoded::encode(&image_bytes, Codec::Zstd)?;
let encoded_thumb = Encoded::encode(&thumb_bytes, Codec::None)?;

let id = c.write(|tx| {
    let id = tx.create_object(NewObject {
        id: None, // pass Some("my-custom-id") to supply your own ID
        kind: "image/png",
        created_at: unix_now(),
    })?;

    // Streams whose stored (post-compression) size is >= 64 KiB go to arena
    // extents; smaller ones pack into 1 MiB segments automatically.
    tx.put_stream(&id, "image", &encoded_image)?;
    tx.put_stream(&id, "thumb", &encoded_thumb)?;

    // Small inline metadata lives right inside the SQLite index.
    tx.put_meta(&id, "exif", br#"{"camera":"X-T5"}"#, Codec::Zstd)?;

    Ok(id)
})?;
```

### Batch your imports

Each `c.write(...)` commit performs one fsync (the index's write-ahead log), plus one more if it wrote streams (their pages must reach storage first; with `SyncMode::Full` on Apple platforms that one is a cheaper write barrier). When importing many files, encode them first (e.g. across worker threads) and commit them in batches of 50–500 objects inside a single `c.write(|tx| { ... })`.

### Updating & deleting

- **Overwrite a stream:** Calling `tx.put_stream(&id, "image", &new_data)` writes the new bytes to fresh pages and frees the old pages only when the transaction commits.
- **Delete a stream:** `tx.delete_stream(&id, "thumb")?` (returns `false` if it did not exist)
- **Delete metadata:** `tx.delete_meta(&id, "exif")?`
- **Delete an object:** `tx.delete_object(&id)?` deletes the object, its metadata, its collection/tag links, and frees all of its stream pages. The tags themselves remain. It returns the IDs of the tags the object was linked to (`None` if the object did not exist), so you can drop the ones nothing uses anymore:

```rust
c.write(|tx| {
    if let Some(tag_ids) = tx.delete_object(&id)? {
        for tag_id in tag_ids {
            tx.delete_tag_if_unlinked(&tag_id)?;
        }
    }
    Ok(())
})?;
```

Inside `c.write`, `tx.container()` gives read access to the container, and those reads see the transaction's own uncommitted writes.

---

## 4. Collections and Namespaced Tags

Collections and tags live entirely in the encrypted SQLite index, so organizing objects never copies or moves stream bytes.

```rust
c.write(|tx| {
    // Collections
    let fav = tx.create_collection("Favorites")?;
    tx.add_to_collection(&id, &fav)?;
    tx.rename_collection(&fav, "Best Photos")?;

    // Namespaced tags (get-or-create by (namespace, normalized text))
    let tag_landscape = tx.tag("subject", "landscape")?;
    let tag_camera = tx.tag("camera", "Fujifilm X-T5")?;

    // Optional integer qualifier (e.g. subject index, confidence bucket, etc.)
    tx.link_tag(&id, &tag_landscape, None)?;
    tx.link_tag(&id, &tag_camera, Some(0))?;

    Ok(())
})?;
```

Linking the same `(object, tag, qualifier)` twice is a no-op, so you can link every token of a caption without deduplicating first. Tag text is matched after trimming and lowercasing, so `tx.tag("camera", " fujifilm x-t5")` returns the same tag as above. Other tag and collection operations: `unlink_tags`, `delete_tag_if_unlinked`, `clear_tags`, `remove_from_collection`, `delete_collection` (objects stay), and `insert_tag` / `insert_collection` to keep existing IDs and timestamps when importing.

---

## 5. Querying and Reading

### Filtering, sorting, and paging

```rust
use nvlhd::Sort;

let page = c
    .query()
    .kind("image/png")
    .collections_all(&[fav_id.clone()]) // also: collections_any, within, in_any_collection, in_no_collection
    .tag("subject", "landscape")        // exact match on (namespace, normalized text)
    .text("fuji")                       // substring search across tags & collection titles
    .created_after(1_700_000_000)
    .sort(Sort::Newest)                 // or Sort::Oldest
    .page(0, 50)?;                      // (offset, limit) -> QueryPage { rows, total }

for (object_id, created_at) in &page.rows {
    println!("{object_id} @ {created_at}");
}
```

Use `.all()?` instead of `.page(offset, limit)?` if you want every matching `(object_id, created_at)` without pagination.

How filters combine:
- `collections_any`, `collections_all`, `in_any_collection` and `in_no_collection` replace each other, so the last call wins. An empty slice matches nothing.
- Each `within(id)` and `tag(ns, text)` call adds another condition. All filters are ANDed.
- `created_after(ts)` is inclusive (`created_at >= ts`).
- With `.text(..)`, every structured match is loaded and filtered in memory before paging.

### Reading tags & collections via `ReadCache`

Avoid N+1 SQL queries when rendering a list of objects by reading from the in-memory `ReadCache`:

```rust
c.with_cache(|cache| {
    for (object_id, _) in &page.rows {
        let tags: Vec<&str> = cache
            .object_tags(object_id)
            .map(|t| t.text.as_str())
            .collect();
        let cols: Vec<&str> = cache
            .object_collections(object_id)
            .map(|col| col.title.as_str())
            .collect();
        println!("{object_id}: tags={tags:?}, collections={cols:?}");
    }
    Ok(())
})?;
```

`ReadCache` also offers `tag_counts(visible)` (tag usage across a set of objects), `linked_tags()`, `matches_text()` and `linked_object_count()`. Committed writes keep it current. Call `c.invalidate_cache()` to force a rebuild.

### Reading streams (full, range, and `Read + Seek`)

```rust
use std::io::{Read, Seek, SeekFrom};

// 1. Full read (verifies the stream's seal, then decompresses)
let full_png = c.read_stream(&id, "image")?;

// 2. Direct byte-range read over stored bytes (only decrypts touched pages)
let slice = c.read_stream_range(&id, "thumb", 0, 1024)?;

// 3. Streaming Read + Seek over stored bytes (pins extents until dropped)
let mut reader = c.open_stream(&id, "thumb")?;
reader.seek(SeekFrom::Start(64))?;
let mut buf = [0u8; 256];
reader.read_exact(&mut buf)?;

// 4. Streaming Read over plain (decompressed) bytes for any codec
let mut plain = Vec::new();
c.open_stream(&id, "image")?
    .decoded()?
    .read_to_end(&mut plain)?;

// 5. Inline metadata
let exif: Option<Vec<u8>> = c.meta(&id, "exif")?;
```

Only the full reads (`read_stream`, `read_stream_encoded`) check the stream's seal, a SHA-256 over the authentication tags of its pages, which catches an older page put back in place. Range reads, `open_stream` and `decoded()` authenticate every page they touch but never see the whole stream, so they can't check the seal. `c.stream_info(&id, name)` returns the codec, sizes and the BLAKE3 digest of the stored bytes (`nvlhd::content_digest`) without reading any data. `c.read_stream_encoded(&id, name)` returns the stored bytes as an `Encoded`, which you can copy into another container without recompressing.

---

## 6. Custom Application Tables & Settings

You can store your own SQLite tables and key-value settings in the same encrypted index. When extending `nvlhd` with your own schema or app-specific behavior, it is strongly recommended to stamp a unique `app_id` at creation (`CreateOptions::app_id`) and enforce `OpenOptions::expected_app_id` on open so containers from different applications are cleanly differentiated:

```rust
use nvlhd::rusqlite::params;

// Versioned application migrations (tracked in `nvlhd_app_settings["app_schema_version"]`)
c.migrate_app(2, |tx, from| match from {
    0 => tx.raw_execute_batch(
        "CREATE TABLE app_bookmarks (
            id TEXT PRIMARY KEY,
            object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
            note TEXT NOT NULL
        );",
    ),
    1 => tx.raw_execute_batch(
        "CREATE INDEX idx_app_bookmarks_obj ON app_bookmarks(object_id);",
    ),
    _ => Ok(()),
})?;

// Write to application tables & app settings inside c.write(...)
c.write(|tx| {
    tx.raw_execute(
        "INSERT INTO app_bookmarks (id, object_id, note) VALUES (?1, ?2, ?3)",
        params!["b1", &id, "Hero shot"],
    )?;
    tx.set_app_setting("ui_theme", b"dark")?;
    Ok(())
})?;

// Read from any table (including `nvlhd_*`)
let notes = c.raw_query(
    "SELECT note FROM app_bookmarks WHERE object_id = ?1",
    params![&id],
    |row| row.get::<_, String>(0),
)?;
let theme = c.app_setting_str("ui_theme")?;
```

**Authorizer rules:**
- `raw_query` is strictly read-only (`SELECT` only, no `PRAGMA`), and may read any table.
- `raw_execute` / `raw_execute_batch` may only write or alter non-`nvlhd_*` tables. Modifying `nvlhd_*` tables, running `BEGIN`/`COMMIT`/`SAVEPOINT`, `ATTACH`/`DETACH`, or setting `PRAGMA`s returns `Error::Denied`.

`migrate_app` runs each step in its own transaction and records the new version with it, so an interrupted migration resumes at the step that failed. It returns `Error::Unsupported` if the container's application schema is newer than `target`. Use `c.app_schema_version()` to read the current version, and `tx.delete_app_setting(key)` to remove a setting.

---

## 7. Maintenance & Operations

### LUKS-style key slots & custom authentication

Like LUKS, a locked container encrypts all pages under one random `vault_key` and supports up to **16 mixed key slots** in its superblock wrapping that key. Adding or revoking a slot only updates the superblock—no data pages are rewritten:

- **`Password` slots** — Argon2id-derived KEK (`add_password_slot`, `Unlock::Password`).
- **`RawKey` slots** — direct 32-byte KEK with a 16-byte tag and no KDF cost, ideal for recovery keys, OS keychains, or DPAPI (`add_raw_key_slot`, `Unlock::RawKey`).
- **`Custom` slots** — 16-byte authenticator tag + up to 48 bytes of public metadata (e.g. FIDO2 `hmac-secret` challenge, credential ID, ephemeral X25519 pubkey, or KMS key ID), unlocked via a caller-supplied resolver (`add_custom_slot`, `Unlock::Custom`).

Each slot has a stable `SlotId` (revoking one slot never shifts another slot's ID), and removing the last remaining slot is refused so a locked container cannot be orphaned.

```rust
use nvlhd::{KdfParams, Unlock, Zeroizing, slot_tag_from_str};

// Enroll a 32-byte recovery key and a custom FIDO2/hardware-token slot alongside a password:
let recovery_id = c.add_raw_key_slot(&recovery_kek, slot_tag_from_str("recovery-v1")?)?;
let hw_id = c.add_custom_slot(&hw_kek, slot_tag_from_str("fido2-hmac-v1")?, challenge)?;

// Inspect available slots before unlocking (no secrets exposed):
let header = nvlhd::Container::peek("vault.nvlhd")?;
// header.slots lists each SlotId, kind, tag, and custom metadata.

// Unlock targeting a specific custom slot:
let c = nvlhd::Container::open(
    "vault.nvlhd",
    Unlock::Custom {
        slot_id: Some(hw_id),
        resolve: &|slot| Ok(Some(Zeroizing::new(derive_from_token(slot.metadata)))),
    },
    nvlhd::OpenOptions::default(),
)?;

// Revoke a compromised credential by its stable SlotId:
c.remove_key_slot(recovery_id)?;
```

See [`examples/custom_auth.rs`](../examples/custom_auth.rs) for a complete runnable walkthrough.

### Replace all slots or remove the password

`set_key` replaces every key slot with a single password or open slot without re-encrypting any data pages. Because the vault key itself does not change, an older copy of the file still opens with its old credentials. Removing the password stores the key in the file in plaintext.

```rust
use nvlhd::KdfParams;

// Replace all slots with one password
c.set_key(Some("new passphrase"), KdfParams::default())?;

// Remove password (convert to Open mode)
c.set_key(None, KdfParams::default())?;
```

### Compact & trim

```rust
// Defragment streams, small-object segments, and TOC extents, then truncate the file.
// `progress` runs after each committed batch.
let stats = c.compact(|progress| {
    println!("moved {} streams, {} segments", progress.streams_moved, progress.segments_moved);
})?;
println!("{} index extents moved, file is now {} bytes", stats.index_extents_moved, stats.file_size);

// Or just truncate trailing free space without moving anything (returns the new file size in bytes):
let file_size = c.trim()?;
```

### Check & repair

```rust
// Fast check: SQLite integrity, foreign keys, extent bounds, non-overlapping ranges
// (including slots inside small-object segments)
let report = c.check(false)?;

// Deep check: also reads every stream, authenticating its pages and checking its seal and content digest
// (free pages are not read)
let deep = c.check(true)?;
if !deep.is_clean() {
    for problem in &deep.problems {
        eprintln!("problem: {problem}");
    }
}

// Rebuild free lists from live references and trim trailing unused pages
// (fixes lost or doubly-free space, not overlapping data)
c.repair()?;
```

`check` works on read-only containers. `compact`, `trim`, `repair`, `set_key` and `set_incomplete` need a writable one (`Error::ReadOnly` otherwise).

---

## 8. Error Handling & Threading

### Common `nvlhd::Error` variants

| Error | Typical meaning |
| --- | --- |
| `Error::NotContainer` | Neither superblock slot starts with the `NVLHD` magic bytes |
| `Error::AppIdMismatch` | Container's `app_id` did not match `OpenOptions::expected_app_id` |
| `Error::Unsupported(&'static str)` | Newer format version, unknown required feature or key slot kind, newer index or application schema, or the index extent map is full |
| `Error::MissingPassword` | Container is password-protected and `Unlock::Open` was passed |
| `Error::PasswordNotExpected` | Container is `Open` and `Unlock::Password` was passed |
| `Error::Crypto` | Wrong password (the key slot failed to unwrap) |
| `Error::Locked` | Container is already open in this process, or locked by another process |
| `Error::ReadOnly` | Write attempted on a read-only container |
| `Error::Incomplete` | Container has `INCOMPLETE` set (e.g. an unfinished conversion) |
| `Error::NotFound(&'static str)` | Requested stream does not exist (`read_stream`, `open_stream`, ...) |
| `Error::Invalid(&'static str)` | Bad argument, e.g. a nested `c.write` or invalid KDF parameters |
| `Error::Denied(String)` | `raw_execute` / `raw_query` violated authorizer rules |
| `Error::Corrupt(String)` | A page or the superblock failed authentication, structural corruption, or a failed decompression / seal check |
| `Error::Db` / `Error::Io` | Underlying SQLite or file-system error (e.g. a constraint violation in your own SQL) |

Lookups that may legitimately miss return `Option` instead of `NotFound`: `c.object(id)`, `c.meta(..)`, `c.stream_info(..)`, `c.find_tag(..)`, `c.app_setting(..)`.

### Multi-threaded usage & concurrent readers

- **Concurrent reads alongside writes:** Call `let reader = c.reader()?;` to spawn a `Send`, compile-time read-only `Reader` handle. Readers share the container's in-memory WAL/SHM and can run queries and stream reads concurrently on background threads while `Container` writes. Drop all spawned `Reader`s before calling `c.close()`.
- **Detached streaming:** `c.open_stream(&id, name)?` (and `reader.open_stream(&id, name)?`) returns a `'static + Send` `StreamReader` (plus `.decoded()` and `.decoded_seekable()` for `Codec::ZstdSeekable`). Move it freely to HTTP or media worker threads; its extents stay pinned until it drops.
- **Large payloads without RAM spikes:** Use `tx.put_stream_reader(&id, name, codec, Alloc::BestFit, reader)?` to stream multi-gigabyte inputs with ~2 MiB RAM, and `read_stream_into` / `read_stream_range_into` to reuse read buffers.
- **Sharing the writer:** `Container` is `Send` but `!Sync`. If multiple threads need to write, wrap `Container` in `Arc<Mutex<Container>>`, run `Encoded::encode(...)` before locking, and batch writes into a single `c.write(...)` call.
