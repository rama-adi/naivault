# NVLHD Container Format Specification (v1)

**NVLHD** (*NaiVault Hard Disk*) is a single-file encrypted container format (`.nvlhd`) structured as an array of fixed 4 KiB physical pages: two alternating plaintext superblock slots followed by an encrypted arena holding an embedded SQLite index (TOC) and raw object data streams.

All multi-byte integers in binary structures are **little-endian** (`LE`).

---

## 1. Constants & File Layout

| Constant | Value | Meaning |
| --- | --- | --- |
| `MAGIC` | `4E 56 4C 48 44 0D 0A 1A` | `"NVLHD\r\n\x1a"` (CRLF detects text corruption; `\x1a` stops DOS text dumps) |
| `FORMAT_VERSION` | `1` | Container binary format version |
| `TOC_SCHEMA_VERSION` | `2` | Internal `nvlhd_*` SQLite schema version (`PRAGMA user_version`) |
| `PAGE_SIZE` | `4096` bytes | Physical page size |
| `TRAILER_LEN` | `32` bytes | Per-page AES-256-GCM trailer (`12` nonce + `16` tag + `4` epoch) |
| `PAYLOAD_LEN` | `4064` bytes | Plaintext capacity per physical page (`PAGE_SIZE - TRAILER_LEN`) |
| `ARENA_START` | `16` | First encrypted page (byte offset `65536`) |
| `MAX_TOC_EXTENTS` | `128` | Maximum entries in `superblock.toc_map` |
| `META_AREA_PAGES` | `7` | Pages of key slot metadata per superblock slot (`MAX_META_AREA_LEN` = 28,672 bytes) |
| `MAX_CUSTOM_META_LEN` | `4096` | Most public metadata one custom key slot keeps |
| `SMALL_LIMIT` | `65536` bytes (64 KiB) | Non-empty streams whose **stored** (post-compression) size is strictly smaller than this are placed in small-object segments |
| `SEGMENT_PAGES` | `256` pages (1 MiB) | Size of one small-object segment |

```text
container.nvlhd   (array of 4,096-byte physical pages)
+--------------------------------------------------+ page 0       (offset 0)
| Superblock slot A (plaintext, 3820 B + zero pad) |
+--------------------------------------------------+ page 1       (offset 4096)
| Superblock slot B (plaintext, 3820 B + zero pad) |
+--------------------------------------------------+ pages 2..8   (offset 8192)
| Key slot metadata area of slot A (plaintext)     |
+--------------------------------------------------+ pages 9..15  (offset 36864)
| Key slot metadata area of slot B (plaintext)     |
+--------------------------------------------------+ page 16      (offset 65536, ARENA_START)
| Encrypted arena:                                 |
|   - Embedded SQLite index (TOC) extents          |
|   - Object stream extents                        |
|   - Small-object segments (256 pages each)       |
|   - Free pages                                   |
+--------------------------------------------------+ EOF
```

---

## 2. Superblock

Pages 0 and 1 hold two alternating superblock slots, and each has its own key slot metadata area (pages 2..8 for slot A, 9..15 for slot B). A writer always encodes into the **inactive** slot with `generation = current.generation + 1`: it writes that slot's metadata area (when non-empty), then all 4,096 bytes of its superblock page, and syncs the file. The page holds the area's length and SHA-256, so a crash that leaves either one half-written makes the slot fail to decode, and the other slot (the previous generation) is used.

### 2.1 Binary Layout (3,820 bytes used, zero-padded to 4,096)

| Offset | Size | Field | Type / Notes |
| ---: | ---: | --- | --- |
| `0` | 8 | `magic` | `[u8; 8]`, must equal `"NVLHD\r\n\x1a"` |
| `8` | 4 | `format_version` | `u32`, must equal `1` |
| `12` | 4 | `superblock_len` | `u32`, `3820` (bytes covered, `crc32c` included) |
| `16` | 8 | `required_features` | `u64` bitmask (unknown set bit → refuse to open; bit 0 `0x1`: `INCOMPLETE`) |
| `24` | 8 | `compat_features` | `u64` bitmask (reserved `0`; unknown bits may be ignored) |
| `32` | 16 | `container_uuid` | `[u8; 16]`, random UUID v4 generated at creation, bound into page AAD |
| `48` | 16 | `app_id` | `[u8; 16]`, authenticated application identifier (`[0; 16]` for generic NVLHD) |
| `64` | 8 | `generation` | `u64`, monotonically increasing; starts at `1` |
| `72` | 4 | `key_epoch` | `u32`, starts at `1`, incremented on every writable open |
| `76` | 1 | `clean` | `u8`, `0` while open for writing, `1` after clean close |
| `77` | 1 | `key_mode` | `u8`, `0` = Open, `1` = Locked |
| `78` | 1 | `key_slot_count` | `u8`, `1` for Open; `1..=16` for Locked |
| `79` | 1 | `reserved` | `u8`, written as `0` |
| `80` | 4 | `next_slot_id` | `u32`, monotonically increasing next `SlotId` (starts at `1`) |
| `84` | 4 | `wal_pages` | `u32`, embedded WAL extent page count (`0` when unused) |
| `88` | 8 | `wal_start` | `u64`, embedded WAL extent start page (`0` when unused) |
| `96` | 2112 | `key_slots` | Up to 16 × 132-byte key slots (see §2.2); unused entries zeroed |
| `2208` | 4 | `toc_count` | `u32`, active entries in `toc_map` (`0..=128`) |
| `2212` | 1536 | `toc_map` | 128 × `(start_page: u64, page_count: u32)` = 12 bytes each; entries `toc_count..128` are zero |
| `3748` | 4 | `meta_len` | `u32`, bytes of this slot's metadata area in use (`0..=28672`) |
| `3752` | 32 | `meta_hash` | SHA-256 of those `meta_len` bytes (of the empty string when `0`) |
| `3784` | 32 | `auth` | HMAC-SHA256 over bytes `0..3784` using `sb_hmac_key` (§3.1); covers the metadata area through `meta_hash` |
| `3816` | 4 | `crc32c` | Castagnoli CRC32C (polynomial `0x82F63B78`) over bytes `0..3816` |

### 2.2 Key Slots (`offset 96`, up to 16 × 132 bytes)

Each 132-byte `RawKeySlot` has a uniform header:
- `0..4`: `slot_id` (`u32 LE`, non-zero stable identifier)
- `4`: `kind` (`0` = Open, `1` = Password, `2` = RawKey, `3` = Custom)
- `5`: `reserved` (`u8`, zeroed)
- `6..8`: `meta_len` (`u16`, bytes of the metadata area this slot owns, `0..=4096`, for `Custom`; `0` otherwise)
- `8..68`: `wrapped` (`[u8; 60]`): for `Open`, raw 32-byte `vault_key` + 28 zero bytes; for locked kinds, `nonce (12) || ciphertext (32) || tag (16)` where `ciphertext || tag` is `AES-256-GCM(key=KEK, nonce=nonce, aad="", plaintext=vault_key)`
- `68..132`: `params` (`[u8; 64]`):
  - **`kind == 0` (Open, `key_mode == 0`, `key_slot_count == 1`):** zeroed.
  - **`kind == 1` (Password, `key_mode == 1`):** the key derivation function's name and its inputs. `KEK = KDF(password, salt, costs)`, computed by the `PasswordKdf` registered under that name.

    | Offset in `params` | Size | Field | Description |
    |---|---|---|---|
    | `0` | 16 | `algorithm` | `[u8; 16]`, KDF name, UTF-8 NUL-padded; `"argon2id"` is built in |
    | `16` | 16 | `salt` | `[u8; 16]`, random per slot |
    | `32` | 4 | `memory_cost_kib` | `u32` |
    | `36` | 4 | `time_cost` | `u32` |
    | `40` | 4 | `parallelism` | `u32` |
    | `44` | 20 | `reserved` | written as `0` |

    The three costs are stored as given; each algorithm defines their meaning. For `"argon2id"` they are memory in KiB, passes and lanes, and `KEK = Argon2id v0x13(password, salt, m=memory_cost_kib, t=time_cost, p=parallelism, 32-byte output)`. A name this build has no `PasswordKdf` for does not make the slot invalid: decoding accepts it, and unlocking that slot with a password fails with `KdfUnavailable`.
  - **`kind == 2` (RawKey, `key_mode == 1`):** `tag ([u8; 16])` (caller label; `"nvlhd-recovery"` marks a recovery key), 48 zero bytes. `KEK` is the caller-supplied 32-byte key directly.
  - **`kind == 3` (Custom, `key_mode == 1`):** `tag ([u8; 16])` (authenticator type, e.g. `"fido2-hmac-v1"`), 48 zero bytes. The slot's public metadata (credential id, salt, sealed blob) is its `meta_len` bytes of the metadata area: the area is the concatenation of every custom slot's metadata, in slot order. `KEK` comes from the caller's `Unlocker`.

Open and locked slots cannot be mixed, and a locked container always has `1..=16` active slots (removing the last remaining slot is refused).

### 2.3 Slot Selection & Verification Algorithm

1. Read page 0 and page 1 (4,096 bytes each).
2. Decode each slot, rejecting it if:
   - `magic` does not match (`NotContainer`),
   - `format_version != 1` (`Unsupported`),
   - `superblock_len != 3820` or `crc32c(slot[0..3816]) != slot[3816..3820]` (`Corrupt`),
   - `meta_len > 28672`, the SHA-256 of the slot's metadata area does not match `meta_hash`, or the custom slots' `meta_len`s do not add up to `meta_len` (`Corrupt`),
   - any unknown `required_features` bit is set (`Unsupported`),
   - `key_mode` is not `0` or `1`, or any active slot's `kind` is unknown (`Unsupported`),
   - `toc_count > 128` (`Corrupt`).
3. Choose the decoded slot with the highest `generation`. If neither slot decodes, return `NotContainer` when neither has `magic`, otherwise the error of the slot that failed.
4. If the caller passed an `app_id` (`Options::app_id`) and it does not match `app_id`, refuse with `AppIdMismatch`.
5. If `INCOMPLETE` is set and caller did not set `allow_incomplete`, refuse with `Incomplete`.
6. Unlock `vault_key`: for each credential in the order given, try each slot it fits (passwords fit `Password` slots, raw keys `RawKey` slots with their tag, unlockers `Custom` slots with their tag). A password slot whose KDF is not registered is skipped (`KdfUnavailable` if nothing unlocks), as is one whose parameters exceed the ceiling for its algorithm (`KdfTooExpensive`); a KDF that fails is noted as `Kdf` and the next slot tried. No fitting slot is `NoMatchingSlot`. When fitting slots all fail, the most telling reason is reported: an `Unlocker` or `Kdf` error, then `KdfUnavailable`, then `KdfTooExpensive`, else `WrongKey`.
7. Derive `sb_hmac_key` (§3.1) and verify `HMAC-SHA256(sb_hmac_key, slot[0..3784]) == slot[3784..3816]` in constant time. A mismatch fails the open with `Corrupt`; there is no fallback to the other slot.
8. When opening for writing, write a new slot with `key_epoch + 1` and `clean = 0` before any arena page is written.

---

## 3. Key Derivation & Page Encryption

### 3.1 Key Hierarchy

```text
password + salt ──KDF (Argon2id)──► KEK (32 B) ──AES-256-GCM unwrap──► vault_key (32 B)

vault_key ──HKDF-SHA256(salt=none, info="nvlhd-page-v1" || epoch_u32_le)──► page_key[epoch] (32 B)
vault_key ──HKDF-SHA256(salt=none, info="nvlhd-superblock")───────────────► sb_hmac_key     (32 B)
```

All HKDF expansions use RFC 5869 HKDF-SHA256 with an empty salt (`None`).

### 3.2 Encrypted Physical Page Format

Every arena page (`page_number >= 16`) and every encrypted sidecar page (after page 0) has this exact 4,096-byte layout:

```text
+------------------------------------------+-----------+----------+---------------+
| ciphertext (4,064 bytes)                 | nonce(12) | tag (16) | epoch (u32 LE)|
+------------------------------------------+-----------+----------+---------------+
0                                        4064        4076       4092            4096
```

**AAD (45 bytes):**

| Offset | Size | Field | Value |
| ---: | ---: | --- | --- |
| `0` | 16 | `container_uuid` | From superblock |
| `16` | 1 | `domain` | `0` = Arena (main file), `1` = Sidecar file (§4.2) |
| `17` | 8 | `page_number` | `u64 LE`, physical page number in its file |
| `25` | 4 | `epoch` | `u32 LE`, matches the page's trailer `epoch` |
| `29` | 16 | `file_id` | `[0; 16]` for Arena; `sidecar_id` for a sidecar file |

**Sealing a page:**
1. Generate 12 cryptographically random bytes for `nonce`.
2. Let `epoch = current_write_epoch`.
3. Encrypt `page[0..4064]` in place with `AES-256-GCM(page_key[epoch], nonce, AAD)` to produce `tag`.
4. Write `nonce` to `4064..4076`, `tag` to `4076..4092`, and `epoch.to_le_bytes()` to `4092..4096`.

**Opening a page:**
1. Read `nonce = page[4064..4076]`, `tag = page[4076..4092]`, `epoch = u32::from_le_bytes(page[4092..4096])`.
2. Derive (or fetch cached) `page_key[epoch]`.
3. Verify `tag` and decrypt `page[0..4064]` in place with `AES-256-GCM(page_key[epoch], nonce, AAD)`.

**Blank index pages:** For TOC pages, if all 32 trailer bytes (`page[4064..4096]`) are `0x00`, the page is treated as an unwritten blank page and returns 4,096 zero bytes.

---

## 4. Embedded SQLite Index & Sidecar Files

### 4.1 SQLite Configuration

The embedded index is a standard SQLite database opened through the `"nvlhd"` VFS with:
- `PRAGMA locking_mode = NORMAL` (coordinated in-process via in-memory `xShmMap` / `xShmLock` / `xLock`, so concurrent in-process `Reader` connections read WAL snapshots with zero `-shm` files on disk)
- `PRAGMA foreign_keys = ON`
- `PRAGMA temp_store = MEMORY`
- `PRAGMA cache_size = -16384` (~16 MiB for writer; `-8192` for concurrent readers)
- When writable: `PRAGMA synchronous = FULL`, `PRAGMA wal_autocheckpoint = 4096`, `PRAGMA journal_size_limit = 4194304` and `PRAGMA journal_mode = WAL`
- At creation: `PRAGMA page_size = 4096` and `SQLITE_FCNTL_RESERVE_BYTES = 32`, then the schema, then `journal_mode = WAL`
- The VFS reports `SQLITE_IOCAP_SAFE_APPEND` and `SQLITE_IOCAP_POWERSAFE_OVERWRITE` (see §4.2)

Logical SQLite page `L` maps to physical arena page `P` through `superblock.toc_map` in order (a binary search over the running page counts). `xFileSize` reports `sum(page_count) * 4096` (mapped capacity); SQLite uses its own in-header page count to ignore spare mapped pages. Main-database `xWrite` pages are staged in a write-combining buffer and flushed in sorted contiguous runs on `xSync` (reducing checkpoint write syscalls/RPCs).

**Journal modes:** while the container is open for writing, the index runs in write-ahead-log mode (§4.2), backed either by a `<container>-wal` sidecar (`WalLocation::Sidecar`) or an embedded arena extent inside the container (`WalLocation::Embedded`, tracked by `wal_start`/`wal_pages` in the superblock). Closing checkpoints the log, reclaims any embedded WAL extent, and switches back to `journal_mode = DELETE`, so a closed index is an ordinary single-file rollback-mode database.

**Growing the map:** before a write transaction commits, `nvlhd` makes sure the map holds the index's new page count. When SQLite writes past the mapped capacity, or a commit will need more, `nvlhd` takes `max(pages needed, 256, capacity / 8)` pages at the arena end and zeroes them so they read as blank. If they directly follow the last `toc_map` entry, it extends that entry; otherwise it appends a new one. It then commits the new map to the inactive superblock slot. If all 128 entries are in use, the write fails with `SQLITE_FULL`.

**Locks and temporary files:** The container file is locked as a whole when opened (`LockStrategy::OsLock` or cooperative `LockStrategy::LockFile` for network mounts). Inside the owning process, the VFS coordinates concurrent `Reader` connections via in-memory `xLock` and `xShm*` (no `-shm` file). Temporary files are refused (`temp_store = MEMORY`).

### 4.2 Sidecar Files (`<container>-wal`, `<container>-journal`)

Two sidecar files can exist next to the container, both in the format below. These are the names `FileStorage` gives them; another storage keeps them as its `Part::Wal` and `Part::Journal`, in the same format. A storage without them keeps the log in the container (`WalLocation::Embedded`) and the journal in memory.
- **`<container>-wal`**, SQLite's write-ahead log: exists while the container is open for writing. Commits append to it; a checkpoint (automatic at 4,096 pages, and on compaction, trimming and close) copies the logged pages into the index and syncs the container, after which SQLite reuses the log from the start. Closing deletes it. After a crash, the next open replays it.
- **`<container>-journal`**, a rollback journal: exists only while the index is out of log mode (while a container is created, and while the index leaves log mode at close, which rewrites only index page 1). Closing deletes it.

| Physical Page | Contents |
| --- | --- |
| Page `0` | **Plaintext header** (44 bytes, zero-padded to 4,096):<br>`0..8`: magic `"NVLHDJ\0\x01"`<br>`8..24`: `container_uuid` (`[u8; 16]`)<br>`24..40`: random `sidecar_id` (`[u8; 16]`, used as `file_id` in AAD)<br>`40..44`: `crc32c` over `0..40` |
| Pages `1`, `2` | **Commit records** (two slots), each: `seq: u64 LE` at `0..8`, `len: u64 LE` (the file's length in bytes) at `8..16`, `seal: [u8; 32]` at `16..48`, then the file's partial last chunk (`len % 4000` bytes), zero-padded |
| Page `k + 3` | **Data chunk `k`:** bytes `[k*4000 .. (k+1)*4000]` of the file (the rest of the payload zeroed), present for every full chunk |

Every page after page 0 is sealed with `domain = 1`, `page_number` = its physical page number and `file_id = sidecar_id`. A record's `seal` is SHA-256 over the 16-byte GCM tags of data chunks `0 .. len / 4000`, in order.

**Loading:** if the header fails validation or `container_uuid` does not match, the file is empty (0 bytes). Otherwise its bytes are those of the newest record (highest `seq`) that authenticates and whose full chunks all authenticate and match its `seal`: those chunks followed by the record's partial chunk. If no record qualifies, the file is empty, and the next write starts over under a new `sidecar_id`.

**Writing:** writes stay in memory until SQLite syncs (or closes) the file. A flush writes the full chunks that changed, then a record for the whole file into the slot the last sync did not make durable, with `seq` one higher. The slot it replaces never holds the durable record. SQLite only appends to the part of a log or journal it still needs: it rewrites a log from the start only after a checkpoint copied it into the index and synced, and a journal's header only after its transaction ended. So the chunks the durable record covers are not rewritten while they matter, and the partial chunk being appended to lives in the record. A crash during a flush therefore leaves the last synced file or the new one, never a mix, even if a page write is torn.

That guarantee is why the VFS reports:
- `SQLITE_IOCAP_SAFE_APPEND`: SQLite takes a journal's record count from its size instead of writing and syncing it separately.
- `SQLITE_IOCAP_POWERSAFE_OVERWRITE`: SQLite does not pad each log commit to a sector boundary with copies of its last frame.

### 4.3 Commit Order

A write transaction that wrote stream pages syncs the container before `COMMIT`, so they reach storage before the log entry that references them. The commit itself appends the changed index pages to the log and syncs the log: that sync is the commit point. So a commit costs one fsync, plus one more if it wrote stream data. With `SyncMode::Full` on Apple platforms, the data sync is `F_BARRIERFSYNC` (a write barrier) rather than `F_FULLFSYNC`: the log's `F_FULLFSYNC` that follows flushes the drive's cache, data included. Index pages reach the container only at a checkpoint, which syncs the container before the log is reused.

---

## 5. Internal Index Schema (`PRAGMA user_version = 1`)

Tables with the `nvlhd_` prefix (matched case-insensitively) are owned by `nvlhd` and protected from application writes by a SQLite authorizer callback.

Rows refer to each other by integer keys (`oid`, `sid`, `tid`, `cid`). The text `id`s applications use appear once, in their table's unique index. Integer keys keep every index small, and rows created together sit together in each B-tree, so a transaction rewrites few index pages.

`text_norm` holds the trimmed, lowercased tag text (`nvlhd::normalize`). Tags are unique per `(namespace, text_norm)`; collection titles are not unique. `nvlhd_settings` holds `nvlhd`'s own settings: `app_schema_version`, the application schema version `migrate` records (decimal text), and `links_generation`, an integer every commit that changes tag or collection links increments (absent means 0), which tells a reader whether its read cache matches its snapshot. Containers written before it moved there kept it under the same key in `nvlhd_app_settings`; readers fall back to that, and the next migration moves it. `nvlhd_app_settings` holds the application's key-value settings.

`nvlhd_object_tags` stores `Option<i64>` qualifiers as `(has_qualifier, qualifier)` (`(0, 0)` for `None`, `(1, q)` for `Some(q)`), so the table is `WITHOUT ROWID` with one composite primary key and one reverse index (`tid, oid`) rather than separate rowid/partial-unique B-trees.

The `codec` column of `nvlhd_streams` and `nvlhd_meta` holds the codec's name as text:

| Name | Codec | Stored bytes |
| --- | --- | --- |
| `none` | `Codec::None` | the plain bytes |
| `zstd` | `Codec::Zstd` | one zstd frame, level 3 |
| `zstd-max` | `Codec::ZstdMax` | one zstd frame, level 19 |
| `zstd-seekable` | `Codec::ZstdSeekable` | independent 256 KiB zstd frames followed by a standard zstd seekable skippable-frame table |
| anything else | `Codec::Custom(name)` | whatever the application's `StreamCodec` of that name writes |

A custom codec's name is its `StreamCodec::name`: 1 to 16 bytes of UTF-8, never one of the four built-in names, and stable forever, since it is the only record of how the bytes were encoded. The container does not record which custom codecs it uses beyond these columns (`SELECT DISTINCT codec FROM nvlhd_streams` lists them). Decoding a custom codec's bytes needs the codec registered with `Options::codec`; the stored bytes, their `digest` and `seal`, compaction, backups and rekeying do not.

Each stream row carries three hashes:
- `digest`: BLAKE3-256 of the stored (encoded) bytes (`nvlhd::content_digest`), computed when the stream is written, alongside writing it and on every core for large streams. `check(deep)`, `StreamRef::verify` and a `StreamReader` read in order verify it.
- `seal`: SHA-256 over the 16-byte GCM tags of the stream's pages, in logical page order. A tag authenticates its page's bytes, page number, epoch and container, so the seal pins the exact pages the stream's last write produced. Full reads, `verify` and in-order `StreamReader`s verify it, which catches an older but valid page put back in place, while hashing 16 bytes per page instead of 4,064. Moving a stream (compaction) reseals its pages and so rewrites `seal`; `digest` does not change.
- `content_hash`: BLAKE3-256 of the plain (decoded) bytes, the same for the same content whatever the codec, so applications can find content they already stored (`nvlhd_idx_streams_hash`). `NULL` only when the stream was written from already-encoded bytes without a known hash. It is not verified on read: the `digest` and `seal` already pin the stored bytes it was derived from.

`content_type` is the media type the writer gave the stream (`NULL` if none); `written_at` is when it was written, in Unix seconds (or the time the writer gave). Equal content is never shared between streams: each stream has pages of its own.

```sql
CREATE TABLE nvlhd_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL) WITHOUT ROWID;
CREATE TABLE nvlhd_app_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL) WITHOUT ROWID;

CREATE TABLE nvlhd_objects (
    oid        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    kind       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_objects_created ON nvlhd_objects(created_at DESC, id DESC);

CREATE TABLE nvlhd_meta (
    oid        INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    codec      TEXT NOT NULL,
    plain_size INTEGER NOT NULL,
    value      BLOB NOT NULL,
    PRIMARY KEY (oid, name)
) WITHOUT ROWID;

CREATE TABLE nvlhd_streams (
    sid         INTEGER PRIMARY KEY,
    oid         INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    placement   INTEGER NOT NULL,
    codec       TEXT NOT NULL,
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,
    seal        BLOB NOT NULL,
    content_hash BLOB,
    content_type TEXT,
    written_at  INTEGER NOT NULL,
    UNIQUE (oid, name)
);
CREATE INDEX nvlhd_idx_streams_hash ON nvlhd_streams(content_hash)
    WHERE content_hash IS NOT NULL;

CREATE TABLE nvlhd_extents (
    sid          INTEGER NOT NULL REFERENCES nvlhd_streams(sid) ON DELETE CASCADE,
    logical_page INTEGER NOT NULL,
    start_page   INTEGER NOT NULL,
    page_count   INTEGER NOT NULL CHECK (page_count > 0),
    PRIMARY KEY (sid, logical_page)
) WITHOUT ROWID;
CREATE INDEX nvlhd_idx_extents_start ON nvlhd_extents(start_page);

CREATE TABLE nvlhd_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE INDEX nvlhd_idx_free_len ON nvlhd_free(page_count, start_page);

CREATE TABLE nvlhd_small_segments (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE TABLE nvlhd_small_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);

CREATE TABLE nvlhd_collections (
    cid        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    title      TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE nvlhd_collection_objects (
    cid INTEGER NOT NULL REFERENCES nvlhd_collections(cid) ON DELETE CASCADE,
    oid INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    PRIMARY KEY (cid, oid)
) WITHOUT ROWID;
CREATE INDEX nvlhd_idx_collection_objects_obj ON nvlhd_collection_objects(oid, cid);

CREATE TABLE nvlhd_tags (
    tid        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    namespace  TEXT NOT NULL,
    text       TEXT NOT NULL,
    text_norm  TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (namespace, text_norm)
);
CREATE TABLE nvlhd_object_tags (
    oid           INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    tid           INTEGER NOT NULL REFERENCES nvlhd_tags(tid) ON DELETE CASCADE,
    has_qualifier INTEGER NOT NULL CHECK (has_qualifier IN (0, 1)),
    qualifier     INTEGER NOT NULL,
    PRIMARY KEY (oid, tid, has_qualifier, qualifier)
) WITHOUT ROWID;
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tid, oid);
```

---

## 6. Threat Model & Security Properties

### What an attacker with a copy of a password-protected `.nvlhd` file **can** see
- Format signature, version, and feature flags (including `INCOMPLETE`)
- Lock mode (`Password`), each password slot's KDF name and parameters, and its salt
- `container_uuid`, which is stable across copies and links copies of the same container
- `generation` and `key_epoch`: roughly how many superblock updates and writable opens the container has had
- `clean`: whether the last writer closed cleanly
- Total file size
- Approximate index capacity (from `toc_map`, which grows by at least 256 pages / 1 MiB or 12.5% of current capacity, whichever is larger)
- The plaintext `epoch` in each page trailer: which writable session last wrote each page, and which index pages were never written (all-zero trailer)
- While the container is open for writing, the existence and size of `<container>-wal` (its size follows the commits since the last checkpoint, up to about 16 MiB, cut back to 4 MiB after each checkpoint)

### What an attacker **cannot** see or forge without the password
- Object IDs, counts, kinds, timestamps, or individual payload sizes
- Collection titles, tag names, memberships, metadata blobs, or stream contents
- Any custom application tables or settings
- Modifications to the superblock (`toc_map`, `key_slot`, `clean`, feature flags), which are caught by `auth` HMAC-SHA256
- Modifications, truncation, or swapping of any arena or sidecar page, which are caught by the AES-256-GCM tag and 45-byte AAD

### Open-mode containers (`KeySlot::Open`)
The `vault_key` is stored unwrapped in the superblock, so anyone with a copy of the file can read everything: object IDs, metadata, tags, collections, application tables and stream contents.

Pages are still AES-256-GCM encrypted and the superblock is still covered by `auth`. This keeps one code path for both modes and catches accidental corruption (torn writes, bit rot, misplaced pages). Because the key travels with the file, these checks do **not** stop deliberate tampering: an attacker can re-encrypt pages and recompute `auth`. Use a password if you need confidentiality or protection against tampering.

### Password changes do not rotate the vault key
`Container::set_keys` (like `add_key_slot`, `replace_key_slot` and `remove_key_slot`) re-wraps the same `vault_key`; no page is re-encrypted. An older copy of the file still opens with the old password, and anyone who learned the `vault_key` (or an open-mode copy of the file) can still decrypt every page of the current file.

### Explicit Non-Goals (Format v1)
- **Rollback protection:** An attacker with write access to storage can replace the entire file with an older valid snapshot, or replace a single page with an older valid version of that same page. Full stream reads verify the stream's seal (§5), catching mixed old/new pages within a stream; `StreamReader`s do not. Whole-container rollback protection (e.g. a Merkle root in the superblock) is not part of format v1.
- **Vault-key rotation:** There is no operation that re-encrypts the container under a new `vault_key`.
