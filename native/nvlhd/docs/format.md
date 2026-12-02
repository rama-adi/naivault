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
| `SMALL_LIMIT` | `65536` bytes (64 KiB) | Non-empty streams whose **stored** (post-compression) size is strictly smaller than this are placed in small-object segments |
| `SEGMENT_PAGES` | `256` pages (1 MiB) | Size of one small-object segment |

```text
container.nvlhd   (array of 4,096-byte physical pages)
+--------------------------------------------------+ page 0       (offset 0)
| Superblock slot A (plaintext, 1736 B + zero pad) |
+--------------------------------------------------+ page 1       (offset 4096)
| Superblock slot B (plaintext, 1736 B + zero pad) |
+--------------------------------------------------+ pages 2..15  (reserved, zeroed)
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

Pages 0 and 1 hold two alternating superblock slots. A writer always encodes into the **inactive** slot with `generation = current.generation + 1`, writes all 4,096 bytes, and syncs the file.

### 2.1 Binary Layout (1,736 bytes used, zero-padded to 4,096)

| Offset | Size | Field | Type / Notes |
| ---: | ---: | --- | --- |
| `0` | 8 | `magic` | `[u8; 8]`, must equal `"NVLHD\r\n\x1a"` |
| `8` | 4 | `format_version` | `u32`, must equal `1` |
| `12` | 4 | `superblock_len` | `u32`, `1736` (bytes covered, `crc32c` included) |
| `16` | 8 | `required_features` | `u64` bitmask (unknown set bit → refuse to open; bit 0 `0x1`: `INCOMPLETE`) |
| `24` | 8 | `compat_features` | `u64` bitmask (reserved `0`; unknown bits may be ignored) |
| `32` | 16 | `container_uuid` | `[u8; 16]`, random UUID v4 generated at creation, bound into page AAD |
| `48` | 8 | `generation` | `u64`, monotonically increasing; starts at `1` |
| `56` | 4 | `key_epoch` | `u32`, starts at `1`, incremented on every writable open |
| `60` | 1 | `clean` | `u8`, `0` while open for writing, `1` after clean close |
| `61` | 1 | `key_slot_kind` | `u8`, `0` = Open, `1` = Password |
| `62` | 2 | `reserved` | `[u8; 2]`, written as `0` (not checked on read) |
| `64` | 96 | `key_slot` | Key material (see §2.2) |
| `160` | 4 | `toc_count` | `u32`, active entries in `toc_map` (`0..=128`) |
| `164` | 1536 | `toc_map` | 128 × `(start_page: u64, page_count: u32)` = 12 bytes each; entries `toc_count..128` are zero |
| `1700` | 32 | `auth` | HMAC-SHA256 over bytes `0..1700` using `sb_hmac_key` (§3.1) |
| `1732` | 4 | `crc32c` | Castagnoli CRC32C (polynomial `0x82F63B78`) over bytes `0..1732` |

### 2.2 Key Slot (`offset 64`, 96 bytes)

- **`key_slot_kind == 0` (Open):**
  - `0..32`: raw 32-byte `vault_key`
  - `32..96`: zero-padded
- **`key_slot_kind == 1` (Password):**
  - `0..4`: `memory_cost_kib` (`u32`, default `65536` = 64 MiB)
  - `4..8`: `time_cost` (`u32`, default `3`)
  - `8..12`: `parallelism` (`u32`, default `1`)
  - `12..28`: `salt` (`[u8; 16]`)
  - `28..88`: `wrapped` (`[u8; 60]`): `nonce (12) || ciphertext (32) || tag (16)`, where `ciphertext || tag` is `AES-256-GCM(key=KEK, nonce=nonce, aad="", plaintext=vault_key)`
  - `88..96`: zero-padded

### 2.3 Slot Selection & Verification Algorithm

1. Read page 0 and page 1 (4,096 bytes each).
2. Decode each slot, rejecting it if:
   - `magic` does not match (`NotContainer`),
   - `format_version != 1` (`Unsupported`),
   - `superblock_len != 1736` or `crc32c(slot[0..1732]) != slot[1732..1736]` (`Corrupt`),
   - any unknown `required_features` bit is set (`Unsupported`),
   - `key_slot_kind` is not `0` or `1` (`Unsupported`),
   - `toc_count > 128` (`Corrupt`).
3. Choose the decoded slot with the highest `generation`. If neither slot decodes, return `NotContainer` when neither has `magic`, otherwise the error of the slot that failed.
4. If `INCOMPLETE` is set and caller did not set `allow_incomplete`, refuse with `Incomplete`.
5. Unlock `vault_key`:
   - If `Open`: read `vault_key` directly (`PasswordNotExpected` if a password was supplied).
   - If `Password`: `MissingPassword` if none was supplied; otherwise derive `KEK = Argon2id v0x13(password, salt, memory_cost_kib, time_cost, parallelism, out_len=32)` and AES-256-GCM unwrap `wrapped` (a wrong password fails authentication with `Crypto`).
6. Derive `sb_hmac_key` (§3.1) and verify `HMAC-SHA256(sb_hmac_key, slot[0..1700]) == slot[1700..1732]` in constant time. A mismatch fails the open with `Corrupt`; there is no fallback to the other slot.
7. When opening for writing, write a new slot with `key_epoch + 1` and `clean = 0` before any arena page is written.

---

## 3. Key Derivation & Page Encryption

### 3.1 Key Hierarchy

```text
password + salt ──Argon2id──► KEK (32 B) ──AES-256-GCM unwrap──► vault_key (32 B)

vault_key ──HKDF-SHA256(salt=none, info="nvlhd-page-v1" || epoch_u32_le)──► page_key[epoch] (32 B)
vault_key ──HKDF-SHA256(salt=none, info="nvlhd-superblock")───────────────► sb_hmac_key     (32 B)
```

All HKDF expansions use RFC 5869 HKDF-SHA256 with an empty salt (`None`).

### 3.2 Encrypted Physical Page Format

Every arena page (`page_number >= 16`) and every encrypted journal page has this exact 4,096-byte layout:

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
| `16` | 1 | `domain` | `0` = Arena (main file), `1` = Sidecar journal |
| `17` | 8 | `page_number` | `u64 LE`, physical page number (Arena) or logical journal page number (Journal) |
| `25` | 4 | `epoch` | `u32 LE`, matches the page's trailer `epoch` |
| `29` | 16 | `file_id` | `[0; 16]` for Arena; `journal_id` for Journal |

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

## 4. Embedded SQLite Index & Sidecar Journal

### 4.1 SQLite Configuration

The embedded index is a standard SQLite database opened through the `"nvlhd"` VFS with:
- `PRAGMA page_size = 4096`
- `SQLITE_FCNTL_RESERVE_BYTES = 32`
- `PRAGMA foreign_keys = ON`
- `PRAGMA temp_store = MEMORY`
- `PRAGMA cache_size = -16384` (~16 MiB)
- `PRAGMA locking_mode = EXCLUSIVE`
- When writable: `PRAGMA journal_mode = DELETE`, `PRAGMA synchronous = FULL` and `PRAGMA journal_size_limit = 4194304`
- The VFS reports `SQLITE_IOCAP_SAFE_APPEND` (see §4.2)

Logical SQLite page `L` maps to physical arena page `P` through `superblock.toc_map` in order (a binary search over the running page counts). `xFileSize` reports `sum(page_count) * 4096` (mapped capacity); SQLite uses its own in-header page count to ignore spare mapped pages.

**Growing the map:** When SQLite writes past the mapped capacity, `nvlhd` takes `max(pages needed, 256, capacity / 8)` pages at the arena end and zeroes them so they read as blank. If they directly follow the last `toc_map` entry, it extends that entry; otherwise it appends a new one. It then commits the new map to the inactive superblock slot before the write proceeds. If all 128 entries are in use, the write fails with `SQLITE_FULL`.

**Locks and temporary files:** The VFS's `xLock` is a no-op because the container file is locked as a whole when it opens; `locking_mode = EXCLUSIVE` tells SQLite it may keep its locks for the connection's life. The VFS refuses temporary files, which is why the connection runs with `temp_store = MEMORY`.

### 4.2 Sidecar Rollback Journal (`<container>-journal`)

Exists while a writable container is open. With exclusive locking, SQLite keeps the file between transactions and ends each one by zeroing the rollback journal's header (and syncing it) instead of deleting the file. A clean close deletes it. After a crash, the next open replays it if its header is still valid.

| Physical Page | Contents |
| --- | --- |
| Page `0` | **Plaintext header** (44 bytes, zero-padded to 4,096):<br>`0..8`: magic `"NVLHDJ\0\x02"`<br>`8..24`: `container_uuid` (`[u8; 16]`)<br>`24..40`: random `journal_id` (`[u8; 16]`, used as `file_id` in AAD)<br>`40..44`: `crc32c` over `0..40` |
| Pages `1`, `2` | **Commit records** (two slots), each: `seq: u64 LE` at `0..8`, `len: u64 LE` (journal length in bytes) at `8..16`, `seal: [u8; 32]` at `16..48`, then the journal's partial last chunk (`len % 4000` bytes), zero-padded |
| Page `k + 3` | **Data chunk `k`:** bytes `[k*4000 .. (k+1)*4000]` of the SQLite rollback journal (the rest of the payload zeroed), present for every full chunk |

Every page after page 0 is sealed with `domain = 1`, `page_number` = its physical page number and `file_id = journal_id`. A record's `seal` is SHA-256 over the 16-byte GCM tags of data chunks `0 .. len / 4000`, in order.

**Loading:** if the header fails validation or `container_uuid` does not match, the journal is empty (0 bytes), which SQLite treats as a cold journal. Otherwise the journal is the newest record (highest `seq`) that authenticates and whose full chunks all authenticate and match its `seal`; the journal's bytes are those chunks followed by the record's partial chunk. If no record qualifies, the journal is empty, and the next write starts over under a new `journal_id`.

**Writing:** writes stay in memory until SQLite syncs (or closes) the journal. A flush writes the full chunks that changed, then a record for the whole journal into the slot the last sync did not make durable, with `seq` one higher. The record that slot replaces is never the durable one, and the chunks the durable record covers are never rewritten while the journal is live: SQLite only appends to a live journal, and the partial chunk it appends to lives in the record. So a crash during a flush leaves the last synced journal or the new one, never a mix, even if a page write is torn.

This is why the VFS can report `SQLITE_IOCAP_SAFE_APPEND`: an append torn by a crash never shows up, so SQLite takes the record count from the journal's size and syncs the journal once before writing index pages, instead of twice.

--- | --- |
| Page `0` | **Plaintext header** (44 bytes, zero-padded to 4,096):<br>`0..8`: magic `"NVLHDJ\0\x01"`<br>`8..24`: `container_uuid` (`[u8; 16]`)<br>`24..40`: random `journal_id` (`[u8; 16]`, used as `file_id` in AAD)<br>`40..44`: `crc32c` over `0..40` |
| Page `1` | **Encrypted logical length:** `logical_len: u64 LE` at bytes `0..8` (rest zeroed), sealed with `domain = 1`, `page_number = 0`, `file_id = journal_id` |
| Page `k + 2` | **Encrypted data chunk `k`:** bytes `[k*4064 .. (k+1)*4064]` of the SQLite rollback journal, sealed with `domain = 1`, `page_number = k + 1`, `file_id = journal_id` |

If the header fails validation, `container_uuid` does not match, or page 1 fails authentication, the journal is treated as empty (0 bytes), which SQLite treats as a cold journal. A data chunk that fails authentication reads as zeros; SQLite's own journal header and record checksums then reject the damaged part.

This is why the VFS can report `SQLITE_IOCAP_SAFE_APPEND`: a journal that grew but was torn by a crash never shows garbage, only zeros where playback stops. SQLite then takes the record count from the journal's size and syncs the journal once before writing index pages, instead of twice.

---

## 5. Internal Index Schema (`PRAGMA user_version = 2`)

Tables with the `nvlhd_` prefix (matched case-insensitively) are owned by `nvlhd` and protected from application writes by a SQLite authorizer callback.

Rows refer to each other by integer keys (`oid`, `sid`, `tid`, `cid`). The text `id`s applications use appear once, in their table's unique index. Integer keys keep every index small, and rows created together sit together in each B-tree, so a transaction rewrites few index pages.

`text_norm` holds the trimmed, lowercased tag text (`nvlhd::normalize`). Tags are unique per `(namespace, text_norm)`; collection titles are not unique. `nvlhd_settings` holds `nvlhd`'s own settings (none in this version).

A unique index treats NULLs as distinct, so `nvlhd_idx_object_tags` alone would accept a link without a qualifier twice; the partial index `nvlhd_idx_object_tags_plain` makes those unique too.

Each stream row carries two hashes:
- `digest`: SHA-256 of the stored (encoded) bytes, computed when the stream is written. Applications can compare content with it; `check(deep)` verifies it.
- `seal`: SHA-256 over the 16-byte GCM tags of the stream's pages, in logical page order. A tag authenticates its page's bytes, page number, epoch and container, so the seal pins the exact pages the stream's last write produced. Full reads verify it, which catches an older but valid page put back in place, while hashing 16 bytes per page instead of 4,064. Moving a stream (compaction) reseals its pages and so rewrites `seal`; `digest` does not change.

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
    codec      INTEGER NOT NULL,
    plain_size INTEGER NOT NULL,
    value      BLOB NOT NULL,
    PRIMARY KEY (oid, name)
);

CREATE TABLE nvlhd_streams (
    sid         INTEGER PRIMARY KEY,
    oid         INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    placement   INTEGER NOT NULL,
    codec       INTEGER NOT NULL,
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,
    seal        BLOB NOT NULL,
    UNIQUE (oid, name)
);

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
    oid       INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    tid       INTEGER NOT NULL REFERENCES nvlhd_tags(tid) ON DELETE CASCADE,
    qualifier INTEGER NULL
);
CREATE UNIQUE INDEX nvlhd_idx_object_tags ON nvlhd_object_tags(oid, tid, qualifier);
-- A unique index treats NULLs as distinct: this one makes a link without a
-- qualifier unique as well.
CREATE UNIQUE INDEX nvlhd_idx_object_tags_plain
    ON nvlhd_object_tags(oid, tid) WHERE qualifier IS NULL;
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tid, oid);
```

---

## 6. Threat Model & Security Properties

### What an attacker with a copy of a password-protected `.nvlhd` file **can** see
- Format signature, version, and feature flags (including `INCOMPLETE`)
- Lock mode (`Password`) and Argon2id KDF parameters + salt
- `container_uuid`, which is stable across copies and links copies of the same container
- `generation` and `key_epoch`: roughly how many superblock updates and writable opens the container has had
- `clean`: whether the last writer closed cleanly
- Total file size
- Approximate index capacity (from `toc_map`, which grows by at least 256 pages / 1 MiB or 12.5% of current capacity, whichever is larger)
- The plaintext `epoch` in each page trailer: which writable session last wrote each page, and which index pages were never written (all-zero trailer)
- While the container is open for writing, the existence and size of `<container>-journal` (its size follows the largest recent transaction, up to 4 MiB once trimmed)

### What an attacker **cannot** see or forge without the password
- Object IDs, counts, kinds, timestamps, or individual payload sizes
- Collection titles, tag names, memberships, metadata blobs, or stream contents
- Any custom application tables or settings
- Modifications to the superblock (`toc_map`, `key_slot`, `clean`, feature flags), which are caught by `auth` HMAC-SHA256
- Modifications, truncation, or swapping of any arena or journal page, which are caught by the AES-256-GCM tag and 45-byte AAD

### Open-mode containers (`KeySlot::Open`)
The `vault_key` is stored unwrapped in the superblock, so anyone with a copy of the file can read everything: object IDs, metadata, tags, collections, application tables and stream contents.

Pages are still AES-256-GCM encrypted and the superblock is still covered by `auth`. This keeps one code path for both modes and catches accidental corruption (torn writes, bit rot, misplaced pages). Because the key travels with the file, these checks do **not** stop deliberate tampering: an attacker can re-encrypt pages and recompute `auth`. Use a password if you need confidentiality or protection against tampering.

### Password changes do not rotate the vault key
`Container::set_key` re-wraps the same `vault_key`; no page is re-encrypted. An older copy of the file still opens with the old password, and anyone who learned the `vault_key` (or an open-mode copy of the file) can still decrypt every page of the current file.

### Explicit Non-Goals (Format v1)
- **Rollback protection:** An attacker with write access to storage can replace the entire file with an older valid snapshot, or replace a single page with an older valid version of that same page. Full stream reads verify the stream's seal (§5), catching mixed old/new pages within a stream; range reads and `open_stream` do not. Whole-container rollback protection (e.g. a Merkle root in the superblock) is not part of format v1.
- **Vault-key rotation:** There is no operation that re-encrypts the container under a new `vault_key`.
