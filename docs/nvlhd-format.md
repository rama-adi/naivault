# NVLHD — NaiVault Hard Disk

**Status:** implemented (rev 3). Phases 0-4 and the compaction part of 5 are built; §12 lists
where the code differs from this design and what is still open.
**Extension:** `.nvlhd`
**Replaces:** the `.naivl` SQLite vault. The legacy SQLite code stays only as the upgrade path that
turns a `.naivl` into a `.nvlhd`. The app never loads or browses a `.naivl` again.

## 1. Why

Today a vault is a single SQLite file. Every image and thumbnail is an encrypted BLOB inside it, and
every sensitive column is encrypted separately. The costs:

- **Rewrites:** compression and compaction must `VACUUM`, which rewrites the whole vault.
- **Mixed storage:** payloads share a B-tree with the index. Schema 3 moved thumbnails out of `images`
  only so gallery reads would stop walking overflow pages.
- **No byte ranges:** a full image is read and decrypted in one piece.
- **Heavy writes:** adding an image writes megabytes through SQLite's journal.
- **Crypto everywhere:** `encrypt_string`, keyed lookup hashes, and an in-memory decrypted `link_index`
  exist because SQL cannot search ciphertext. Structure still leaks: row counts, payload sizes,
  timestamps, and which images share a category.

NVLHD is one file treated as an **encrypted virtual disk**, like full-disk encryption.
Every byte after the superblock is encrypted in fixed 4 KiB pages. Above that layer everything is
plaintext: a raw extent arena holds image and thumbnail bytes, and an embedded SQLite TOC holds
categories, tags, metadata, devices and extent maps.

## 2. Changes from the first VHDS draft

| Draft said | NVLHD does | Why |
| --- | --- | --- |
| Encrypt each image (and today, each column) | **Encrypt pages.** The whole container is AEAD-encrypted in 4 KiB pages, below the filesystem. | Hides almost all structure at once. The TOC holds plaintext, so SQL and FTS5 can search tags. The per-field crypto code goes away. |
| Per-page AES-CBC with an IV derived from the page offset (common in read-only disk images) | **AES-256-GCM per page, random nonce, tag in a page trailer** | Read-only images are written once. A vault rewrites pages, so an offset-derived IV repeats on every rewrite, and a diff of two backups shows which blocks changed. CBC also has no integrity, so corruption becomes a silently wrong image. |
| Images live in `UNCATEGORIZED/` or in their category's folder | **One flat `images/` namespace.** Categories exist only in the TOC (`categories` + `category_images`). "Uncategorized" is a query. | Categories are many-to-many (`category_images` PK `(image_id, category_id)`), so a folder per category would only repeat the join table and add an invariant to keep in sync. Nothing mounts the container, so folders buy nothing. |
| Category folder = hash of the name, encrypted name mapped in SQLite | No category folders, so no hashing. A category is a row with a random id and a plaintext title inside the encrypted TOC. | The page layer already hides titles. A rename is a single row update. |
| Generic VFS phase | The VFS maps SQLite pages into the arena and encrypts them with the **same page codec** as data | One cipher suite and one integrity scheme for the whole file, and no OpenSSL in an Electron addon. |
| Migration in place | `.naivl` upgrades v1 → v2 → v3 in place with the existing migrations, **then** converts v3 to a new `.nvlhd` | Reuses tested migration code. The converter only has to understand v3. |

### 2.1 Alternatives rejected

**A real VHD/VHDX holding `index.sqlite` and `images/*`.** Rejected.
- **Mounting.** macOS cannot mount it, Windows needs admin rights, and a mounted vault is visible
  decrypted to every process.
- **Reading it in-app needs a userspace filesystem.** The only one Rust has for writing is FAT
  (`fatfs`), which has no journal and scans directories linearly.
- **It solves nothing.** SQLite would still need a custom VFS to open a file inside the image, and the
  encryption layer would still be ours. We would end up with more custom code and weaker crash safety.

**A folder bundle (`example.nvlhd/index.sqlite` + `images/*` on the host filesystem).** Simpler and
proven: no VFS, no allocator, no compaction. Rejected because **a vault must stay one file** that
users can copy, move or sync as a unit on every OS. This is the fallback if phase 0 shows the embedded
TOC is too fragile.

## 3. File layout

```text
vault.nvlhd   (array of 4 KiB physical pages)
+--------------------------------------+ page 0
| Superblock slot A   (plaintext)      |
+--------------------------------------+ page 1
| Superblock slot B   (plaintext)      |
+--------------------------------------+ pages 2..15: reserved
+--------------------------------------+ page 16 (arena start)
| Encrypted pages: TOC extents,        |
|   image extents, thumbnail segments, |
|   free pages                         |
+--------------------------------------+ file end
```

All integers are little-endian. Nothing is written by casting a Rust struct to bytes. The physical
page size is fixed at 4096.

### 3.1 Superblock

There are two slots. A writer writes the slot that is not current, then fsyncs. A reader takes the
valid slot with the highest `generation`. Everything the app needs **before unlock** lives here, and
nothing else does.

The superblock is written **only** when:

- the vault is opened for writing (`key_epoch` + 1, `clean = 0`)
- the vault is closed cleanly (`clean = 1`)
- the TOC map changes (§5.2)
- the password or lock mode changes

It is **never** written per commit, so it cannot disagree with SQLite's journal about what was
committed.

| Field | Type | Notes |
| --- | --- | --- |
| magic | `[u8; 8]` | `4E 56 4C 48 44 0D 0A 1A` = `"NVLHD\r\n\x1a"`. The ASCII name lets tools like `file` and the OS (UTI, MIME sniffing) identify the format. The `\r\n` pair is damaged by line-ending conversion and `\x1a` stops a text dump, both as in PNG's signature. The name is not a known signature. |
| format_version | u32 | `1` |
| superblock_len | u32 | |
| required_features | u64 | Unknown bit → refuse. Bit 0 = `INCOMPLETE` (conversion still in progress). |
| compat_features | u64 | |
| container_uuid | `[u8; 16]` | Used in page AAD |
| generation | u64 | |
| key_epoch | u32 | §4.2 |
| clean | u8 | `0` while open for writing |
| key_slot | enum | `Open { vault_key: [u8; 32] }` (today's `vault_key_plain`) or `Password { kdf: 3×u32, salt: [u8; 16], wrapped: [u8; 60] }` (today's KEK wrap, `crypto.rs` layout) |
| toc_map | `[(start_page u64, page_count u32); ≤ 128]` | TOC extents in logical order. Geometric growth (§5.2), so 128 entries reach far beyond any real TOC. |
| auth | `[u8; 32]` | HMAC-SHA256 under `HKDF(vault key, "nvlhd-superblock")` over all fields above. Checked after unlock. |
| checksum | u32 | crc32c over everything, so a torn slot is detected before unlock |

The `auth` HMAC stops anyone without the key from editing `toc_map`, `key_slot`, `clean` or the
features. It does **not** stop someone from restoring a whole older copy of the file (see §4.3).

**Visible without the password:** the format, lock mode, KDF parameters and file size. From the TOC
map size, roughly how big the TOC is, which approximates the image count. No titles, tags, prompts,
pixels, per-image sizes or membership.

`vault_id` is not stored. It stays derived from the vault key as `SHA-256("naivault vault id v1\0" ||
key)` (`devices.rs`), so conversion preserves it automatically.

## 4. Page encryption

Every page from 16 to the file end is stored like this, TOC pages included:

```text
physical page (4096 B)
+---------------------------------------------+------------+------------+-------------+
| ciphertext of 4064 plaintext bytes          | nonce (12) | tag (16)   | epoch (u32) |
+---------------------------------------------+------------+------------+-------------+
  AAD = container_uuid || domain (u8: 0 arena, 1 journal) || page_number (u64) || epoch
```

- **Cipher:** AES-256-GCM through `ring`, which `crypto_helpers.rs` already chose for hardware AES on
  Apple Silicon.
- **Nonce:** fresh and random on every write of a page.
- **AAD:** binds each page to its container and position. Moving data (compaction) goes through this
  layer, so it re-encrypts.
- **Integrity:** the tag checks each page. A torn page write fails to authenticate rather than reading
  as bad data. Data pages are never rewritten in place (§7), so a torn write only ever hits pages
  nothing committed points to.

### 4.1 Payload capacity

Each page carries 4064 plaintext bytes, an overhead of 0.8%:

- **Streams** (images, thumbnails) are packed 4064 bytes per page.
- **SQLite** runs with `page_size = 4096` and 32 **reserved bytes**, set with
  `SQLITE_FCNTL_RESERVE_BYTES` before the first write. Each SQLite page then maps to exactly one
  physical page, and the VFS stores the trailer in the reserved bytes. This is the same trick SQLite's
  `cksumvfs` uses.
- **Compression** (zstd, a `codec` per stream as today) runs above this layer.

### 4.2 Keys

```text
password ──Argon2id──► KEK ──unwrap──► vault key   (unchanged; copied from .naivl)
vault key ──HKDF("nvlhd-page-v1" || epoch)──► page key[epoch]
vault key ──HKDF("nvlhd-superblock")──► superblock HMAC key
```

`key_epoch` goes up on every writable open, and new writes use it. Old pages still decrypt because
their epoch is in the trailer. Nonces are random, so this holds even if an epoch is somehow reused
(a forked or restored file): each key's message count stays far below the random-nonce GCM bound.

### 4.3 What the page layer does not stop

- **Rollback.** Someone can replace a page with an older valid version of the same page, or restore
  the whole file from a backup. A Merkle root in the superblock would catch this. We defer that.
  Within a single stream, the per-stream digest (§5.3) catches mixed old and new pages. Rolling back
  the TOC can bring back a revoked paired device. Document that.
- **Journal metadata.** The sidecar journal exists only during a write transaction. Its contents are
  encrypted (domain 1), but its existence and size are visible.

## 5. Embedded TOC

### 5.1 VFS (`toc_vfs.rs`)

There is no safe VFS API in rusqlite, so this is raw `ffi::sqlite3_vfs_register` against the bundled
SQLite. Every `unsafe` block lives in this file. Phase 0 proves it out.

| SQLite file | Handling |
| --- | --- |
| Main DB | The logical page goes through `toc_map` to a physical page, which is encrypted and decrypted with domain 0. `xFileSize` reports **mapped capacity**. SQLite trusts the in-header database size, so spare mapped pages are ignored. `xTruncate` does not unmap; space comes back only through compaction. |
| Rollback journal | A sidecar `vault.nvlhd-journal`, encrypted as a domain-1 page stream (4064-byte pages, read-modify-write for unaligned writes) under a random per-file journal id. Created and deleted per transaction (`journal_mode=DELETE`), so a closed vault is one file. After a crash, SQLite replays it through the VFS on the next open. |
| Temp files | Never touch disk. `temp_store=MEMORY` on the TOC connection. The TOC is megabytes, so today's reason for `FILE` (VACUUM of a multi-GB vault) no longer applies. |
| WAL | Not supported in format v1. |

### 5.2 TOC growth

When SQLite writes past mapped capacity, the VFS does these steps in order:

1. Allocate a new TOC extent of `max(256 pages, 12.5% of current)` at the arena end.
2. Write the new `toc_map` to the inactive superblock slot and fsync.
3. Let the write proceed.

A mapped extent that SQLite has not used yet is harmless after a crash.

**Compaction** moves a TOC extent in this order:

1. Copy the extent.
2. Flip the superblock.
3. Only then free the old pages, in a later TOC transaction.

### 5.3 Schema (plaintext inside encrypted pages)

The index holds two kinds of tables:

- **`nvlhd_*` tables belong to the `nvlhd` crate** (§10). Only the crate writes them. A SQLite
  authorizer callback rejects writes to them through `raw_sql()`. Their layout is internal and can
  change between versions.
- **Every other table belongs to the application.** `naivault-vault` keeps `paired_devices` there.

```sql
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = DELETE;
PRAGMA synchronous = FULL;
PRAGMA temp_store = MEMORY;

CREATE TABLE nvlhd_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE nvlhd_app_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);
-- app: compression, pairing_required, converted_from_vault_id, app_schema_version, …

CREATE TABLE nvlhd_objects (
    id         TEXT PRIMARY KEY,             -- NaiVault: image uuid, preserved from .naivl
    kind       TEXT NOT NULL,                -- e.g. image/png
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_objects_created ON nvlhd_objects(created_at DESC, id DESC);

CREATE TABLE nvlhd_meta (                    -- small named blobs stored in the index itself
    object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    name      TEXT NOT NULL,                 -- NaiVault: 'novelai' = zstd(NovelAI JSON)
    codec     INTEGER NOT NULL,
    value     BLOB NOT NULL,
    PRIMARY KEY (object_id, name)
);

CREATE TABLE nvlhd_streams (
    object_id   TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,               -- NaiVault: 'image', 'thumb'
    placement   INTEGER NOT NULL,            -- 0 extents, 1 small-object segment
    codec       INTEGER NOT NULL,            -- 0 none, 1 zstd, 2 zstd-max (today's codes)
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,               -- SHA-256 of stored bytes; checked on full reads
    PRIMARY KEY (object_id, name)
);

CREATE TABLE nvlhd_extents (                 -- units: physical pages
    object_id    TEXT NOT NULL,
    stream       TEXT NOT NULL,
    logical_page INTEGER NOT NULL,
    start_page   INTEGER NOT NULL,
    page_count   INTEGER NOT NULL CHECK (page_count > 0),
    PRIMARY KEY (object_id, stream, logical_page),
    FOREIGN KEY (object_id, stream) REFERENCES nvlhd_streams(object_id, name) ON DELETE CASCADE
);

CREATE TABLE nvlhd_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE INDEX nvlhd_idx_free_len ON nvlhd_free(page_count, start_page);

CREATE TABLE nvlhd_small_segments (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE TABLE nvlhd_small_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
-- Holes left inside segments by deletes or rewrites; reused before a new segment.

CREATE TABLE nvlhd_collections (
    id         TEXT PRIMARY KEY,             -- NaiVault: category uuid, preserved from .naivl
    title      TEXT NOT NULL,
    title_norm TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);
CREATE TABLE nvlhd_collection_objects (
    collection_id TEXT NOT NULL REFERENCES nvlhd_collections(id) ON DELETE CASCADE,
    object_id     TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (collection_id, object_id)
);
CREATE INDEX nvlhd_idx_collection_objects_obj ON nvlhd_collection_objects(object_id, collection_id);
-- "In no collection" (NaiVault: uncategorized) is a NOT EXISTS query.

CREATE TABLE nvlhd_tags (
    rowid      INTEGER PRIMARY KEY,          -- stable across VACUUM, for FTS content_rowid
    id         TEXT NOT NULL UNIQUE,
    namespace  TEXT NOT NULL,                -- NaiVault: generic | chara | …
    text       TEXT NOT NULL,
    text_norm  TEXT NOT NULL,
    parent_id  TEXT NULL REFERENCES nvlhd_tags(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (namespace, text_norm)
);
CREATE TABLE nvlhd_object_tags (
    object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    tag_id    TEXT NOT NULL REFERENCES nvlhd_tags(id) ON DELETE CASCADE,
    qualifier INTEGER NULL,                  -- NaiVault: chara_idx
    PRIMARY KEY (object_id, tag_id, qualifier)
);
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tag_id, object_id);

-- Optional: SQL substring search instead of the in-memory index (phase 2 benchmark).
CREATE VIRTUAL TABLE nvlhd_tag_fts USING fts5(text, content='nvlhd_tags', content_rowid='rowid',
                                              tokenize='trigram');

-- Application table (naivault-vault):
CREATE TABLE paired_devices ( … as today, key material in plaintext columns … );
```

`PRAGMA user_version` is the `nvlhd_*` schema version. Applications version their own tables with
`app_schema_version` (§10.1). Both are separate from the container's `format_version`.

## 6. Object model

```text
objects (flat, keyed by id)
├── 7f3c…e1   ─ stream 'image'  → extents
│             ─ stream 'thumb'  → small-object segment slot
│             ─ meta 'novelai'  → index row
└── a81f…07   ─ …

index: collections ──< collection_objects >── objects ──< object_tags >── tags
```

- **Flat namespace:** an object is keyed by its id. The container has no folders.
- **Collections live only in the index.** Assigning, unassigning, renaming or deleting one is a row
  change. Payload bytes never move.
- **"In no collection"** (NaiVault's uncategorized) is a query, not a location.
- **Small objects** (streams under 64 KiB, such as NaiVault's 16 KB thumbnails, which take 4–5 pages)
  are packed into 1 MiB segments in insertion order, so a gallery page reads a few contiguous runs of
  pages.
- **A folder view is generated, never stored.** `naivault-cli export` writes `Favorites/…` and
  `Uncategorized/…`, copying an image into every category it belongs to. A future mount would build
  the same view from SQL.

## 7. Writes

There is a single writer.

**Insert image**

1. Compress the image and thumbnail **outside** the store mutex. This is new: `insert_image` compresses
   under the mutex today (`images.rs`), and import throughput gains from moving it out.
2. Allocate pages: best fit from `nvlhd_free`, otherwise the in-memory arena end; then a small-object
   slot for the thumbnail.
3. Encrypt and `pwrite`. Call `fdatasync` once per batch.
4. Run one TOC transaction per **batch** of images. Commit.

**Deferred free (required for crash safety).** When a transaction frees pages (a delete, or the
copy-on-write rewrite of a stream), the allocator must not hand those pages out in the **same**
transaction, or while a reader has them pinned. A rewrite therefore always writes to different pages
than the ones it frees. If the transaction then rolls back, the old extents still hold their old
bytes. The freed rows go into `nvlhd_free` in the same transaction, and an in-memory set excludes
them until the commit is durable.

**Reader pins.** The phase 2 API returns `Vec<u8>` under the store mutex, so nothing outlives the lock.
When `Read + Seek` streams arrive, they register a pin on their extents, and the allocator skips
pinned pages.

**Category, rename and tag edits** change only the TOC.

**Commit cost.** `DELETE` with `synchronous=FULL` is about four fsyncs per transaction, against WAL with
`NORMAL` today. Batching imports per transaction is what makes up for it. Phase 2 benchmarks the
difference.

## 8. Open, recovery and maintenance

- **Open:**
  1. Pick the superblock slot and validate the crc.
  2. Unlock, then check the HMAC.
  3. Take the lock: `flock` on the file, plus a process-global registry keyed by (device, inode). The
     Node maintenance worker can be `terminate()`d with a native handle still alive, so the registry
     must tolerate and reclaim leaked handles.
  4. Open SQLite through the VFS, which replays any hot journal.
- **If `clean = 0`** (an unclean close):
  1. Mark as used: the superblock pages, the TOC extents, live extents and small-object segments.
  2. Rebuild `nvlhd_free` and `nvlhd_small_free` as the complement of that set below the file end.
  3. Set the arena end to the highest used page, and optionally truncate the file there.

  This recovers pages written by transactions that never committed. The arena end is never persisted;
  it is always derived.
- **Change compression:** a copy-on-write rewrite per stream, resumable by batch, with deferred free.
  No `VACUUM`. By default it also compacts in the same pass (§8.1).
- **Compact:** optional. Slide live extents and TOC extents toward the front (§5.2 ordering for TOC),
  then truncate. This returns space to the OS.
- **`nvlhd check [--deep] [--repair]`** (a crate function, exposed through `naivault-cli`): read-only by default. It checks the superblock,
  the TOC (`integrity_check`), extent bounds, and that live, free, TOC and superblock pages never
  overlap. `--deep` also authenticates every used page and checks stream digests.

### 8.1 Compressing and compacting in one pass

A compression run can compact the file at the same time, so the vault is copied about once.

1. **Order.** Process image streams in ascending `start_page` order, front of the file first.
2. **Allocation.** For the run, the allocator switches from best fit to **lowest free address first**.
3. **Space reuse.** Batch *k* writes its output into space freed by batches before it. That space
   becomes reusable only after the freeing batch's commit is durable, the deferred-free rule of §7.
   Batch 1 has nothing freed yet, so it appends at the end.
4. **Why it never overwrites unread data.** Compressed output is never larger than its input. If zstd
   does not shrink a stream, that stream keeps codec `none`. So the write position stays behind the
   read position.
5. **Streams that need no recompression** are still moved if a lower free range fits them. This covers
   ones already in the target codec, as on a resumed run. A move decrypts and re-encrypts the pages,
   because their AAD includes the page number. The digest does not change.
6. **Small-object segments and TOC extents** are moved last with the normal compaction ordering (§5.2).
7. **Finish.** Truncate the file after the highest used page.

| | Today (rewrite rows + `VACUUM`) | Compress, then compact | One pass |
| --- | --- | --- | --- |
| Payload writes | ≈ 3–4 × compressed size (rows, WAL, `VACUUM` temp + copy back) | ≈ 2 × | ≈ 1 × |
| Extra disk space | ≈ compressed size (`VACUUM` temp copy) | none | none |
| After an interruption | the final `VACUUM` restarts from zero | committed batches kept | committed batches kept |

zstd CPU time is unchanged. At `zstd-max` it still dominates the run. A compaction-only run (codec
unchanged) uses the same procedure without recompressing.

## 9. Upgrade path (legacy shim)

```text
open foo.naivl
  └─► upgrade page (existing migration UI; the vault is never browsed)
        0. preflight: source writable? free space ≥ source size + margin?
           If the source is read-only, copy it to a temp file and upgrade the copy.
        1. v1 → v2   existing migrate_to_v2_batch, in place, backcompat_target = 1
        2. v2 → v3   existing thumbnail move, in place
        3. v3 → foo.nvlhd.partial   (required_features has INCOMPLETE)
        4. verify, clear INCOMPLETE, rename to foo.nvlhd, switch the session
           foo.naivl stays until the user removes it
```

- **Use `backcompat_target = 1`, not `null`.** `null` runs `discard_legacy_v1_metadata`: an `UPDATE` of
  every row, deletion of the v1 tag tables, and a full `VACUUM` (`captions.rs`). That even runs on
  vaults already at v3 (`migration.rs`). With `1` there is no discard and no `VACUUM`, and the upgraded
  `.naivl` still opens in older NaiVault builds, which makes it a real fallback.
- **The legacy code moves to `naivault-vault`'s `legacy-import` feature** (§10). It keeps:
  - unlock
  - the v1→v2→v3 batch migrations (`schema.rs`, `migration.rs`)
  - a v3 export reader

  The gallery queries, `link_index`, compression and `VACUUM`, tag rebuild, WAL handling and backcompat
  double-writes leave the runtime.
- **The converter copies stored bytes:**
  - It decrypts each legacy row and writes the bytes still compressed, keeping the codec.
  - It records the SHA-256 of those stored bytes as the stream digest.
  - It copies tags from v3's `v2_captions` index (decrypted), so tag ids, order and `created_at`
    survive.
  - A missing `paired_devices` table (`devices.rs` creates it lazily) is treated as empty.
- **Identity:**
  - Image ids, category ids, paired devices and the vault key are copied.
  - `lock_mode` and the KDF parameters move into `key_slot`.
  - `vault_id` is derived, so it is preserved automatically. Paired clients do not need to re-pair.
- **Resumable:** `.partial` stores `converted_from_vault_id`, the derived id rather than path, size and
  mtime, which change whenever the legacy file is opened. A rerun skips image ids that are already
  committed. A `.partial` (`INCOMPLETE`) is never offered as a vault.
- **Verify:**
  - image and category counts
  - category memberships
  - per-image tag sets
  - stream digests against freshly decrypted legacy bytes

## 10. Crates and APIs

There are three layers. Each depends only on the one below it.

| Crate | For | Contains |
| --- | --- | --- |
| **`nvlhd`** | Anyone who wants the container format | Superblock, page crypto, allocator, objects, streams, small objects, tags, collections, query builder, `raw_sql()`, `check`. Nothing NovelAI-specific. |
| **`naivault-vault`** | Anyone who wants to link against NaiVault's vault logic | The NaiVault model on top of `nvlhd`: PNG import, NovelAI metadata, thumbnails, categories, gallery queries, compression, paired-device records. Feature `legacy-import`: the `.naivl` v1→v2→v3 upgrade and converter (§9). |
| **`naivault-core`** | The app only | Network server, discovery, pairing transport, and wiring for `naivault-node` and `naivault-cli` |

**Why separate crates and not one crate with features:**
- **Different release pace.** The container format should almost never change. NovelAI metadata
  changes whenever NovelAI ships a new version, and NovelAI fixes should not force a new release of
  the container SDK.
- **Dependencies.** `image`, PNG chunk handling and the metadata types stay out of `nvlhd`.
- **The app is a user.** `naivault-core` uses `naivault-vault` as its store, so every app test
  exercises the NaiVault-level API.

`legacy-import` is a feature because it is optional for the same layer: it adds the old SQLite schema
code and nothing else.

### 10.1 `nvlhd` API

```rust
use nvlhd::prelude::*;

let mut c = Container::options().password(pw).app_id(APP).open("x.nvlhd")?;

c.write(|tx| {
    let id = tx.create_object(NewObject::new("image/png").created_at(ts))?;
    tx.write_stream(&id, "image").bytes(&png, Codec::Zstd)?;
    tx.write_stream(&id, "thumb").bytes(&thumb, Codec::None)?;  // small: packed into segments
    tx.put_meta(&id, "novelai", json.as_bytes(), Codec::Zstd)?;
    let t = tx.ensure_tag(("generic", "1girl"))?;              // get-or-create
    tx.link_tag(&id, &t)?;
    let hair = tx.ensure_tag(("chara", "blue hair"))?;
    tx.link_tag_qualified(&id, &hair, 0)?;                     // qualifier: character 0
    tx.add_to_collection(&id, favorites)?;
    Ok(())
})?;                                                            // one commit for bytes + rows

let page = c.query()
    .membership(Membership::AllOf(vec![favorites.to_owned()])) // also AnyOf / InSome / InNone
    .tag("generic", "1girl")
    .text("blue")                                               // substring over tags + titles
    .created_since(ts)
    .sort(Sort::Newest)
    .offset(0).limit(100)
    .page()?;                                                   // hits + total; streams load lazily

let mut r = c.stream(&id, "image").open()?;                     // Option<StreamReader>: Read + Seek

c.raw_query("SELECT .. FROM app_table", [], |row| ..)?;         // read-only; application tables
c.write(|tx| tx.raw_execute("UPDATE app_table ..", []))?;       // writes: application tables only
c.migrate(&[v1, v2])?;                                          // fn(&mut Tx) each, run in order
```

The crate also owns the in-memory read cache that replaces today's `link_index`, so every user gets
fast queries. **Bindings:** the Rust API is the source of truth. A C ABI and napi bindings are
generated from it later. Neither is stable until the format is frozen after phase 3. Until then the
crates keep `publish = false`.

### 10.2 `naivault-vault` API

```rust
let v = Vault::create("x.nvlhd", Lock::Password(pw))?;
let id = v.import_png(&png_bytes)?;          // NovelAI metadata, thumbnail, tags, compression
let fav = v.create_category("Favorites")?;
v.assign(id, fav)?;

let page = v.gallery().category(fav).search("blue hair").sort(Sort::Newest).page(0, 100)?;
let png  = v.export_png(id, WithMetadata::Yes)?;  // re-attaches the NovelAI comment chunk
let meta = v.metadata(id)?;                       // typed prompt, settings, characters
v.compress(Codec::Zstd, |progress| { … })?;       // §8.1 one-pass compress + compact
v.container()                                     // drop down to the nvlhd API

#[cfg(feature = "legacy-import")]
naivault_vault::legacy::upgrade("foo.naivl", pw, "foo.nvlhd", |progress| { … })?;
```

This is today's `VaultStore` method set minus SQLite. **Moving into the crate:**
- metadata parsing (`metadata.rs`)
- tag extraction
- compression settings
- thumbnail generation (from `naivault-node/.../thumbnail.rs`), so `import_png` works on its own
- the `store/tests.rs` parity suite

### 10.3 Layout

```text
native/
├── nvlhd/                     # container SDK
│   ├── superblock.rs          # slots, crc, HMAC, key_slot, toc_map
│   ├── page_crypto.rs         # §4
│   ├── pages.rs               # encrypted page runs, coalescing pread/pwrite
│   ├── allocator.rs           # best-fit, coalesce, deferred free, pins
│   ├── small.rs               # small-object segments + small_free
│   ├── stream.rs              # streams over extents, digests, Read + Seek
│   ├── model.rs               # objects, meta, tags, collections
│   ├── query.rs               # query builder + in-memory read cache
│   ├── raw_sql.rs             # authorizer, app schema versioning
│   ├── toc_vfs.rs             # SQLite VFS (all `unsafe` here)
│   ├── toc.rs                 # nvlhd_* schema + migrations
│   ├── recover.rs             # clean flag, free-space reconcile
│   ├── check.rs
│   └── lock.rs                # flock + process registry
├── naivault-vault/            # NaiVault model on nvlhd
│   └── src/{vault, import, metadata, thumbnail, gallery, compression, devices}.rs
│       └── legacy/            # feature "legacy-import": v1→v3 migrations, v3 reader, converter
└── naivault-core/             # server, discovery, transport (uses naivault-vault)
```

`server.rs`, `naivault-node` and the TS backend keep the same method calls, now on
`naivault_vault::Vault`. **Constructors change**: `VaultStore::create` and `unlock` take a
`rusqlite::Connection` today (`naivault-node/.../vault.rs`). They become path-based. On top of that,
the file extension and the upgrade flow change.

| Phase | Scope | Done when |
| --- | --- | --- |
| 0 | Spike: VFS via raw FFI with reserved bytes + page codec + encrypted journal; the in-header size with `xFileSize` = mapped capacity; `integrity_check` with spare mapped pages | Hot-journal rollback works through the VFS in a kill-9 test |
| 1 | `nvlhd` crate with a **sidecar** plaintext TOC: superblock, page crypto, allocator (deferred free), small objects, streams, model + query API, `raw_sql` authorizer | Allocator property tests (no overlap, coalesce, bounds, no same-tx reuse); page tamper/swap tests; stream digest and range tests |
| 2 | `naivault-vault` with `VaultStore` parity; `bench.rs` comparison | Ported store tests pass; gallery, full image and batched import no slower than schema 3 |
| 3 | Embedded TOC via VFS, superblock lifecycle, recovery, lock registry | Kill-9 tests (style of `compression_recovery.rs`) during import, rewrite, TOC growth and compaction; `nvlhd check` clean |
| 4 | `legacy-import` feature, converter, upgrade UI; delete the old runtime store | v1, v2, v3, compressed and read-only fixtures convert and verify; a paired device still connects |
| 5 | `check / ls / export` CLI, compaction, range reads | — |

## 11. Open questions

- **Network filesystems.** fsync on SMB/NFS is not always honest. Warn or refuse writes when
  `journal.rs`'s detection says the vault is on a network share?
- **Small-object segments vs. thumbnails as `nvlhd_meta` rows.** Benchmark in phase 2.
- **Rollback protection** (Merkle root in the superblock). Deferred to a later format version.
- **Fallback for the TOC codec if phase 0 fails:** SQLCipher, with rusqlite's
  `bundled-sqlcipher-vendored-openssl` feature set at workspace level. Risk: vendored OpenSSL can clash
  with Electron's BoringSSL symbols on Linux. SQLCipher also leaves the journal header and page
  numbers in plaintext.

## 12. Implementation notes (rev 3)

Built in `native/nvlhd`, `native/naivault-vault` and the app. Where the code differs from the
sections above:

- **Journal file layout (§5.1).** Physical page 0 is a plaintext header (magic `NVLHDJ\0\x01`,
  container uuid, random journal id, crc32c). Page 1 holds the journal's logical length, sealed as
  journal page 0. Data chunk *k* is physical page *k* + 2, sealed as journal page *k* + 1. The
  AAD of every page carries a 16-byte file id after the epoch: zero for the container, the
  journal id for the journal. The journal is mirrored in memory and sealed to disk on
  `xSync`/`xClose`; anything that fails to authenticate reads as empty or zero, which SQLite
  treats as a cold journal.
- **Locking.** `xLock` is a no-op and SQLite runs in normal locking mode, so the journal is still
  deleted per transaction. The whole container is locked on open (`File::try_lock`, plus a
  process registry of weak handles keyed by device and inode).
- **`synchronous = EXTRA`, not `FULL`.** With `FULL`, SQLite does not sync the directory after
  deleting the journal, so a power cut could resurrect it and roll back a commit whose freed pages
  a later transaction already reused. `EXTRA` makes the commit point durable.
- **Spare index pages read as zero.** A new index extent is zeroed when it is mapped, and a page
  with an all-zero trailer reads as zeros, so SQLite never sees stale bytes in spare capacity.
  An index starts with no extents (`xFileSize` 0), so SQLite creates a fresh database.
- **Deferred free.** Freed ranges reach `nvlhd_free` / `nvlhd_small_free` only at the end of the
  transaction that freed them, just before `COMMIT`. A rolled-back transaction returns the pages
  it took from the arena end in a follow-up transaction (or, failing that, closes unclean so the
  next open rebuilds the free lists).
- **Reader pins.** `Container::open_stream` returns a `Read + Seek` reader over a stream's stored
  bytes (`decoded()` for plain bytes). It pins the stream's pages for its lifetime; the allocator,
  segment and index compaction, and the tail trim all skip pinned pages, so a reader keeps
  reading what it opened even after a write deletes or rewrites the stream.
- **Arena end on clean open** is the end of the last index extent, extent, segment or free range;
  the file is trimmed to it. Close also hands a trailing free range back to the OS.
- **Schema (§5.3).** `nvlhd_collections.title_norm` is indexed but not `UNIQUE`: `.naivl`
  allowed two categories with the same title. `nvlhd_meta.value` stores the plain size (u64 LE)
  before the encoded bytes. There is an index on `nvlhd_extents(start_page)`. The FTS5 table is
  not created; substring search runs on the in-memory read cache, as before.
- **Codecs.** `Encoded::encode` keeps `Codec::None` when zstd does not shrink a stream. The vault
  layer encodes with exactly the configured codec (as `.naivl` did), so a stream's codec always
  says which algorithm last processed it; compaction does not rely on output being smaller,
  because a rewrite only takes free space below the old stream or the arena end.
- **raw_sql.** The authorizer denies writes and DDL on `nvlhd_*` names, transactions, savepoints,
  `ATTACH` and setting pragmas. `sqlite_*` names are left to SQLite's own guards, since DDL on an
  application table writes `sqlite_schema` itself.
- **Upgrade (§9).** `Upgrader` steps through migrate, convert, verify and done; the app's worker
  and `naivault-headless upgrade` (or `--upgrade` when serving) drive it. The target is
  `<name>.nvlhd` next to the `.naivl`; opening a `.naivl` whose `.nvlhd` exists opens the `.nvlhd`.
  A read-only source is migrated from a temporary copy. The free-space preflight is not
  implemented: a full disk fails the upgrade, which then resumes from its `.partial`.
- **The legacy store is only the upgrade path.** `naivault-vault::legacy` keeps unlock (it leaves
  WAL mode first), the v1 -> v3 migration with back-compat 1, a schema 3 reader and the
  converter. Its tests are frozen fixtures: the full SQLite store wrote schema 1, 2, 3 (zstd) and
  password vaults and recorded every read the app made of each as JSON
  (`naivault-vault/tests/fixtures`); `tests/upgrade.rs` converts each and compares.
- **NovelAI images** live in `naivault-vault`: `png` (text chunks, metadata detection, strip and
  attach), `thumbnail` (shared with the addon), `Vault::import_png`, `prepare_png`,
  `export_image(id, WithMetadata)` and `metadata(id)`. Export detects PNGs and their metadata
  from the bytes (older vaults record the type as `png`).
- **CLI.** `naivault-headless check [--deep] [--repair]`, `ls [--categories] [--category]
  [--search] [--limit]`, `export <dir> [--strip-metadata]` (one folder per category, an image in
  each of its categories, plus `Uncategorized`) and `upgrade [--target]`. `Container::repair`
  rebuilds the free lists, as an unclean open does.
- **Locking** retries a contended `flock` for up to 200 ms: a child forked elsewhere in the
  process holds every open file description until it execs.
- **Read-only vaults** open read-only (every write fails `read_only_vault`), as `.naivl` did.

Still open: the C ABI (deferred until the format is frozen), and the parts of §11.
