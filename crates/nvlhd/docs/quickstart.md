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

Most programs need only the prelude:

```rust
use nvlhd::prelude::*; // Container, Reader, Tx, ReadOps, Options, KeySpec, Codec, Encoded, ObjectId, TagId, CollectionId
```

`ReadOps` is the trait that holds every read. It is implemented by `Container`, `Reader` and `Tx`, so the same calls work on all three; import it (the prelude does) for its methods to resolve.

---

## 2. Creating, Peeking, and Opening a Container

Every create and open goes through `Container::options()`, a builder that collects credentials and settings and ends in `.create(path)` or `.open(path)`.

### Create a new container

`.create(path)` creates a brand-new `.nvlhd` file (failing if the path already exists):

```rust
use nvlhd::prelude::*;

// Option A: Password-protected (Argon2id-wrapped vault key, default KDF:
// 64 MiB, 3 iterations, 1 lane)
let c = Container::options()
    .password("correct horse battery staple")
    .create("vault.nvlhd")?;

// Option B: Unprotected (no credentials). Pages are still encrypted, but the
// key is stored in the file, so anyone with the file can read it.
let open_c = Container::options().create("open.nvlhd")?;

// Custom KDF parameters, a raw key or a custom-auth key: pass a KeySpec.
let tuned = Container::options()
    .key(KeySpec::Password {
        password: "correct horse battery staple",
        kdf: nvlhd::KdfParams { memory_cost_kib: 256 * 1024, time_cost: 4, parallelism: 1 },
    })
    .create("tuned.nvlhd")?;
```

Use an unprotected container only when you don't need confidentiality. Its checksums catch accidental corruption, not deliberate tampering (see [`format.md`](format.md) §6).

`.incomplete()` on create marks a container `INCOMPLETE` (for example, while converting from another store). Opens refuse it with `Error::Incomplete` unless they also pass `.incomplete()`; `c.mark_complete()` clears the flag (and `c.mark_incomplete()` sets it again). `.existing_key(vault_key, slot)` creates a container around a vault key and key slot you already have (`KeySlot::unprotected` or `KeySlot::wrapped_password`).

### Peek before unlocking

Before prompting a user for a password, inspect the plaintext superblock with `Container::is_container` and `Container::peek`:

```rust
use nvlhd::Container;

// false for a missing file or one that is not a container at all; true for a
// container, even a damaged or newer one (which `peek`/`open` then refuse).
if Container::is_container("vault.nvlhd")? {
    let header = Container::peek("vault.nvlhd")?;
    println!(
        "app={} protected={} password={} clean={} incomplete={}",
        header.app_id,
        header.is_protected(),
        header.has_password(),
        header.clean,
        header.incomplete,
    );
    // header.password_kdf() holds the Argon2id parameters of a password slot;
    // header.slots lists every key slot (see §7).
}
```

### Open an existing container

```rust
use nvlhd::prelude::*;
use nvlhd::{Access, IoProfile, SyncMode};

// Read-write open
let c = Container::options()
    .password("correct horse battery staple")
    .open("vault.nvlhd")?;

// Read-only open: every write returns Error::ReadOnly.
let ro = Container::options()
    .password("correct horse battery staple")
    .read_only()
    .open("vault.nvlhd")?;

// Read-write if the file and folder allow it, else read-only
// (check `c.is_writable()`).
let either = Container::options()
    .password("correct horse battery staple")
    .access(Access::ReadWriteOrReadOnly)
    .open("vault.nvlhd")?;

// Network / SMB / NFS / cloud-sync friendly open (single-file embedded WAL,
// lockfile locking, contiguous reads, generation fencing):
let nas = Container::options()
    .password("correct horse battery staple")
    .io(IoProfile::Network)
    .open("vault.nvlhd")?;
```

Opening an unprotected container without credentials just works; passing a password to one returns `Error::NotProtected`, and opening a protected one without credentials returns `Error::CredentialsRequired`.

> **Recommended — set an `app_id` for custom apps:** If your application adds custom SQL tables, custom key-slot authenticators, or app-specific stream/metadata conventions, stamp every container with your own 16-byte `app_id` (`const MY_APP: AppId = AppId::new("MY-APP-V1");` then `.app_id(MY_APP)` on create) and require it on open (`.app_id(MY_APP)` on open). That way different apps using `.nvlhd` never accidentally open each other's containers (`Error::AppIdMismatch { expected, found }` before any KDF runs), while generic `nvlhd` tools (`peek`, `check`, `compact`, `repair`) still recognize the file.
>
> **Other tips:**
> - On macOS/Apple platforms, pass `.sync(SyncMode::Full)` for `F_FULLFSYNC` durability across power loss.
> - Use LUKS-style mixed key slots (`Password`, `RawKey`, `Custom`) to combine passwords, recovery keys, OS keychains, and hardware tokens on one container — see [§7 LUKS-style key slots](#luks-style-key-slots--custom-authentication) and [`examples/custom_auth.rs`](../examples/custom_auth.rs).

A writable open takes an exclusive OS lock. A read-only open takes a shared lock, so several processes can read the same container while nobody is writing it. Within one process, a file can be open through only one `Container` at a time; a second open returns `Error::Locked`.

### Closing cleanly

Prefer calling `c.close()?` at the end of a session. `Drop` also closes the container, but ignores errors. `close()` returns any I/O error, truncates trailing free space, and marks the superblock `clean = 1` so the next open skips free-list reconciliation. If a rolled-back write could not return its pages or a `-wal` is left behind, the container stays unclean and the next writable open reconciles it. If a `Reader` (§8) is still open, `close()` flushes and closes the index but leaves the file as after a crash, and returns `Error::ReadersOpen`; the next open recovers it.

---

## 3. Writing Objects, Streams, and Metadata

Every mutation runs in a transaction, a `Tx`. The usual form is `c.write(|tx| { ... })`, which commits when the closure returns `Ok` and rolls back when it returns `Err`. `c.transaction()?` hands you the `Tx` itself: call `tx.commit()?` to keep its writes; `tx.rollback()`, or just dropping it, discards them.

`write` returns `nvlhd::Result`. When the body has to return your own error type, use `c.try_write(|tx| { ... })`: it works the same, and `?` converts nvlhd errors through your `From<nvlhd::Error>` impl:

```rust
fn import(c: &mut Container, png: &[u8]) -> Result<ObjectIdBuf, AppError> {
    c.try_write(|tx| {
        if png.len() > MAX_IMPORT {
            return Err(AppError::TooBig); // rolls back
        }
        let id = tx.create_object("image/png")?;
        tx.write_stream(&id, "image").bytes(png, Codec::None)?;
        Ok(id)
    })
}
```

When the result is `?`'d rather than returned, name the error type once, for example by ending the body with `Ok::<_, AppError>(value)`.

A `Tx` implements `ReadOps` too, and its reads see its own uncommitted writes.

### Pre-compress outside the transaction

Compression (`Codec::Zstd` level 3, `Codec::ZstdMax` level 19, `Codec::ZstdSeekable` framed zstd, or `Codec::None`) is CPU-bound and needs no container access. Encode payloads **before** calling `c.write(...)`, e.g. on worker threads:

```rust
use nvlhd::prelude::*;
use nvlhd::{NewObject, unix_now};

let image_bytes = std::fs::read("photo.png")?;
let thumb_bytes = std::fs::read("thumb.webp")?;

// `compress` keeps the plain bytes (Codec::None) if zstd does not shrink them;
// `Encoded::encode` always uses the codec you name; `Encoded::plain` never compresses.
let encoded_image = Encoded::compress(&image_bytes, Codec::Zstd)?;
let encoded_thumb = Encoded::plain(thumb_bytes);

let id = c.write(|tx| {
    // A time-ordered UUID v7 id and the current time, unless you say otherwise:
    // NewObject::new("image/png").with_id(ObjectId::new("my-id")).created_at(ts)
    let id = tx.create_object(NewObject::new("image/png").created_at(unix_now()))?;

    // Streams whose stored (post-compression) size is >= 64 KiB go to arena
    // extents; smaller ones pack into 1 MiB segments automatically.
    tx.write_stream(&id, "image").encoded(&encoded_image)?;
    tx.write_stream(&id, "thumb").encoded(&encoded_thumb)?;

    // Or compress inside the transaction:
    tx.write_stream(&id, "caption").bytes(b"a red barn at dusk", Codec::None)?;

    // Small inline metadata lives right inside the SQLite index.
    tx.put_meta(&id, "exif", br#"{"camera":"X-T5"}"#, Codec::Zstd)?;

    Ok(id)
})?;
```

`tx.create_object("image/png")` is shorthand for `NewObject::new("image/png")`.

`write_stream` returns a builder that ends in one of:

- `.bytes(&plain, codec)` — compress (exactly with `codec`) and write.
- `.encoded(&encoded)` — write bytes you already encoded.
- `.reader(impl Read, codec)` — stream from a reader with bounded memory (~2 MiB), for inputs of any size.

Each returns the stored stream's `StreamInfo` (codec, plain and stored sizes, placement, content digest). Before the terminal, `.alloc(Alloc::Front)` places the stream in the lowest free pages instead of the best-fitting free range; rewriting streams that way slides them toward the front of the file.

### Batch your imports

Each commit performs one fsync (the index's write-ahead log), plus one more if it wrote streams (their pages must reach storage first; with `SyncMode::Full` on Apple platforms that one is a cheaper write barrier). When importing many files, encode them first (e.g. across worker threads) and commit them in batches of 50–500 objects inside a single `c.write(|tx| { ... })`.

### Updating & deleting

- **Overwrite a stream:** writing `tx.write_stream(&id, "image")` again puts the new bytes on fresh pages and frees the old ones only when the transaction commits.
- **Delete a stream:** `tx.delete_stream(&id, "thumb")?` (returns `false` if it did not exist)
- **Delete metadata:** `tx.delete_meta(&id, "exif")?`
- **Delete an object:** `tx.delete_object(&id)?` deletes the object, its metadata, its collection and tag links, and frees all of its stream pages (returns `false` if it did not exist). The tags themselves remain; drop the ones nothing links to any more with `delete_orphaned_tags`:

```rust
c.write(|tx| {
    tx.delete_object(&id)?;
    tx.delete_orphaned_tags()?;
    Ok(())
})?;
```

---

## 4. Collections and Namespaced Tags

Collections and tags live entirely in the encrypted SQLite index, so organizing objects never copies or moves stream bytes.

```rust
c.write(|tx| {
    // Collections
    let fav = tx.create_collection("Favorites")?;
    tx.add_to_collection(&id, &fav)?;
    tx.rename_collection(&fav, "Best Photos")?;

    // Namespaced tags: get-or-create by (namespace, normalized text)
    let landscape = tx.ensure_tag(("subject", "landscape"))?;
    let camera = tx.ensure_tag(("camera", "Fujifilm X-T5"))?;

    tx.link_tag(&id, &landscape)?;
    // With an integer qualifier (e.g. subject index, confidence bucket):
    tx.link_tag_qualified(&id, &camera, 0)?;

    Ok(())
})?;
```

Linking the same `(object, tag, qualifier)` twice is a no-op (`link_tag` returns `false`), so you can link every token of a caption without deduplicating first. Tag text is matched after trimming and lowercasing, so `tx.ensure_tag(("camera", " fujifilm x-t5"))` returns the same tag as above.

Other tag and collection operations: `unlink_tag` (every qualifier of one tag), `unlink_tags` (every tag of an object), `delete_orphaned_tags`, `clear_tags`, `remove_from_collection`, `delete_collection` (objects stay). To keep existing IDs and timestamps when importing, pass the builders: `NewTag::new(ns, text).with_id(..).created_at(..)` and `NewCollection::new(title).with_id(..).created_at(..)`. Linking to an object, tag or collection that does not exist returns `Error::NotFound(Entity::..)`.

---

## 5. Querying and Reading

### Filtering, sorting, and paging

```rust
use nvlhd::Sort;

let page = c
    .query()
    .kind("image/png")
    .in_collection(&fav)          // each call adds one more collection to be in
    .tag("subject", "landscape")  // exact match on (namespace, normalized text)
    .text("fuji")                 // substring search across tags & collection titles
    .created_since(1_700_000_000) // inclusive; also created_before (exclusive)
    .sort(Sort::Newest)           // or Sort::Oldest
    .offset(0)
    .limit(50)
    .page()?;                     // QueryPage { hits, total }

for hit in &page.hits {
    println!("{} @ {}", hit.id, hit.created_at);
}
```

Run a query with `.fetch()?` (the hits in the offset and limit), `.page()?` (those plus the total match count), or `.count()?` (the count alone).

How filters combine:
- All filters are ANDed. Each `in_collection(id)` and `tag(ns, text)` call adds another condition.
- `membership(..)` says which collections objects must be in: `Membership::Any` (the default), `InSome`, `InNone`, `AnyOf(ids)` or `AllOf(ids)`. A later call replaces an earlier one; an empty `AnyOf`/`AllOf` matches nothing.
- `.text(..)` with a selective query (a few matching tags and collections) runs through the link indexes; a broad one scans the objects the other filters let through and tests each against the read cache.

### Reading tags & collections via the read cache

Avoid N+1 SQL queries when rendering a list of objects by reading from the in-memory `ReadCache`:

```rust
{
    let cache = c.cache()?;
    for hit in &page.hits {
        let tags: Vec<&str> = cache.object_tags(&hit.id).map(|t| t.text.as_str()).collect();
        let cols: Vec<&str> = cache
            .object_collections(&hit.id)
            .map(|col| col.title.as_str())
            .collect();
        println!("{}: tags={tags:?}, collections={cols:?}", hit.id);
    }
} // drop the guard before the next write
```

`ReadCache` also offers `object_links(id)` (tags and collections at once), `tag_counts(visible)` (tag usage across a set of objects), `linked_tags()`, `matches_text()` and `linked_object_count()`. Committed writes keep it current, on the container and on every `Reader`. `c.clear_cache()` drops it to free memory; the next use rebuilds it.

Other lookups: `c.object(&id)?` (kind and `created_at`), `c.objects(ids)?`, `c.find_tag(ns, text)?`, `c.tag(&tag_id)?`, `c.tag_links(&id)?`, `c.collections()?` (with object counts) and `c.collection_ids(&id)?`.

### Reading streams (full and `Read + Seek`)

`c.stream(&id, name)` names a stream; its methods read it:

```rust
use std::io::{Read, Seek, SeekFrom};

// 1. Full read: authenticates every page, verifies the stream's seal, decompresses.
//    None if the stream does not exist.
let full_png: Option<Vec<u8>> = c.stream(&id, "image").read()?;

// 2. The same into a buffer you reuse across reads (returns false if missing).
let mut buf = Vec::new();
c.stream(&id, "image").read_into(&mut buf)?;

// 3. Read + Seek over the plain bytes, for every codec. Pins its pages until dropped.
let mut reader = c.stream(&id, "thumb").open()?.expect("thumb exists");
reader.seek(SeekFrom::Start(64))?;
let mut chunk = [0u8; 256];
reader.read_exact(&mut chunk)?;

// 4. Size, codec, placement and digest without reading any data.
let info = c.stream(&id, "image").info()?;

// 5. The stored bytes as `Encoded`, to copy into another container without recompressing.
let encoded = c.stream(&id, "image").read_encoded()?;

// 6. Inline metadata
let exif: Option<Vec<u8>> = c.meta(&id, "exif")?;
```

Seeking costs depend on the codec: `Codec::None` and `Codec::ZstdSeekable` jump straight to the page or frame that holds the offset; `Zstd` and `ZstdMax` decode forward to it (and restart from the beginning to go backwards), so prefer `ZstdSeekable` for large streams you read at random.

Only the full reads (`read`, `read_into`, `read_encoded`) check the stream's seal, a SHA-256 over the authentication tags of its pages, which catches an older page put back in place. A `StreamReader` authenticates every page it touches but never sees the whole stream, so it can't check the seal.

To list streams without naming them: `c.streams()` with filters `.object(id)`, `.named(n)`, `.codec(c)`, `.not_codec(c)`, `.order(StreamOrder::Position)` and `.limit(n)`, ending in `.fetch()?` (each stream's object, name and `StreamInfo`) or `.totals()?` (counts and plain/stored byte totals).

---

## 6. Custom Application Tables & Settings

You can store your own SQLite tables and key-value settings in the same encrypted index. When extending `nvlhd` with your own schema or app-specific behavior, stamp a unique `app_id` at creation and require it on open (§2) so containers from different applications are cleanly told apart.

```rust
use nvlhd::Migration;
use nvlhd::rusqlite::params;

/// Schema steps, in order: a container at version `n` has run the first `n`.
/// Append new steps; never edit or reorder shipped ones.
const MIGRATIONS: &[Migration] = &[
    |tx| tx.raw_execute_batch(
        "CREATE TABLE app_bookmarks (
            id TEXT PRIMARY KEY,
            object_id TEXT NOT NULL,
            note TEXT NOT NULL
        );",
    ),
    |tx| tx.raw_execute_batch("CREATE INDEX app_idx_bookmarks_obj ON app_bookmarks(object_id);"),
];

let ran = c.migrate(MIGRATIONS)?; // how many steps ran (0 when up to date)

// Write to application tables & app settings inside a transaction
c.write(|tx| {
    tx.raw_execute(
        "INSERT INTO app_bookmarks (id, object_id, note) VALUES (?1, ?2, ?3)",
        params!["b1", &id, "Hero shot"],
    )?;
    tx.set_app_setting("ui_theme", "dark")?;
    Ok(())
})?;

// Read application tables
let notes = c.raw_query(
    "SELECT note FROM app_bookmarks WHERE object_id = ?1",
    params![&id],
    |row| row.get::<_, String>(0),
)?;
let theme = c.app_setting_str("ui_theme")?;
```

**Authorizer rules:**
- `raw_query` / `raw_query_first` / `prepare_raw_query` are strictly read-only (`SELECT` only, no `PRAGMA`) and may read only application tables. The container's own `nvlhd_*` tables are read through the typed API, so their layout can change without breaking you.
- `raw_execute` / `raw_execute_batch` / `prepare_raw_execute` (on a `Tx`) may only write or alter application tables. Touching `nvlhd_*` tables, running `BEGIN`/`COMMIT`/`SAVEPOINT`, `ATTACH`/`DETACH`, or setting `PRAGMA`s returns `Error::Denied`.

Because application tables cannot reference `nvlhd_*` tables, rows that point at objects are yours to clean up: delete them in the same transaction as the object.

`migrate` runs each step in its own transaction and records the new version with it, so an interrupted migration resumes at the step that failed. It returns `Error::SchemaTooNew { found, supported }` if the container's application schema is newer than your list of steps (an older build opening a newer file). It needs a writable container only when a step has to run. Use `c.app_schema_version()` to read the current version, and `tx.delete_app_setting(key)` to remove a setting.

---

## 7. Maintenance & Operations

### LUKS-style key slots & custom authentication

Like LUKS, a protected container encrypts all pages under one random `vault_key` and supports up to **16 mixed key slots** in its superblock wrapping that key. Adding or revoking a slot only updates the superblock—no data pages are rewritten. Each kind is a `KeySpec`, used both to add a slot and to open with it:

- **`KeySpec::Password` / `KeySpec::password(pw)`** — Argon2id-derived KEK (`.password(pw)` on the options builder is the shorthand).
- **`KeySpec::raw_key(&kek, tag)`** — direct 32-byte KEK with a 16-byte `SlotTag` and no KDF cost, ideal for recovery keys, OS keychains, or DPAPI.
- **`KeySpec::custom(&kek, tag, metadata)`** — 16-byte authenticator tag + up to 48 bytes of public metadata (e.g. FIDO2 `hmac-secret` challenge, credential ID, ephemeral X25519 pubkey, or KMS key ID). To open, `.resolve_custom(&resolver)` derives the KEK from each custom slot's public metadata.

Each slot has a stable `SlotId` (revoking one slot never shifts another slot's ID), and removing the last remaining slot is refused (`Error::Invalid`) so a protected container cannot be orphaned.

```rust
use nvlhd::prelude::*;
use nvlhd::{SlotTag, Zeroizing};

const RECOVERY: SlotTag = SlotTag::new("recovery-v1");
const FIDO2: SlotTag = SlotTag::new("fido2-hmac-v1");

// Enroll a 32-byte recovery key and a custom FIDO2/hardware-token slot alongside a password:
let recovery_id = c.add_key_slot(KeySpec::raw_key(&recovery_kek, RECOVERY))?;
let hw_id = c.add_key_slot(KeySpec::custom(&hw_kek, FIDO2, challenge))?;

// Inspect available slots before unlocking (no secrets exposed):
let header = Container::peek("vault.nvlhd")?;
// header.slots lists each SlotId and kind (with tags and custom metadata);
// header.slots_tagged(FIDO2) finds the ones with a tag.

// Unlock through one specific custom slot:
let resolve = |slot: &nvlhd::CustomSlotRef<'_>| {
    Ok(Some(Zeroizing::new(derive_from_token(slot.metadata))))
};
let mut c = Container::options()
    .resolve_custom(&resolve)
    .only_slot(hw_id)
    .open("vault.nvlhd")?;

// Revoke a compromised credential by its stable SlotId:
c.remove_key_slot(recovery_id)?;
```

A resolver returns `Ok(None)` to skip a slot it cannot unlock. Credentials that unlock no slot return `Error::WrongKey`. See [`examples/custom_auth.rs`](../examples/custom_auth.rs) for a complete runnable walkthrough.

### Replace all slots or remove protection

`set_key` replaces every key slot with a single one without re-encrypting any data pages; on an unprotected container it adds protection. `remove_protection` replaces every slot with an unprotected one, which stores the key in the file in plaintext. Because the vault key itself does not change, an older copy of the file still opens with its old credentials. To revoke old credentials for good, write a rekeyed copy (see [Revoking a key](#revoking-a-key-rekeyed-copies)).

```rust
// Replace all slots with one password
c.set_key(KeySpec::password("new passphrase"))?;

// Remove protection (anyone with the file can then read it)
c.remove_protection()?;
```

### Progress and cancellation

Compaction, checks and backups take the same progress callback: `FnMut(&Progress) -> ControlFlow<()>`. A `Progress` has a `phase` (a `Phase`, such as `MovingStreams` or `Copying`), and `done` and `total`, which count the whole operation's work in pages: `done` only grows, never passes `total`, and `total` is fixed when the operation starts, so `p.fraction()` drives one progress bar. Return `ControlFlow::Break(())` to stop. What stopping means depends on the operation:

| Operation | Stopped with `Break` |
| --- | --- |
| `c.compact().run()` | `Err(Error::Cancelled)`; every batch committed so far stays |
| `c.check_with(depth).run()` | `Ok(report)` with `report.complete == false`: the problems found so far |
| `c.backup().to_path(dest)` | `Err(Error::Cancelled)`; the temporary file is deleted, `dest` never appears |
| `c.backup().to_writer(w)` | `Err(Error::Cancelled)`; `w` keeps the bytes written so far |

```rust
use std::ops::ControlFlow;
use nvlhd::Progress;

fn bar(p: &Progress) -> ControlFlow<()> {
    eprint!("\r{:<28} {:>3.0}%", p.phase.to_string(), p.fraction() * 100.0);
    ControlFlow::Continue(())
}
```

`Error::Cancelled` has `ErrorKind::Cancelled`.

### Stats

`c.stats()?` returns a `ContainerStats` (it works on any handle, read-only too): the file size; the arena's pages by use (index, extent-placed streams, small-object segments and their free slots, free pages, the free pages that end the arena, the embedded write-ahead log); object and stream counts; and un-checkpointed log bytes. Three methods say what maintenance would do:

- `reclaimable_bytes()`: what `compact` (which trims at the end) would give back now. It is worked out by playing compaction's moves on the current layout, so a hole too small for the index extent after it does not count; neither do free slots inside small-object segments, the embedded log, or leaked pages (`repair` returns those).
- `trimmable_bytes()`: what `trim` gives back without moving anything: the free pages that end the arena.
- `fragmentation()`: the share of the used arena that is holes, `(free_pages - tail_free_pages) / (arena_pages - tail_free_pages)`. `0.0` means packed at the front.

```rust
let stats = c.stats()?;
if stats.reclaimable_bytes() > 64 << 20 {
    c.compact().run()?;
}
```

### Compact & trim

`c.compact()` returns a `Compact`; set a progress callback or a time budget, then `run()` it. It moves streams, small-object segments and index extents toward the front, then truncates the free tail. Every batch commits on its own.

```rust
use std::time::Duration;

// All of it, with a progress bar:
let stats = c.compact().progress(bar).run()?;
println!("{} bytes back, {} pages moved", stats.reclaimed_bytes(), stats.pages_moved);

// Or a slice of idle time, like SQLite's incremental_vacuum: it starts no new
// batch after the budget, trims, and returns. The next run picks up where it
// left off.
let slice = c.compact().budget(Duration::from_millis(50)).run()?;
if !slice.completed {
    // schedule another slice
}

// Truncate trailing free space without moving anything (returns the new file size):
let file_size = c.trim()?;
```

`CompactStats` has `streams_moved`, `segments_moved`, `index_extents_moved`, `pages_moved`, `file_size_before`, `file_size` and `completed`. A run can overrun its budget by about one batch (64 streams or 8 MiB, or one segment or index extent).

### Check & repair

`c.check(depth)` is the one-liner; `c.check_with(depth)` returns a `Check` that takes a progress callback. Both work on any handle and never change the file. Finding problems is not an error: they are in the report.

```rust
use nvlhd::{CheckDepth, Problem};

// Quick: SQLite integrity and foreign keys, and the page layout: every range inside
// the file, none overlapping (including slots inside small-object segments), none leaked.
let report = c.check(CheckDepth::Quick)?;

// Deep: also reads every stream, authenticating its pages and checking its seal and
// content digest (free pages are not read).
let report = c.check_with(CheckDepth::Deep).progress(bar).run()?;
for problem in &report.problems {
    eprintln!("{problem} (repair fixes it: {})", problem.fixed_by_repair());
}
if report.needs_repair() {
    // Rebuild the free lists from what the index uses, and trim.
    c.repair()?;
}
for (object, stream) in report.damaged_streams() {
    eprintln!("damaged: {object}/{stream}: restore it from a backup or delete it");
}
```

`CheckReport` has `depth`, `problems`, `objects`, `streams_checked` and `complete`; `is_clean()` is true only for a complete check with no problems. `Problem` is a typed enum: `Leaked { start, count }` (pages neither free nor in use), `Overlap { owner, other, .. }` and `SegmentOverlap` (ranges that overlap, each named by a `PageOwner` such as `PageOwner::Stream { object, name }` or `PageOwner::Free`), `PastEnd`, `InHeader`, `EmptyRange`, `OutsideSegment`, `Unreadable { object, name, error }` (with the typed `Error` as its source), `DigestMismatch`, and the index's own `Index` and `DanglingReference`.

`problem.fixed_by_repair()` is true for leaked pages and for free ranges that are empty, misplaced or overlap something. `repair` does not fix the index itself, data overlapping data, or stream contents; `damaged_streams()` lists the `(object, stream)` pairs those put at risk.

Leaked pages are only looked for where every page is accounted for: on the container outside a transaction, or on a container nothing writes. A `Reader` (while the container writes) or a `Tx` skips that part of the check.

### Backups

`c.backup()` returns a `Backup`: a consistent, clean, standalone copy written while the container stays open (read-only containers too).

```rust
// To a file, atomically: written to `<dest>.nvlhd-tmp-XXXXXXXX` in the same folder,
// synced, linked into place (never replacing an existing file) and the folder synced.
// A crash or error never leaves a partial file at `dest`.
let bytes = c.backup().progress(bar).to_path("photos.backup.nvlhd")?;

// Or streamed front to back, e.g. into an upload (flushes the writer):
let bytes = c.backup().to_writer(&mut upload)?;
```

`to_path` refuses an existing `dest` with an `Error::Io` of kind `AlreadyExists`. A read-only container left with a write-ahead log to replay (after a crash) returns `Error::ReadOnly`, since a copy is made of the index pages and the log can only be checkpointed writable: open it writable once. A streamed copy of a container that keeps its write-ahead log inside the file is marked unclean, so its first writable open returns the log's pages to the free list (`to_path` does that itself).

### Revoking a key: rekeyed copies

`set_key` and `remove_key_slot` change only the key slots: the vault key stays, so an old copy of the file still opens with old credentials, and anyone who learned the vault key can still read new pages. To revoke a password or key that may have leaked, re-encrypt into a copy under a fresh key, then swap the files:

```rust
c.backup()
    .rekey(&[KeySpec::password("new passphrase"), KeySpec::raw_key(&recovery, RECOVERY)])
    .progress(bar)
    .to_path("photos.rekeyed.nvlhd")?;
// close `c`, then replace photos.nvlhd with photos.rekeyed.nvlhd
```

The copy gets a fresh random vault key and a new container uuid, and one key slot per `KeySpec`, in order (an empty list is `Error::Invalid`). Every page the index uses is decrypted and sealed again under the new key; free space and every other page is written as zeros, so nothing encrypted under the old key survives in the copy. A stream whose pages fail to authenticate in the original stays unreadable in the copy. `key_fingerprint` changes with the key. Rekeyed copies are written to a path only.

`check`, `stats` and `backup` work on read-only containers. `compact`, `trim`, `repair`, the key methods, `mark_complete` and `mark_incomplete` need a writable one (`Error::ReadOnly` otherwise).

---

## 8. Error Handling & Threading

### Common `nvlhd::Error` variants

| Error | Typical meaning |
| --- | --- |
| `Error::NotContainer` | Neither superblock slot starts with the `NVLHD` magic bytes |
| `Error::AppIdMismatch { expected, found }` | The container's `app_id` did not match the one passed to `.app_id(..)` on open |
| `Error::Unsupported(&'static str)` | Newer format version, unknown required feature or key slot kind, newer index schema, or the index extent map is full |
| `Error::CredentialsRequired` | The container is protected and no credentials were given |
| `Error::NotProtected` | Credentials were given for an unprotected container |
| `Error::WrongKey` | The password, raw key or custom key unlocked no key slot |
| `Error::Locked` | The container is already open in this process, or locked by another process |
| `Error::ReadOnly` | Write attempted on a read-only container |
| `Error::Incomplete` | The container has `INCOMPLETE` set (e.g. an unfinished conversion) and `.incomplete()` was not passed |
| `Error::ReadersOpen` | `close()` ran while a `Reader` was open; the next open recovers the file |
| `Error::NotFound(Entity)` | A write named an object, tag, collection or key slot that does not exist |
| `Error::Invalid(&'static str)` | Bad argument, e.g. invalid KDF parameters or removing the last key slot |
| `Error::Denied(String)` | Raw SQL broke the authorizer rules |
| `Error::SchemaTooNew { found, supported }` | The application schema is newer than the migrations passed to `migrate` |
| `Error::Corrupt(String)` | A page or the superblock failed authentication, structural corruption, or a failed decompression / seal check |
| `Error::Db` / `Error::Io` | Underlying SQLite or file-system error (e.g. a constraint violation in your own SQL) |

Lookups that may legitimately miss return `Option` instead: `c.object(id)`, `c.meta(..)`, `c.stream(..).read()`, `c.stream(..).info()`, `c.find_tag(..)`, `c.app_setting(..)`. `Error::is_read_only()` tells whether an error means the container or its folder cannot be written.

### Multi-threaded usage & concurrent readers

- **Concurrent reads alongside writes:** `let reader = c.reader()?;` returns a `Send`, read-only `Reader` that owns its handle (no borrow of the container). Readers share the container's in-memory WAL/SHM and run queries and stream reads on other threads while the `Container` writes; each sees every commit as it lands, read cache included. Drop all `Reader`s before calling `c.close()`.
- **Detached streaming:** `c.stream(&id, name).open()?` (on a container, a reader or a transaction) returns a `'static + Send` `StreamReader`. Move it freely to HTTP or media worker threads; its pages stay pinned until it drops, so concurrent writes and compaction never overwrite them. `.with_read_ahead_pages(n)` tunes its read size.
- **Large payloads without RAM spikes:** use `tx.write_stream(&id, name).reader(input, codec)?` to stream multi-gigabyte inputs with ~2 MiB of RAM, and `c.stream(&id, name).read_into(&mut buf)?` to reuse read buffers.
- **Sharing the writer:** `Container` is `Send` but `!Sync`, and every write takes `&mut self`. If multiple threads need to write, wrap it in `Arc<Mutex<Container>>`, run `Encoded::compress(...)` before locking, and batch writes into a single transaction.
