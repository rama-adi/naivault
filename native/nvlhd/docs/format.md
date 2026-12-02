# NVLHD Container Format Specification (v1)

**NVLHD** (*NaiVault Hard Disk*) is a single-file encrypted container format (`.nvlhd`) structured as an array of fixed 4 KiB physical pages: two alternating plaintext superblock slots followed by an encrypted arena holding an embedded SQLite index (TOC) and raw object data streams.

All multi-byte integers in binary structures are **little-endian** (`LE`).

---

## 1. Constants & File Layout

| Constant | Value | Meaning |
| --- | --- | --- |
| `MAGIC` | `4E 56 4C 48 44 0D 0A 1A` | `"NVLHD\r\n\x1a"` (CRLF detects text corruption; `\x1a` stops DOS text dumps) |
| `FORMAT_VERSION` | `1` | Container binary format version |
| `TOC_SCHEMA_VERSION` | `1` | Internal `nvlhd_*` SQLite schema version (`PRAGMA user_version`) |
| `PAGE_SIZE` | `4096` bytes | Physical page size |
| `TRAILER_LEN` | `32` bytes | Per-page AES-256-GCM trailer (`12` nonce + `16` tag + `4` epoch) |
| `PAYLOAD_LEN` | `4064` bytes | Plaintext capacity per physical page (`PAGE_SIZE - TRAILER_LEN`) |
| `ARENA_START` | `16` | First encrypted page (byte offset `65536`) |
| `MAX_TOC_EXTENTS` | `128` | Maximum entries in `superblock.toc_map` |
| `SMALL_LIMIT` | `65536` bytes (64 KiB) | Streams strictly smaller than this are placed in small-object segments |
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
| `62` | 2 | `reserved` | `[u8; 2]`, must be `0` |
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
2. For each slot:
   - Check `magic`, `format_version == 1`, `superblock_len == 1736`, and `crc32c(slot[0..1732]) == slot[1732..1736]`.
   - Reject if `toc_count > 128` or any unknown `required_features` bit is set.
3. Choose the valid slot with the highest `generation`. (If neither slot has `magic`, return `NotContainer`; if a slot had `magic` but failed validation, return `Corrupt`.)
4. If `INCOMPLETE` is set and caller did not set `allow_incomplete`, refuse with `Incomplete`.
5. Unlock `vault_key`:
   - If `Open`: read `vault_key` directly (refuse if a password was supplied).
   - If `Password`: derive `KEK = Argon2id(password, salt, memory_cost_kib, time_cost, parallelism, out_len=32)` and AES-256-GCM unwrap `wrapped` (wrong password fails authentication with `Crypto`).
6. Derive `sb_hmac_key` (§3.1) and verify `HMAC-SHA256(sb_hmac_key, slot[0..1700]) == slot[1700..1732]` in constant time.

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
- When writable: `PRAGMA journal_mode = DELETE` and `PRAGMA synchronous = EXTRA`

Logical SQLite page `L` maps to physical arena page `P` by walking `superblock.toc_map` in order. `xFileSize` reports `sum(page_count) * 4096` (mapped capacity); SQLite uses its own in-header page count to ignore spare mapped pages.

### 4.2 Sidecar Rollback Journal (`<container>-journal`)

Exists only during active write transactions (and after a crash until the next open replays it).

| Physical Page | Contents |
| --- | --- |
| Page `0` | **Plaintext header** (44 bytes, zero-padded to 4,096):<br>`0..8`: magic `"NVLHDJ\0\x01"`<br>`8..24`: `container_uuid` (`[u8; 16]`)<br>`24..40`: random `journal_id` (`[u8; 16]`, used as `file_id` in AAD)<br>`40..44`: `crc32c` over `0..40` |
| Page `1` | **Encrypted logical length:** `logical_len: u64 LE` at bytes `0..8` (rest zeroed), sealed with `domain = 1`, `page_number = 0`, `file_id = journal_id` |
| Page `k + 2` | **Encrypted data chunk `k`:** bytes `[k*4064 .. (k+1)*4064]` of the SQLite rollback journal, sealed with `domain = 1`, `page_number = k + 1`, `file_id = journal_id` |

If the header fails validation, `container_uuid` does not match, or page 1 fails authentication, the journal is treated as empty (0 bytes), which SQLite treats as a cold journal.

---

## 5. Internal Index Schema (`PRAGMA user_version = 1`)

Tables with the `nvlhd_` prefix are owned by `nvlhd` and protected from application writes by a SQLite authorizer callback.

```sql
CREATE TABLE nvlhd_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE nvlhd_app_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);

CREATE TABLE nvlhd_objects (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_objects_created ON nvlhd_objects(created_at DESC, id DESC);

CREATE TABLE nvlhd_meta (
    object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    name      TEXT NOT NULL,
    codec     INTEGER NOT NULL,
    value     BLOB NOT NULL,       -- u64 plain_size (LE) || encoded bytes
    PRIMARY KEY (object_id, name)
);

CREATE TABLE nvlhd_streams (
    object_id   TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    placement   INTEGER NOT NULL,  -- 0 = extents, 1 = small-object segment
    codec       INTEGER NOT NULL,  -- 0 = none, 1 = zstd (lvl 3), 2 = zstd-max (lvl 19)
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,     -- 32-byte SHA-256 of stored bytes
    PRIMARY KEY (object_id, name)
);

CREATE TABLE nvlhd_extents (
    object_id    TEXT NOT NULL,
    stream       TEXT NOT NULL,
    logical_page INTEGER NOT NULL,
    start_page   INTEGER NOT NULL,
    page_count   INTEGER NOT NULL CHECK (page_count > 0),
    PRIMARY KEY (object_id, stream, logical_page),
    FOREIGN KEY (object_id, stream) REFERENCES nvlhd_streams(object_id, name) ON DELETE CASCADE
);
CREATE INDEX nvlhd_idx_extents_start ON nvlhd_extents(start_page);

CREATE TABLE nvlhd_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE INDEX nvlhd_idx_free_len ON nvlhd_free(page_count, start_page);

CREATE TABLE nvlhd_small_segments (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE TABLE nvlhd_small_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);

CREATE TABLE nvlhd_collections (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    title_norm TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_collections_title ON nvlhd_collections(title_norm);

CREATE TABLE nvlhd_collection_objects (
    collection_id TEXT NOT NULL REFERENCES nvlhd_collections(id) ON DELETE CASCADE,
    object_id     TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (collection_id, object_id)
);
CREATE INDEX nvlhd_idx_collection_objects_obj
    ON nvlhd_collection_objects(object_id, collection_id);

CREATE TABLE nvlhd_tags (
    rowid      INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    namespace  TEXT NOT NULL,
    text       TEXT NOT NULL,
    text_norm  TEXT NOT NULL,
    parent_id  TEXT NULL REFERENCES nvlhd_tags(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (namespace, text_norm)
);

CREATE TABLE nvlhd_object_tags (
    object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    tag_id    TEXT NOT NULL REFERENCES nvlhd_tags(id) ON DELETE CASCADE,
    qualifier INTEGER NULL,
    PRIMARY KEY (object_id, tag_id, qualifier)
);
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tag_id, object_id);
```

---

## 6. Threat Model & Security Properties

### What an attacker with a copy of a password-protected `.nvlhd` file **can** see
- Format signature, version, and feature flags
- Lock mode (`Password`) and Argon2id KDF parameters + salt
- Total file size
- Approximate index capacity (from `toc_map`, which grows geometrically in ≥ 1 MiB steps)
- While a write transaction is actively running, the existence and approximate size of `<container>-journal`

### What an attacker **cannot** see or forge without the password
- Object IDs, counts, kinds, timestamps, or individual payload sizes
- Collection titles, tag names, memberships, metadata blobs, or stream contents
- Any custom application tables or settings
- Modifications to the superblock (`toc_map`, `key_slot`, `clean`, feature flags), which are caught by `auth` HMAC-SHA256
- Modifications, truncation, or swapping of any arena or journal page, which are caught by the AES-256-GCM tag and 45-byte AAD

### Explicit Non-Goals (Format v1)
- **Rollback protection:** An attacker with write access to storage can replace the entire file with an older valid snapshot, or replace a single page with an older valid version of that same page. Full stream reads verify the SHA-256 stream digest (catching mixed old/new pages within a stream), but whole-container rollback protection (e.g. a Merkle root in the superblock) is not part of format v1.
- **Open mode (`KeySlot::Open`):** Pages are still AES-256-GCM encrypted and integrity-checked, but the `vault_key` is stored unwrapped in the superblock, providing integrity and format uniformity without confidentiality.
