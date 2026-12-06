# NVLHD Architecture (From First Principles)

This guide explains how `nvlhd` works from the ground up, starting from the storage problem it solves and building up layer by layer through pages, the superblock, the embedded SQLite VFS, streams, querying, crash safety, and compaction.

For exact byte offsets, cryptographic parameters, and SQL DDL, see [`format.md`](format.md).

---


## Source layout

| Folder | What it holds |
| --- | --- |
| `src/container/` | `Container` (create, open, migrations, key slot management), `Options`, transactions (`tx.rs`), the read API (`read.rs`), `Reader`/`ReadPool`/`Shared` and commit notifications |
| `src/crypto/` | Caller key types (`Kek`, `RecoveryKey`, `Unlocker`) and the per-page AES-256-GCM seal |
| `src/format/` | The superblock with its key slots, and stream encodings (`Codec`, `Encoded`) |
| `src/pages/` | The page layer (`Core`: the arena, the superblock commit, read-ahead, pins) and the allocator |
| `src/index/` | The SQLite schema, the VFS that keeps it in encrypted pages, the object/tag/collection model, queries, raw SQL and settings |
| `src/stream/` | Stream writes and full reads, and the detached `StreamReader` |
| `src/maintenance/` | Check, compact, repair, stats, backup and their shared progress callback |
| `src/storage/` | Where the bytes live: the `Storage` and `StorageFile` traits (`mod.rs`), `FileStorage` with file I/O, syncs and locks (`file.rs`), and `MemoryStorage` (`memory.rs`) |
| `src/` (root) | `lib.rs`, errors (`error.rs`), typed ids and the `IdGenerator` that makes them (`ids.rs`), `Timestamp` and the `Clock` that reads it (`time.rs`), test helpers (`testing.rs`) |

## 1. The Core Problem & Design Idea

Suppose you want to store thousands of binary files (images, documents, audio, thumbnails) along with rich structured metadata (tags, collections, timestamps, custom tables) inside **one single encrypted file** that users can copy, back up, or sync anywhere.

The two obvious approaches both run into painful limits:

1. **Put encrypted blobs inside a regular SQLite database.**
   - Large binary blobs share the B-tree with your index, bloating the file and hurting scan speed.
   - Reclaiming space or changing compression requires `VACUUM`, which rewrites the entire multi-gigabyte file into a temporary copy.
   - SQL cannot search or index encrypted columns, forcing you to build ad-hoc keyed hashes or decrypt everything into RAM. Even then, row counts, payload sizes, timestamps, and table structure leak in plaintext.
   - You cannot seek to a byte range inside an encrypted blob without reading and decrypting the whole blob.
2. **Pack files into a virtual disk image (VHD/VHDX) or OS filesystem (NTFS/exFAT/FAT).**
   - Requires OS-level mounting, kernel drivers, or admin privileges (macOS can't natively mount VHDX; Windows needs admin rights), and once mounted, decrypted files are exposed to every process on the machine.
   - Archives (tar/zip) don't support crash-safe random writes or indexed queries.

**NVLHD's solution** is a **pure-userspace** container that needs **no kernel driver, no NTFS/exFAT/FUSE layer, and no OS mounting**. You embed it directly in your application as a normal Rust library. (If you ever *want* a mounted folder view, you can write a FUSE/WinFsp driver on top of `nvlhd`'s API, but nothing requires it.)

It separates *encryption* from *data structures*, the same way full-disk encryption does:

```text
+-------------------------------------------------------------------+
|  Your Application (objects, streams, tags, collections, raw SQL)  |
+-------------------------------------------------------------------+
|  Embedded SQLite Index (TOC)    |  Raw Stream Arena               |
|  (plaintext SQLite B-trees)     |  (extents + 1 MiB segments)     |
+---------------------------------+---------------------------------+
|  4 KiB Encrypted Page Layer (AES-256-GCM per page, random nonce)  |
+-------------------------------------------------------------------+
|  Single Host File (.nvlhd)                                        |
+-------------------------------------------------------------------+
```

Below the page layer, everything after the header is just an array of **4 KiB encrypted pages**. Above the page layer, everything is normal plaintext in memory:
- **SQLite** stores the index (objects, extent maps, free space, tags, collections, and your own app tables) using ordinary SQL and B-tree indexes.
- **Large binary payloads** live in raw arena pages outside SQLite, so index queries stay tiny and fast, and streams can be read, compressed, sought, or compacted independently.

---

## 2. Layer 1: Fixed 4 KiB Encrypted Pages

Every physical page from page 16 onward is **4,096 bytes** (`PAGE_SIZE`), split into two parts:

```text
|<-------------- 4,064 bytes -------------->|<- 12 B ->|<- 16 B ->|<- 4 B ->|
+-------------------------------------------+----------+----------+---------+
| Ciphertext (4,064 plaintext bytes)        |  Nonce   | GCM Tag  |  Epoch  |
+-------------------------------------------+----------+----------+---------+
```

Why this layout matters:

1. **O(1) random access:** Because every page is always 4,096 bytes on disk and encrypted independently, physical page `P` is always at exact byte offset `P * 4096`. You never have to decrypt from the start of the file to read page `P`; you seek straight to `P * 4096`, read 4,096 bytes, and decrypt that single page.
2. **Fresh random nonce on every write:** Unlike read-only disk images that derive an IV from the page number, a mutable container rewrites pages over time. A fresh random 12-byte nonce ensures rewriting the same page never reuses a nonce and produces completely different ciphertext (so diffing two backups doesn't leak plaintext differences).
3. **Authenticated position (AAD):** Each page's AES-256-GCM Additional Authenticated Data (AAD) binds the ciphertext to:
   - `container_uuid` (can't transplant a page from another container),
   - `domain` (arena vs. sidecar file),
   - `page_number` (can't swap page 100 with page 200),
   - `epoch` (can't downgrade the epoch field),
   - `file_id` (prevents replaying pages from an older sidecar file).
4. **Key epochs:** Every writable open increments `key_epoch` and derives a new `page_key[epoch]` via HKDF from the vault key. New writes use the new epoch; old pages still decrypt because their epoch is recorded in their 4-byte trailer. This keeps the number of encryptions per key far below AES-GCM's random-nonce limits.
5. **Integrity on every read:** A torn write or bit-flip fails GCM authentication instead of silently returning corrupt bytes.

### Below the pages: storage

The page layer (`Core`) never touches a file system. It holds an `Arc<dyn Storage>` and the open main part, a `Box<dyn StorageFile>`, and reads and writes through them: `read_at`, `read_vectored_at` (a batch of pages into separate buffers in one call), `write_at`, `set_len`, `sync` and `order` (a barrier: earlier writes reach storage before later ones). Each call moves a run of pages, so one dynamic dispatch per call costs nothing next to the I/O and the crypto.

A storage holds up to three **parts**, opened by `Storage::open(part, mode)`:

| Part | What it holds | `FileStorage` keeps it in |
| --- | --- | --- |
| `Part::Main` | The container: superblock and arena | the path |
| `Part::Wal` | The index's write-ahead log (`WalLocation::Sidecar`, §4) | `<path>-wal` |
| `Part::Journal` | The index's rollback journal (§4) | `<path>-journal` |

`Storage::lock(exclusive)` takes the container's lock, released when the returned `StorageLock` drops; a lock held elsewhere is `WouldBlock`, which opens retry until `Options::lock_timeout` and then return `Error::Locked`. `Storage::write_new` and `Storage::replace` give backups and `rekey` an atomic way to put a whole container in place.

- **`FileStorage`** (`src/storage/file.rs`) is what a path becomes. It reads with `preadv` (one system call per batch of pages) on Unix and `ReadFile` at an offset on Windows, syncs with `fsync`/`F_FULLFSYNC`/`F_BARRIERFSYNC` per `SyncMode`, makes created and removed parts durable by syncing the folder, and locks as §10 describes. `write_new` writes a temp file next to the destination and hard-links it into place; `replace` renames a temp file over the container.
- **`MemoryStorage`** (`src/storage/memory.rs`) keeps each part in a `Vec<u8>` behind an `Arc`, so clones share them. Syncs do nothing; locks work across clones.
- **Other storages** need only the main part. `Storage::supports(Part::Wal) == false` makes `WalLocation::Embedded` the default (and `Sidecar` an `Error::Invalid`). Without `Part::Journal`, the VFS keeps the journal in memory: it is used only while a container is created (a crash then leaves no container worth keeping) and while the index leaves log mode at close, which rewrites index page 1 alone.

---

## 3. Layer 2: The Superblock (Bootstrapping Before SQLite)

Before you can open SQLite, you need two things:
1. The **vault key** (or the password KDF's name and parameters + wrapped key needed to derive it from a password).
2. Where the **SQLite database's pages live** inside the arena (`toc_map`).

Those live in the **superblock** at pages 0 and 1:

```text
page 0      Superblock Slot A (plaintext, CRC32C + HMAC-SHA256)
page 1      Superblock Slot B (plaintext, CRC32C + HMAC-SHA256)
pages 2..15 Reserved (zeroed)
page 16+    Encrypted arena
```

### Why two slots?
If the process crashes halfway through updating a single header page, the container would be unopenable. With two slots:
1. Every superblock update writes to the **inactive** slot with `generation + 1` and calls `fsync`.
2. On open, `nvlhd` reads both slots, checks their `CRC32C` checksums (catching torn writes before unlock), and picks the valid slot with the **highest `generation`**.
3. Once the vault key is unlocked, `nvlhd` verifies the slot's **HMAC-SHA256** tag (`auth`), ensuring nobody without the key tampered with `toc_map`, `key_slot`, `clean`, or feature flags. (In an open-mode container the key is stored in the file itself, so this only catches accidental damage; see `format.md` §6.)

### Why the superblock is never written per commit
The superblock is only updated when opening for writing (`clean = 0`, `key_epoch += 1`), closing cleanly (`clean = 1`), growing/compacting `toc_map`, or changing the password/incomplete flag. Because it is *not* written on normal data commits, it can never fall out of sync with SQLite's write-ahead log.

---

## 4. Layer 3: Embedding SQLite Inside Encrypted Pages

### Why SQLite for the TOC?

Every container needs a table of contents (TOC) to track which objects exist, which pages hold their streams, and which pages are free. Instead of building a bespoke binary TOC format from scratch, `nvlhd` embeds SQLite, solving three problems at once:

1. **Battle-tested storage & crash safety for free:** SQLite is one of, if not the most widely deployed relational databases in the world, embedded in millions of apps and devices and thoroughly tested across decades of edge cases. Using it gives the TOC ACID transactions, B-tree indexes, foreign keys, and write-ahead-log crash recovery out of the box without inventing a custom index format or recovery log.
2. **Rich built-in indexing becomes trivial:** Once the TOC is a relational database, features like many-to-many collections, namespaced tags, sorting, and filtered pagination are just ordinary indexed SQL queries rather than bespoke on-disk structures.
3. **An embedded relational DB for your own app:** Think of it this way: you get a random-access encrypted storage container for binary payloads *and* a fast SQL database to store and search your own metadata alongside it, all in one file. That is exactly how NaiVault uses `nvlhd` (and why it originally started on SQLite in the first place): applications aren't boxed into `nvlhd`'s built-in types, and can create their own tables, schemas, and indexes inside the same encrypted container (`migrate`, `raw_execute`, `raw_query`).

### The 32-Reserved-Bytes Trick

How do you actually run SQLite inside an array of encrypted 4 KiB pages?

SQLite natively supports reserving a fixed number of bytes at the end of every database page (`SQLITE_FCNTL_RESERVE_BYTES`). `nvlhd` configures the embedded database with:
- `PRAGMA page_size = 4096`
- `reserve_bytes = 32`

That leaves SQLite with `4096 - 32 = 4064` usable bytes per page, which is the **exact** `PAYLOAD_LEN` of an encrypted arena page. Every SQLite page therefore maps **1-to-1** to a single physical 4 KiB page:

```text
What SQLite sees (logical page L, 4096 B):
+-------------------------------------------+----------------------+
| SQLite B-tree page data (4,064 B)         | 32 reserved bytes (0)|
+-------------------------------------------+----------------------+
                       │  xWrite seals / xRead opens
                       ▼
What is stored on disk (physical page P, 4096 B):
+-------------------------------------------+----------+-----+-----+
| AES-256-GCM ciphertext (4,064 B)          | Nonce 12 | Tag | Ep4 |
+-------------------------------------------+----------+-----+-----+
```

### Mapping Logical SQLite Pages to Physical Arena Pages (`toc_map`)

SQLite thinks its database is one contiguous file starting at byte 0. Underneath, our custom VFS (`src/index/toc_vfs.rs`) translates SQLite's logical page numbers through `superblock.toc_map`, a list of `(start_page, page_count)` extents.

**Worked example:**
1. When you create a container, `arena_end` starts at `16`. Creating the SQLite schema triggers the first write, so `grow_toc` allocates the first extent of **256 pages (1 MiB)** at page `16`:
   - `toc_map = [(16, 256)]` → logical SQLite pages `0..255` live at physical pages `16..271`.
2. Next, you store images and streams. They get allocated starting at page `272`, pushing `arena_end` to, say, page `5000`.
3. Later, your index grows past 256 pages and SQLite writes logical page `256`. `grow_toc` allocates a second extent of `max(pages needed, 256, 12.5% of current)` = 256 pages at `arena_end` (`5000`):
   - `toc_map = [(16, 256), (5000, 256)]`
   - `grow_toc` zeroes pages `5000..5255` and commits the updated `toc_map` to the inactive superblock slot **before** letting SQLite's write proceed.
   - Had nothing been allocated since the first extent (so `arena_end` was still `272`), `grow_toc` would have extended the existing entry to `(16, 512)` instead of adding a second one. `toc_map` holds at most 128 entries.
4. Now when SQLite reads logical page `300`:
   - Extent 0 covers `0..256` (256 pages).
   - Extent 1 covers `256..512`, so `300` is offset `300 - 256 = 44` into extent 1.
   - Physical page `P = 5000 + 44 = 5044`.
   - The VFS `pread`s 4 KiB at `5044 * 4096`, decrypts it, zeroes the 32 reserved bytes, and hands it to SQLite.

Unwritten pages in a newly mapped extent have an all-zero trailer; `read_toc_page` recognizes blank pages and returns 4,096 zero bytes without failing GCM authentication.

### Lazy Decryption

SQLite never reads the whole database up front. It only calls `xRead` for the specific 4 KiB B-tree pages needed by the current query, and caches decrypted plaintext pages in its in-memory page cache (`PRAGMA cache_size = -16384`, ~16 MiB).

### The Encrypted Write-Ahead Log & In-Memory SHM

While the container is open for writing, SQLite runs in `journal_mode = WAL` with `locking_mode = NORMAL`, `synchronous = FULL` and `temp_store = MEMORY`:
- A commit appends the changed index pages to the encrypted WAL (the storage's `Part::Wal`, `<container>-wal` for a file, in `WalLocation::Sidecar` mode, or an arena extent tracked by the superblock in `WalLocation::Embedded` mode for single-file network/cloud-sync safety) and syncs it: one fsync. A transaction that wrote stream pages syncs the container first, so the log never commits references to data that is not on disk. With `SyncMode::Full` on Apple platforms that first sync is `F_BARRIERFSYNC`, a write barrier without a drive cache flush; the log's `F_FULLFSYNC` flushes the cache for both.
- A `Tx` runs at `synchronous = NORMAL` (set before its `BEGIN`, restored to `FULL` after it ends: SQLite refuses to change the level inside a transaction, where `Tx::durability` is chosen). SQLite then does not sync the log on `COMMIT`; `Tx::commit` syncs it itself right after, unless the transaction is `Durability::Deferred`. A deferred commit keeps the data-before-commit barrier and skips only the log sync; it becomes durable at the next immediate commit, `Container::sync()`, checkpoint or close. Pages it frees stay pinned (see §8) until then.
- In-memory VFS SHM (`xShmMap` / `xShmLock` / `xShmBarrier` / `xShmUnmap`) plus a shared `Arc<RwLock<Sidecar>>` WAL inside `Core` let concurrent in-process `Reader` handles read consistent WAL snapshots with zero `-shm` files on disk.
- A **checkpoint** (automatic at 4,096 logged pages, 16 MiB, and before compaction, trimming, backup, and close) copies the logged pages into their index extents through a write-combining staging buffer (flushed in sorted contiguous runs on `xSync`), syncs the container, and lets SQLite reuse the log from the start.
- Index pages reach the container only at a checkpoint, so the index's extent map grows at commit time instead: `Container::write` reserves the room for the index's new page count before `COMMIT`.
- The VFS encrypts the log as a stream of `Domain::Journal` pages under a random 16-byte `sidecar_id`, bound into the AAD so pages from an older file can never be replayed. Writes are buffered in memory, tracked by a bitset, and encrypted to disk on SQLite's `xSync` and `xClose`.
- Each sync writes the changed full chunks, then a commit record (length, partial last chunk, and a seal over the chunks' tags) into whichever of two record slots the previous sync did not make durable (`RecordState`). Nothing the durable record covers is overwritten while it matters, so a crash mid-flush, even one that tears a page, leaves either the last synced log or the new one (`format.md` §4.2). The VFS therefore reports `SQLITE_IOCAP_POWERSAFE_OVERWRITE`, and SQLite does not pad commits with copies of their last frame.
- `close()` checkpoints the log and, still in log mode, returns any embedded WAL extent to the free list and drops the free tail of the arena from it. It then switches the index back to `journal_mode = DELETE`, which rewrites only index page 1 (header bytes 18 and 19) under the rollback journal, truncates the file after the last used page, and marks the superblock clean. A closed container is once again a **single file**, and read-only opens need no log.
- If the process crashes, the encrypted WAL (sidecar or embedded) remains intact. On the next open, SQLite reads its committed transactions and ignores any uncommitted tail.

---

## 5. Layer 4: Objects, Streams, Small Segments & Metadata

Inside the container, there are no folders, just a flat namespace of **objects** (`nvlhd_objects`, keyed by `id`). Depending on size and purpose, data attached to an object goes to one of three places:

| Data type | Typical size | Where it lives | Why |
| --- | --- | --- | --- |
| **Inline metadata** (`put_meta`) | Bytes to a few KiB (e.g. JSON) | `nvlhd_meta` row inside SQLite | Avoids burning a full 4 KiB arena page for tiny blobs |
| **Small stream** (`write_stream`, stored size `1 B – < 64 KiB`) | Up to 64 KiB (e.g. thumbnails) | Packed into **1 MiB (256-page) segments** (`nvlhd_small_segments`), lowest free slot first | Keeps small payloads physically adjacent so gallery/batch reads hit contiguous disk runs |
| **Regular stream** (`write_stream`, stored size `≥ 64 KiB`) | 64 KiB – GiB (e.g. images, video) | Allocated as **arena extents** (`nvlhd_extents`): the smallest free range that fits, else the arena end | Zero B-tree bloat; supports O(1) range reads and streaming |

The 64 KiB threshold applies to the **stored** (post-compression) size. An empty stream gets a header row and no pages.

Every stream has a header in `nvlhd_streams` (codec, `plain_size`, `stored_size`, BLAKE3 `digest` of stored bytes, a `seal`: SHA-256 over the GCM tags of its pages in logical order, the BLAKE3 `content_hash` of its *plain* bytes, an optional `content_type` and `written_at`) and one or more extent rows in `nvlhd_extents` mapping `(logical_page) → (start_page, page_count)`. A small stream's single extent row points inside its segment. The `content_hash` is indexed (a partial index over non-null hashes), so "is this content already here?" is one index lookup; streams with equal content still have pages of their own.

There are two write paths, and every write runs in a savepoint, so a failed write leaves the previous stream and its pages as they were:

- **Bytes in memory** (`bytes`, `encoded`): the pages are allocated at once, sealed in batches of 256 and written with one call each; a stream of several MiB is split over up to 4 threads, each sealing and writing a contiguous run, while its digest is hashed on the other cores (BLAKE3 is a tree hash, so one stream's hash can be split too). For `Codec::None` the digest of the stored bytes is the content hash; `Encoded::encode` hashes the plain bytes while it compresses.
- **Bytes as they come** (`writer`, and `reader`, which copies into a writer): plain bytes go through the codec's encoder (a zstd stream encoder, 256 KiB frames for `ZstdSeekable`, or a custom `StreamCodec`'s encoder) and the plain-byte hasher, 256 KiB at a time; the stored bytes collect in a ~1 MiB buffer that is allocated, sealed and written as it fills. Memory stays constant whatever the size. When the writer finishes, the last batch is written (into a small segment if the whole stream turned out small), the `Expect`ations are checked, and the old row is replaced; when it is dropped unfinished, the savepoint rolls back, which restores the old row and frees the pages taken.

Compression (`Codec::Zstd` or `Codec::ZstdMax`) runs **above** the page layer (compress first, then encrypt pages) because encrypted bytes are incompressible. `Encoded::encode` can be called on any thread before acquiring a lock or starting `Container::write`, and automatically falls back to `Codec::None` if zstd does not shrink the payload.

---

## 6. Worked Walkthrough: Seeking and Reading a File

Suppose you have a 100 KiB uncompressed stream (`Codec::None`) stored across two extents:
- Extent 0: `logical_page = 0`, `start_page = 300`, `page_count = 10` (covers logical pages `0..9`)
- Extent 1: `logical_page = 10`, `start_page = 850`, `page_count = 16` (covers logical pages `10..25`)

Now you run:
```rust
let mut r = c.stream(&id, "video").open()?.expect("stream exists");
r.seek(SeekFrom::Start(45_000))?;
let mut buf = [0u8; 1024];
r.read_exact(&mut buf)?;
```

Step by step:
1. **`open` queries SQLite:** SQLite walks its encrypted B-trees (decrypting only the few 4 KiB index pages it touches, or hitting its 16 MiB page cache) to fetch the `StreamInfo` and the 2 extent rows above.
2. **Pinning:** `open` registers a **pin** on physical page ranges `[300..310)` and `[850..866)` in `Core`. Until `r` is dropped, the allocator and compactor will never reuse or overwrite those pages, even if another write deletes or rewrites the stream.
3. **`seek(45_000)`:** Just sets `r.pos = 45_000` in memory. Zero disk I/O.
4. **`read_exact(&mut buf)`:**
   - `logical_page = 45_000 / 4064 = 11`
   - `offset_in_page = 45_000 % 4064 = 296`
   - Logical page `11` falls in Extent 1 (`10..26`) at offset `11 - 10 = 1`.
   - Physical page `P = 850 + 1 = 851`.
   - `StreamReader` reads up to 64 contiguous pages starting at `851` (capped by extent end: `851..866`) with one vectored `preadv`, which puts each page's payload straight into its buffer and the 32-byte trailers into a side array, decrypts the payloads in place, and copies `1024` bytes starting at byte `296` of page `851`.

`StreamReader` always reads and seeks over plain bytes; the walkthrough above is the `Codec::None` case, where stored and plain offsets are the same. For `Codec::ZstdSeekable` (independent 256 KiB zstd frames + trailing standard seek table) a seek finds its frame in O(log F) through the seek table and decodes only that frame. For `Codec::Zstd` / `Codec::ZstdMax` (one zstd frame) a seek decodes forward from the current position, restarting from the beginning to go backwards, so prefer `ZstdSeekable` for large streams read at random. `StreamReader` owns `Arc<Core>` (`'static + Send + Sync`), so it can be moved to background or HTTP worker threads independently of `Container`.

Besides its sequential position, a `StreamReader` answers positional reads (`read_at(&self, buf, offset)`, and `StreamRef::read_range` on top of it) without touching that position, so one reader in an `Arc` serves concurrent HTTP Range requests: `Codec::None` reads only the pages holding the range, straight into the caller's buffer; `ZstdSeekable` decodes the frames holding it and keeps the last one; single-frame zstd keeps a second decoder behind a lock that moves forward from the previous `read_at`.

Full reads via `stream(..).read()` / `read_into()` / `read_encoded()` read straight into the output buffer (using `preadv` on Unix local mounts, or a single contiguous `pread` per batch on Windows and `IoProfile::Network`) and verify the stream's `seal` before decompressing. The seal hashes only the 16-byte GCM tag of each page, so it costs a 254th of hashing the bytes, while still catching an older but valid page put back in place. Streams of several MiB are read and written in parallel across up to 8 threads, each taking a contiguous run of pages; the main thread feeds their tags into the seal in order. `StreamRef::verify()` checks the seal and the BLAKE3 `digest` of the stored bytes in constant memory (4 MiB at a time), and so does `check(CheckDepth::Deep)`.

A `StreamReader` read in order from the start verifies too, incrementally: each window of pages it decrypts hands its tags and bytes to a verifier, which takes in pages in logical order (skipping pages it already has, ignoring windows ahead of it, such as the seek table a `ZstdSeekable` reader reads first). When the last plain byte is read, the verifier reads whatever pages the decoder never needed (a seek table, a frame's epilogue) and compares the seal and digest; a mismatch fails that read with `InvalidData`, so a sequential consumer never sees a clean end of a replayed stream. A seek that moves the position, or a positional read, switches the verifier off; such reads authenticate every page they touch, but not the seal.

---

## 7. Querying: SQLite Indexes vs. `ReadCache`

`ReadOps::query()` combines two strategies so both structured queries and substring search are fast:

1. **Structured queries run purely in SQLite:**
   Filters like `membership(..)`, `in_collection`, exact `tag(namespace, text)`, `created_since`, `created_before`, `kind`, `sort`, `offset` and `limit` compile to indexed SQL (`IN (SELECT ..)` driven from the collection or tag side, `ORDER BY`, `LIMIT/OFFSET`). SQLite decrypts only the 4 KiB index pages it visits; `ReadCache` is not loaded at all.
   - `membership(..)` (`Any`, `InSome`, `InNone`, `AnyOf(ids)`, `AllOf(ids)`) is one filter, so the last call wins. `in_collection` and `tag` add a condition per call, and all conditions are ANDed.
   - `created_since(ts)` is inclusive (`created_at >= ts`); `created_before(ts)` is exclusive. An empty `AnyOf` / `AllOf` matches nothing.
2. **Substring text search (`.text("blue")`) uses a SOA/CSR `ReadCache` + cost-based routing:**
   `ReadCache` packs all object→tag and object→collection links into two flat `Vec<u32>` CSR arenas and all lowercase tag/collection strings into NUL-delimited contiguous `LowerArena` buffers, scanned once per query into L1-resident `u64` bitsets. When `.text(..)` matches no tags/collections, `Query` returns empty immediately without touching SQLite; when it matches ≤ 32 tags/collections, it routes through SQLite's link indexes (`nvlhd_idx_object_tags_tag` / `nvlhd_collection_objects`); for broader matches, it scans the covering index by integer `oid` (dense array lookup) and materializes `String` IDs only for matching rows in the requested page. `ReadCache` loads lazily via three zero-join sequential scans and is patched incrementally on committed writes.
3. **Keyset paging:** every `Sort` ends in the object id (`Newest`: `created_at DESC, id DESC`; `Oldest`: `created_at ASC, id ASC`), so the order is total. `Query::after(cursor)` adds a row-value comparison `(o.created_at, o.id) < (?, ?)` (or `>`), which `nvlhd_idx_objects_created` serves directly; the scan path compares the same key in Rust. `QueryPage::next` comes from fetching one row past the limit. `total` ignores the cursor.
4. **Snapshots:** a query that reads more than once (`page()` counts and fetches; text search reads the cache and the index) runs in one read transaction on a `Reader`. A `Reader`'s cache is current when it was loaded at the `links_generation` its snapshot sees: a counter in `nvlhd_settings` that every commit changing links bumps inside the transaction, so cache and index always agree within a snapshot.

---

## 8. Writes, Crash Safety & Recovery

### Deferred Free (Why Rollbacks Never Corrupt Data)

Imagine a write transaction rewrites stream `"image"` (freeing old pages `300..310`) and then allocates space for another stream in the **same** transaction. If the allocator handed out pages `300..310` immediately, and the transaction later rolled back (or crashed), the index would revert to pointing at `300..310`, whose bytes were already overwritten!

`nvlhd` prevents this with **copy-on-write + deferred free**:
1. Rewrites always write new encrypted bytes to **different** physical pages and `fsync` them before committing the index.
2. Pages freed during a `Container::write` transaction are held in an in-memory `freed` list and are **not** inserted into `nvlhd_free` / `nvlhd_small_free` until the very end of the transaction, right before `COMMIT`.
3. The commit syncs the write-ahead log before `commit` returns, making it durable before any subsequent transaction can reuse those freed pages. A `Durability::Deferred` commit skips that sync, so the pages it frees are pinned instead (the allocator skips pinned ranges, as for `StreamReader`s) until the log is synced: if a crash undid the commit, nothing has overwritten the pages the index points at again.
4. If a transaction rolls back after extending `arena_end`, `nvlhd` returns the unused tail pages to `nvlhd_free` in a follow-up transaction (or, if that fails, marks the container unclean so the next open reconciles them).
5. **Reader snapshots** (`Reader::read`, multi-statement reads) may still look up a stream a later commit deleted or rewrote. Each snapshot registers with the container's hub (`src/container/shared.rs`) before its `BEGIN`; a commit that frees pages while any snapshot is open pins them, and the pin goes when every open snapshot began after that commit. So a snapshot never reads pages reused under it, and outside long snapshots nothing is held back.

### Unclean-Close Recovery

If the process is killed (`SIGKILL` / power cut) while `clean == 0`:
1. On the next open, SQLite reads the committed transactions in the encrypted `-wal` through the VFS (and replays a hot `-journal`, if a crash hit while the index was out of log mode).
2. On a **writable** open, `recover::reconcile` collects every live page range referenced by the superblock (`toc_map`) and the committed index (`nvlhd_extents`, `nvlhd_small_segments`).
3. It rebuilds `nvlhd_free` and `nvlhd_small_free` as the exact complement of those live pages, and truncates the file after the last live page.

After a clean close, a writable open skips the rebuild. It only recomputes `arena_end` from the index and free lists, and truncates anything past it. `close()` leaves the container marked unclean if a `-wal` or `-journal` is still on disk or a rolled-back write could not return its pages, so the next writable open reconciles.

You can also invoke this on demand with `Container::repair()`, or verify everything read-only with `check(CheckDepth::Quick | Deep)`. A check reports *leaked* pages (arena pages neither free nor referenced: what a crash or a failed rollback leaves) as `Problem::Leaked`, but only where every page is accounted for: on the writer's connection outside a transaction, or on a container nothing writes. A `Reader` cannot tell a leak from pages an open transaction just took from the arena end. `repair` fixes leaked, lost or doubly-free space (`Problem::fixed_by_repair`); it does not fix overlapping data.

### Backups

`Backup::to(dest)` checkpoints the log, then copies the arena page by page behind a superblock marked clean with no WAL extent. Index page 1's header bytes 18 and 19 are switched from WAL (2, 2) to rollback (1, 1) in memory, and the page re-sealed, so the copy opens as a single file; the same code streams to a `Write` for `to_writer`. The copy goes through `Storage::write_new`: `FileStorage` writes it to `<dest>.nvlhd-tmp-XXXXXXXX` next to `dest`, syncs it, hard-links it to `dest` (which fails if `dest` exists, so nothing is overwritten; on file systems without hard links it checks and renames), unlinks the temp file and syncs the folder; `MemoryStorage` writes it into a scratch buffer and moves that in. If the container keeps its log inside the file, that extent's pages are zeroed and the copy is opened once, in the scratch storage, to return them to the free list (a streamed copy is marked unclean instead).

A **rekeyed** copy (`Backup::rekey`) gets a fresh vault key, a new container uuid and key epoch 1. It walks every stream's extents in logical order, decrypting each page with the old codec and sealing it at the same page number with the new one, and hashes the new tags into the stream's new seal. Index extents are re-sealed the same way. Pages nothing references are never written, so they read as zeros: no ciphertext under the old key survives. Because the seals live in the index, the copy is then opened once (with the new key, at epoch 1) to store them and rebuild its free lists, and closed cleanly before it is moved into place. That open keeps its log and journal in memory, so it works on any storage. `Container::rekey` writes the copy through `Storage::replace`, which closes the container and then swaps the copy in (`FileStorage` renames it over the original). A stream page that fails to authenticate is written as zeros and the stream keeps its old seal, so it stays unreadable in the copy.

---

## 9. Compaction (Defragmenting Without `VACUUM`)

Deleting or rewriting streams leaves free holes in `nvlhd_free`, so the `.nvlhd` file does not automatically shrink unless freed pages happen to sit at the very end.

`Container::compact` defragments and shrinks the file in place, in crash-safe batches:

```text
Before:  [TOC 0][stream A][  FREE  ][stream B][ FREE ][TOC 1][stream C]
After:   [TOC 0][stream A][stream B][stream C][TOC 1]  ◄── file truncated here
```

1. **Streams:** Walks regular (extent-placed) streams in ascending order of their first page, up to 64 streams or 8 MiB per transaction. A stream only moves if the free space below its first page can hold the whole stream, filling the lowest free ranges first (so it may be split across several extents). Moving a page decrypts and re-encrypts it at its new page number (since AAD includes `page_number`), straight from the old pages to the new ones. The stream's `seal` is rewritten from the new tags; its `digest` stays the same.
2. **Small-object segments:** Relocates each whole 1 MiB segment into a single lower free range big enough to hold it, copying only the slots in use, and repeats until no segment moves.
3. **TOC extents:** First checkpoints the write-ahead log, so every index page is in its extent. Then moves each TOC extent in strict crash-safe order:
   1. Claim a lower free range in a SQLite transaction.
   2. Copy and re-encrypt the extent into it (`fsync`). Spare index pages SQLite never wrote (all-zero trailer) are copied as blank pages.
   3. Update `toc_map` in the inactive superblock slot (`fsync`).
   4. Free the old TOC pages in a subsequent SQLite transaction.

   A crash between steps leaves pages that the next open's reconcile returns.
4. **Trim:** Checkpoints the log, then truncates trailing free space after the highest used page, returning space to the OS.

Pages a transaction frees reach the free list only as it commits, so a stream may find no room below it only because an earlier stream of the same batch moved but has not committed. That stream ends the batch, which commits, and is tried again first in the next. Moving segments and index extents can open room for streams above them, so the steps repeat in rounds until a round moves nothing: a completed compaction leaves nothing a second one would move.

`Compact::budget` stops starting new batches (or segment or index moves) once its time is up, then trims; `CompactStats::completed` says whether it reached the fixpoint. The progress callback runs after each committed batch; `Break` returns `Error::Cancelled` and keeps every committed batch.

`ContainerStats::reclaimable_bytes` replays these exact moves (same order, same batches, the same whole-range rule for segments and index extents) on an in-memory copy of the free list, so it predicts what `compact` would give back, including holes it cannot fill: a hole smaller than the index extent above it stays.

Free ranges that overlap pages pinned by open `StreamReader`s are never used as move targets or trimmed (`reclaimable_bytes` ignores pins). A stream that is being read can still be moved, because its old pages stay pinned until the reader drops. Unlike SQLite's `VACUUM`, compaction needs no extra temporary copy of the file and keeps every committed batch if interrupted.

---

## 10. Locking, Concurrency & Application Isolation

- **Cross-process locking (`src/storage/file.rs`):** Opening a container in a `FileStorage` acquires either an OS lock (`LockStrategy::OsLock`: `flock` on Unix with a 200 ms retry window, `LockFileEx` on Windows) or an atomic cooperative lockfile (`LockStrategy::LockFile`, default for `IoProfile::Network` on SMB/NFS/FUSE mounts), plus an in-process weak-handle registry keyed by file identity. On Windows the lock is taken on the handle the container reads and writes through, since `LockFileEx` locks are mandatory. Other storages lock with `Storage::lock`; `MemoryStorage` allows one writer or any number of readers across its clones. In `IoProfile::Network`, superblock commits also verify generation fencing against the on-disk slot before writing.
- **In-process concurrency (`Reader`, `ReadPool`, `Shared` & `StreamReader`):** Within the owning process, `Container::reader()` returns `Send`, read-only `Reader` handles backed by SQLite connections sharing the VFS's in-memory SHM and WAL; `Reader::read` runs a body in one read transaction (a WAL snapshot), and `try_clone` opens another connection. `ReadPool` (`Container::read_pool(n)`) lends readers to any thread, opening up to `n` lazily. `Shared` (`Container::into_shared()`) puts the container behind a mutex for writes and a `ReadPool` for reads, so reads never wait on a write. Every handle shares a `Hub`: commit subscribers (`subscribe()`), the open snapshots and the pins they hold (§8), and the pools to drain on close, so `close()` closes idle pooled readers first and only a reader in use makes it `Error::ReadersOpen`. `StreamReader` is detached (`'static + Send + Sync`) and pins its extents in `Core`.
- **Change notifications:** with a subscriber, a `Tx` records what it changes (objects created and deleted, streams, metadata, links, tag/collection/settings/app-table flags), restoring the record when a savepoint rolls back, and sends a `Commit` to each `std::sync::mpsc` receiver after a successful commit (pruning dropped ones). Without subscribers it records nothing.
- **Application SQL isolation (`src/index/raw_sql.rs`):** Applications can create and query their own tables inside the same encrypted SQLite index using `raw_query`, `prepare_raw_query`, `raw_execute`, `prepare_raw_execute`, `raw_execute_batch`, and `migrate`. Before preparing any caller SQL, `nvlhd` installs an RAII-guarded SQLite authorizer callback:
  - `raw_query` / `prepare_raw_query` only allow read-only queries (`SELECT`, functions, and recursive CTEs) against application tables. Reading `nvlhd_*` tables is rejected: the typed API reads them, so their layout stays free to change. Any `PRAGMA`, or any statement SQLite does not consider read-only, is rejected.
  - Write/DDL statements may only touch non-`nvlhd_*` tables, indexes, triggers, and views (temporary objects are also allowed). Modifying `nvlhd_*` objects, running explicit `BEGIN`/`COMMIT`/`SAVEPOINT`, `ATTACH`/`DETACH`, or setting `PRAGMA`s is rejected with `Error::Denied`. Reading a `PRAGMA` is allowed.
