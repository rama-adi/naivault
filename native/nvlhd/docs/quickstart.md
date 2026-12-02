# NVLHD Quickstart & Developer Guide

A practical, step-by-step guide to using `nvlhd` in your Rust application, from creating your first container to batching writes, streaming reads, custom SQL tables, maintenance, and error handling.

- Want to understand how `nvlhd` works under the hood? Read [`architecture.md`](architecture.md).
- Need exact byte offsets, crypto details, or SQL DDL? Read [`format.md`](format.md).

---

## 1. Setup

`nvlhd` uses Rust edition 2024 and bundles SQLite via `rusqlite` (no system SQLite or OpenSSL required). Add it to your `Cargo.toml`:

```toml
[dependencies]
nvlhd = { path = "path/to/naivault/native/nvlhd" }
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

// Option B: Open container (no password required; still page-encrypted & integrity-checked)
let open_c = Container::create("open.nvlhd", NewKey::Open, CreateOptions::default())?;
```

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

// Read-only open (writes return Error::ReadOnly)
let ro = Container::open(
    "vault.nvlhd",
    Unlock::from_option(Some("correct horse battery staple")),
    OpenOptions {
        read_only: true,
        allow_incomplete: false,
        sync: SyncMode::Normal,
    },
)?;
```

> **Tip:** On macOS/Apple platforms, set `sync: SyncMode::Full` in `CreateOptions` / `OpenOptions` if you want `F_FULLFSYNC` durability across power loss.

### Closing cleanly

Always prefer calling `c.close()?` at the end of a session. `Drop` also closes the container, but `close()` returns any I/O error and marks the superblock `clean = 1` (skipping free-list reconciliation on the next open).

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

    // Streams >= 64 KiB go to arena extents; < 64 KiB pack into 1 MiB segments automatically.
    tx.put_stream(&id, "image", &encoded_image)?;
    tx.put_stream(&id, "thumb", &encoded_thumb)?;

    // Small inline metadata lives right inside the SQLite index.
    tx.put_meta(&id, "exif", br#"{"camera":"X-T5"}"#, Codec::Zstd)?;

    Ok(id)
})?;
```

### Batch your imports

Because the embedded index runs with `journal_mode = DELETE` and `synchronous = EXTRA`, each `c.write(...)` commit performs multiple fsyncs. When importing many files, encode them first (e.g. across worker threads) and commit them in batches of 50–500 objects inside a single `c.write(|tx| { ... })`.

### Updating & deleting

- **Overwrite a stream:** Calling `tx.put_stream(&id, "image", &new_data)` writes the new bytes to fresh pages and frees the old pages only when the transaction commits.
- **Delete a stream:** `tx.delete_stream(&id, "thumb")?`
- **Delete an object:** `tx.delete_object(&id)?` deletes the object, its metadata, its collection/tag links, and frees all of its stream pages.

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

### Reading streams (full, range, and `Read + Seek`)

```rust
use std::io::{Read, Seek, SeekFrom};

// 1. Full read (decompresses and verifies SHA-256 digest of stored bytes)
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

---

## 6. Custom Application Tables & Settings

You can store your own SQLite tables and key-value settings in the same encrypted index:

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
- `raw_query` is strictly read-only (`SELECT` only), and may read any table.
- `raw_execute` / `raw_execute_batch` may only write or alter non-`nvlhd_*` tables. Modifying `nvlhd_*` tables, running `BEGIN`/`COMMIT`/`SAVEPOINT`, `ATTACH`/`DETACH`, or setting `PRAGMA`s returns `Error::Denied`.

---

## 7. Maintenance & Operations

### Change or remove the password

Re-wraps the vault key in the superblock without re-encrypting any data pages:

```rust
use nvlhd::KdfParams;

// Set or change password
c.set_key(Some("new passphrase"), KdfParams::default())?;

// Remove password (convert to Open mode)
c.set_key(None, KdfParams::default())?;
```

### Compact & trim

```rust
// Defragment streams, small-object segments, and TOC extents, then truncate the file.
let stats = c.compact(|progress| {
    println!("moved {} streams, {} segments", progress.streams_moved, progress.segments_moved);
})?;

// Or just truncate trailing free space without moving anything:
let pages_trimmed = c.trim()?;
```

### Check & repair

```rust
// Fast check: SQLite integrity, foreign keys, extent bounds, non-overlapping ranges
let report = c.check(false)?;

// Deep check: also decrypts and verifies every page and SHA-256 stream digest
let deep = c.check(true)?;
if !deep.is_clean() {
    for problem in &deep.problems {
        eprintln!("problem: {problem}");
    }
}

// Rebuild free lists from live references and trim trailing unused pages
c.repair()?;
```

---

## 8. Error Handling & Threading

### Common `nvlhd::Error` variants

| Error | Typical meaning |
| --- | --- |
| `Error::NotContainer` | File does not start with the `NVLHD` magic bytes |
| `Error::MissingPassword` | Container is password-protected and `Unlock::Open` was passed |
| `Error::PasswordNotExpected` | Container is `Open` and `Unlock::Password` was passed |
| `Error::Crypto` | Wrong password, or a superblock/page failed AES-GCM / HMAC authentication |
| `Error::Locked` | Container is already open in this or another process |
| `Error::ReadOnly` | Write attempted on a read-only container |
| `Error::Incomplete` | Container has `INCOMPLETE` set (e.g. an unfinished conversion) |
| `Error::NotFound(&'static str)` | Requested stream/object does not exist |
| `Error::Denied(String)` | `raw_execute` / `raw_query` violated authorizer rules |
| `Error::Corrupt(String)` | Structural corruption or failed decompression / digest check |

### Multi-threaded usage

`Container` owns a `rusqlite::Connection` and is `Send` but `!Sync`. To share a container across threads:

1. Wrap it in `Arc<Mutex<Container>>`.
2. Keep the lock hold time short: run `Encoded::encode(...)` on worker threads **before** locking the mutex, and batch writes into a single `c.write(...)` call.
