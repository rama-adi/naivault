# NVLHD Superblock Extensions (Design Note)

This document specifies how NVLHD can extend pre-unlock container metadata beyond the 4 KiB core superblock without breaking format v1 compatibility, atomic A/B commits, or single-RTT network reads.

> **Status:** Reserved design for future use. Format v1 currently uses `3,784` of `4,096` bytes in each superblock slot (`312` spare bytes) plus `pages 2..15` (`56 KiB` reserved) and `required_features` / `compat_features`, so this extension mechanism can be activated later without changing `FORMAT_VERSION`.

---

## 1. When to Use Superblock Extensions vs. SQLite

Once a container is unlocked, it already provides a full encrypted SQLite database (application settings in `nvlhd_app_settings` and arbitrary application tables).

Only put data in a superblock extension when it **must be read before unlocking `vault_key`** (or before opening SQLite):
- More than `16` LUKS-style key slots (e.g., team/enterprise vaults with dozens or hundreds of wrapped keys).
- Key-wrapping metadata larger than `48` bytes per slot (e.g., post-quantum ML-KEM-768 ciphertexts at ~1 KiB, X.509 certificates, or multi-party/Shamir share descriptors).
- Optional pre-unlock plaintext display metadata (e.g., a vault display title or small icon shown before prompting for credentials).
- Container-level integrity metadata (e.g., a future whole-container Merkle root).

Anything that does not need to be readable before unlock belongs in the encrypted SQLite index.

---

## 2. Why a Contiguous Extent + Hash (Not a Linked List)

A linked list of arena pages (`SB -> P1 -> P2 -> P3`) creates avoidable problems below the SQLite layer:
- **Broken A/B atomicity:** Updating `P2` forces copy-on-write of `P2`, then `P1`, then the superblock, plus garbage collection of old nodes before SQLite is open.
- **Network RTT amplification:** Walking `k` linked pages takes `k` sequential round trips on SMB/NFS/NAS mounts.
- **Replay exposure:** Each link would need its own cryptographic hash pointer to stop old pages from being spliced back in.

Instead, NVLHD uses the same primitive already proven by `wal_extent` and `toc_map`: **one contiguous arena extent referenced by the superblock alongside its content hash**.

---

## 3. Superblock Pointer & Feature Bit

A future revision activates extensions using a single feature bit in `required_features` (or `compat_features` when all contained TLVs are optional):

- `FEATURE_SB_EXT = 1 << 1` (`0x2`)

When `FEATURE_SB_EXT` is set, a 48-byte descriptor inside the superblock's spare space (covered by both `auth` HMAC-SHA256 and `crc32c`) locates and authenticates the extension extent:

| Field | Type | Size | Meaning |
| --- | --- | ---: | --- |
| `ext_start` | `u64 LE` | 8 | First physical arena page (`>= 16`); `0` when unused |
| `ext_pages` | `u32 LE` | 4 | Contiguous 4 KiB pages allocated (`>= ceil(ext_len / 4096)`) |
| `ext_len` | `u32 LE` | 4 | Exact byte length of the TLV stream |
| `ext_hash` | `[u8; 32]` | 32 | BLAKE3-256 digest of the `ext_len` TLV bytes |

Reading the extension during `peek()` or `open()` takes **one contiguous `pread`** (1 network RTT regardless of size) and verifies `blake3(bytes[..ext_len]) == ext_hash` before parsing any record. Because `ext_hash` lives inside the HMAC-authenticated superblock, swapping in an older extension extent fails verification immediately.

**Parser safety cap:** While `ext_len` is a `u32` on disk, readers should enforce a soft maximum (recommended: **16 MiB**, `4,096` pages) before allocating to protect `peek()`/`open()` against OOM from crafted files. Even 16 MiB comfortably holds >100,000 overflow key slots or >13,000 post-quantum key-wrap slots.

---

## 4. TLV Record Format & Reverse-DNS Naming

The `ext_len` bytes hold back-to-back TLV records padded to 4-byte boundaries:

```text
+-------------+-------------+--------------+------------------+
| flags (u16) | name_len(u8)| reserved (u8)| payload_len (u32)|  8 bytes
+-------------+-------------+--------------+------------------+
| name (name_len bytes, UTF-8, 1..=255)                       |
| payload (payload_len bytes)                                 |
| zero padding to 4-byte alignment (0..=3 bytes)              |
+-------------------------------------------------------------+
```

- `name_len`: `1..=255` (`0` is rejected as corrupt). Using `u8` matches DNS's 253-character limit and enforces the bound directly in the wire type.
- `name`: valid UTF-8 ASCII identifier (lowercase letters, digits, `.`, `-`, `_`).

### 4.1 Namespace Convention

| Prefix | Owner | Example |
| --- | --- | --- |
| `nvlhd.*` | Core `nvlhd` | `nvlhd.keyslots.overflow.v1`, `nvlhd.merkle.v1` |
| Reverse-DNS (`<tld>.<org>.*`) | Applications & third-party libraries | `com.naivault.ext.display_meta`, `io.backup.sync_cursor` |

Reverse-DNS names avoid collisions without a central registry—even when multiple third-party plugins extend the same application's container—and produce readable diagnostics (`unsupported required extension: com.example.pq_kem.v1`). Because extensions live once per container (0 bytes when unused; typically a few hundred bytes total when used), string names add no meaningful size overhead.

### 4.2 Criticality Flag (`flags`)

- Bit 0 (`FLAG_REQUIRED = 0x0001`): whether understanding this extension `name` is mandatory to open the container.
- Bits `1..15`: reserved (`0`).

Reader rule when encountering an unknown `name`:
- **`flags & FLAG_REQUIRED == 0` (optional / advisory):** validate `offset + 8 + name_len + payload_len + pad <= ext_len`, skip the record, and continue.
- **`flags & FLAG_REQUIRED != 0` (critical):** refuse to open with `Error::Unsupported` naming the unrecognized extension.

This keeps per-extension forward compatibility self-contained inside the TLV stream without consuming a new superblock `required_features` bit for every extension type.

---

## 5. Atomic Updates, Recovery & Compaction

Updating the extension extent uses the same two-phase crash-safe flip as `compact_index`:

1. **Claim:** Allocate a fresh contiguous range `E_new` from `nvlhd_free` (or `arena_end`).
2. **Write & sync:** Write the full new TLV blob to `E_new` in one `pwrite`, then `fsync`.
3. **Flip superblock:** Write the inactive superblock slot with `generation + 1` and `(E_new.start, E_new.pages, ext_len, ext_hash)`, then `fsync`.
4. **Reclaim old extent:** Free `E_old` in a normal SQLite transaction.

Crash behavior:
- **Crash before step 3:** The active superblock slot still points to untouched `E_old`; the next writable open's `reconcile` reclaims `E_new`.
- **Torn superblock write in step 3:** CRC32C rejects the partial slot and open falls back to the previous slot (`E_old`).
- **Crash between steps 3 and 4:** The new slot wins with verified `E_new`, and `reconcile` reclaims `E_old`.

Integration with maintenance:
- `recover::used_ranges` and `recover::settle_arena_end` include `ext_start..ext_start + ext_pages` (just like `wal_extent` and `toc_map`), so free-list rebuilds and `check()` treat it as live space.
- `Container::compact` relocates `ext_extent` toward the front of the file using the same 4-step claim → copy/sync → superblock flip → free sequence as `compact_index`.

---

## 6. Future Extension Ideas (Non-Normative)

The ideas below are exploratory examples of what could live in the extension extent. None are finalized or guaranteed to be implemented.

### Core `nvlhd.*` Ideas

- **`nvlhd.keyslots.overflow.v1`:** Overflow LUKS key slots beyond the 16 inline superblock slots for multi-user or multi-device vaults (dozens to thousands of slots), optionally carrying per-slot labels or creation/expiry timestamps.
- **`nvlhd.keyslots.pq.v1`:** Post-quantum & asymmetric key-wrap slots such as hybrid X25519 + ML-KEM-768 ciphertexts (~1.1 KiB each), `age`/SSH public-key recipients, or smartcard/PIV envelopes whose public parameters exceed the inline 48-byte `Custom` metadata budget.
- **`nvlhd.keyslots.threshold.v1`:** M-of-N threshold / Shamir secret-sharing unlock descriptors so any *M* of *N* keys or devices can reconstruct a recovery KEK.
- **`nvlhd.merkle.v1`:** Whole-container Merkle root over live pages (or externally signed generation checkpoints) to detect whole-file or per-page rollback attacks that per-page GCM tags alone cannot catch.
- **`nvlhd.rekey.v1`:** Resumable online vault-key rotation state (old vault key wrapped alongside the new one plus a page progress watermark) so rotating the underlying `vault_key` across a multi-gigabyte container is crash-safe and resumable.
- **`nvlhd.sync_cursor.v1`:** Zero-knowledge sync / backup metadata (authenticated sync cursor, snapshot lineage ID, or changed-page bitmap) readable by a sync daemon or backup agent *without* possessing the decryption key.

### Application-Scoped Reverse-DNS Ideas (e.g., `com.<org>.ext.*`)

- **Pre-unlock vault display metadata (advisory):** A display title, theme color, or small icon shown in a vault switcher before the user unlocks the container.
- **Auth-provider discovery hints (advisory):** WebAuthn relying-party ID, KMS key ARN / region, or hardware-key prompt text needed to locate the right external authenticator before unlock.
- **Public signature / provenance block (advisory):** A detached Ed25519 signature over the superblock header for signed, read-only distributed archives or asset packs.

