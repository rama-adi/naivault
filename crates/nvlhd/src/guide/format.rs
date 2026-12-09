//! The NVLHD on-disk format, version 1, and the threat model: enough to
//! write a reader for a `.nvlhd` file, or to review what its encryption
//! protects.
//!
//! A container is one file of 4 KiB pages. Two plaintext superblock slots
//! come first, then their key slot metadata areas, then the encrypted
//! arena. The arena holds an embedded SQLite index and the stream data,
//! and every arena page is sealed on its own with AES-256-GCM.
//!
//! All multi-byte integers are little-endian. Byte ranges are written
//! `start..end`, with `end` excluded.
//!
//! The private modules that implement the format (`format`, `crypto` and
//! `index`) document their internals in more detail:
//! `cargo doc -p nvlhd --no-deps --document-private-items --open`.
//!
//! # Constants
//!
//! | Constant | Value | Meaning |
//! | --- | --- | --- |
//! | [`MAGIC`](crate::advanced::MAGIC) | `4E 56 4C 48 44 0D 0A 1A` | `"NVLHD\r\n\x1a"`, the first 8 bytes of each superblock slot. The CRLF catches text-mode conversion. |
//! | `FORMAT_VERSION` | `1` | The superblock's `format_version`. Readers must refuse any other value. |
//! | `TOC_SCHEMA_VERSION` | `2` | The index's `PRAGMA user_version`. Readers must refuse any other value. |
//! | [`PAGE_SIZE`](crate::advanced::PAGE_SIZE) | `4096` | Bytes per physical page. Page `P` is at byte offset `P * 4096`. |
//! | `TRAILER_LEN` | `32` | Per-page trailer: nonce (12), GCM tag (16), epoch (4). |
//! | [`PAYLOAD_LEN`](crate::advanced::PAYLOAD_LEN) | `4064` | Plaintext bytes per page. |
//! | `ARENA_START` | `16` | The first arena page (byte offset 65,536). |
//! | [`MAX_KEY_SLOTS`](crate::advanced::MAX_KEY_SLOTS) | `16` | Key slots per superblock. |
//! | `MAX_TOC_EXTENTS` | `128` | Entries in the index extent map, `toc_map`. |
//! | `META_AREA_PAGES` | `7` | Pages in each superblock slot's key slot metadata area ([`MAX_META_AREA_LEN`](crate::advanced::MAX_META_AREA_LEN), 28,672 bytes). |
//! | [`MAX_CUSTOM_META_LEN`](crate::advanced::MAX_CUSTOM_META_LEN) | `4096` | Public metadata bytes one custom key slot may keep. |
//! | [`SALT_LEN`](crate::advanced::SALT_LEN) | `16` | Bytes in a password slot's salt. |
//! | [`SMALL_LIMIT`](crate::advanced::SMALL_LIMIT) | `65536` | A non-empty stream whose stored size is below this goes into a small-object segment. |
//! | [`SEGMENT_PAGES`](crate::advanced::SEGMENT_PAGES) | `256` | Pages per small-object segment (1 MiB). |
//!
//! # File layout
//!
//! ```text
//! page 0        superblock slot A (plaintext: 3820 bytes, then zeros)
//! page 1        superblock slot B
//! pages 2..=8   key slot metadata area of slot A (plaintext)
//! pages 9..=15  key slot metadata area of slot B (plaintext)
//! pages 16..    encrypted arena, in any order:
//!                 index extents, stream extents, small-object segments,
//!                 the embedded write-ahead log (if any), free pages
//! ```
//!
//! # Superblock
//!
//! The current superblock is whichever of slots A and B decodes and has the
//! higher `generation`. Each slot has its own key slot metadata area.
//!
//! A writer never overwrites the current slot. Each update encodes the
//! other slot with `generation + 1`, writes that slot's metadata area (if
//! it is not empty), writes the whole 4096-byte superblock page, and then
//! syncs. The page stores the area's length and SHA-256, so if a crash
//! tears either write, the slot fails to decode and readers fall back to
//! the previous generation.
//!
//! The superblock is written:
//!
//! - when a container is opened for writing (`key_epoch + 1`, `clean = 0`);
//! - on a clean close (`clean = 1`, no log extent);
//! - when the index extent map grows or an index extent moves;
//! - when the embedded log extent is created or grows;
//! - when key slots or the `INCOMPLETE` flag change.
//!
//! Commits never write it: they go through the index's write-ahead log, so
//! the superblock can't disagree with a committed transaction.
//!
//! ## Layout
//!
//! A slot uses 3,820 bytes of its page:
//!
//! | Offset | Size | Field | Meaning |
//! | ---: | ---: | --- | --- |
//! | 0 | 8 | `magic` | `"NVLHD\r\n\x1a"` |
//! | 8 | 4 | `format_version` | `u32`, `1` |
//! | 12 | 4 | `superblock_len` | `u32`, `3820`: the bytes covered, `crc32c` included |
//! | 16 | 8 | `required_features` | `u64` bit set. Readers must refuse a set bit they don't know. Bit 0 (`0x1`) is `INCOMPLETE`. |
//! | 24 | 8 | `compat_features` | `u64` bit set, written as 0. Readers ignore unknown bits. |
//! | 32 | 16 | `container_uuid` | Random UUID v4 from creation, bound into every page's AAD |
//! | 48 | 16 | `app_id` | The [`AppId`]: UTF-8, NUL-padded. All zero is [`AppId::GENERIC`]. |
//! | 64 | 8 | `generation` | `u64`, starts at 1, plus 1 per superblock write |
//! | 72 | 4 | `key_epoch` | `u32`, starts at 1, plus 1 per writable open |
//! | 76 | 1 | `clean` | 0 while open for writing, 1 after a clean close |
//! | 77 | 1 | `key_mode` | 0 open (unprotected), 1 locked |
//! | 78 | 1 | `key_slot_count` | 1 when open; 1 to 16 when locked |
//! | 79 | 1 | `reserved` | 0 |
//! | 80 | 4 | `next_slot_id` | `u32`, the id the next key slot gets (starts at 1) |
//! | 84 | 4 | `wal_pages` | `u32`, pages in the embedded log extent (0 if none) |
//! | 88 | 8 | `wal_start` | `u64`, first page of the embedded log extent (0 if none) |
//! | 96 | 2112 | `key_slots` | 16 key slots of 132 bytes, [below](#key-slots). Entries from `key_slot_count` on are zero. |
//! | 2208 | 4 | `toc_count` | `u32`, entries in use in `toc_map` (0 to 128) |
//! | 2212 | 1536 | `toc_map` | 128 entries of 12 bytes: `start_page` (`u64`), `page_count` (`u32`). Entries from `toc_count` on are zero. |
//! | 3748 | 4 | `meta_len` | `u32`, bytes in use of this slot's metadata area (0 to 28,672) |
//! | 3752 | 32 | `meta_hash` | SHA-256 of those bytes (of the empty string when `meta_len` is 0) |
//! | 3784 | 32 | `auth` | HMAC-SHA256 under `sb_hmac_key` of bytes 0..3784 |
//! | 3816 | 4 | `crc32c` | CRC-32C (Castagnoli, polynomial `0x82F63B78`) of bytes 0..3816 |
//!
//! `auth` covers the metadata area through `meta_hash`. Bytes 3820..4096
//! are zero, neither `auth` nor `crc32c` covers them, and readers ignore
//! them. The [`extensions`](super::extensions) design note proposes a use
//! for them.
//!
//! `toc_map` lists the index's extents in logical order. Logical index page
//! `L` is in the entry whose running page count first exceeds `L`, at
//! `start_page + (L - pages in the entries before it)`.
//!
//! ## Key slots
//!
//! Each key slot is 132 bytes:
//!
//! | Offset | Size | Field | Meaning |
//! | ---: | ---: | --- | --- |
//! | 0 | 4 | `slot_id` | `u32`, non-zero, unique in the container |
//! | 4 | 1 | `kind` | 0 open, 1 password, 2 raw key, 3 custom |
//! | 5 | 1 | `reserved` | 0 |
//! | 6 | 2 | `meta_len` | `u16`. Custom slots: the bytes of the metadata area this slot owns (0 to 4096). Other kinds: 0. |
//! | 8 | 60 | `wrapped` | The vault key, as described below |
//! | 68 | 64 | `params` | By kind, as described below |
//!
//! In an open slot, `wrapped` is the vault key itself (32 bytes) followed
//! by 28 zero bytes, and `params` is zero. Anyone with the file has the
//! key.
//!
//! In the locked kinds, `wrapped` is `nonce (12) || ciphertext (32) ||
//! tag (16)`: the vault key sealed with AES-256-GCM under the slot's
//! key-encryption key (KEK), with empty AAD. Where the KEK comes from
//! depends on the kind.
//!
//! A password slot's `params` name its KDF and hold that KDF's inputs:
//!
//! | Offset in `params` | Size | Field | Meaning |
//! | ---: | ---: | --- | --- |
//! | 0 | 16 | `algorithm` | The [`KdfName`]: UTF-8, NUL-padded. `"argon2id"` is built in. |
//! | 16 | 16 | `salt` | Random per slot |
//! | 32 | 4 | `memory_cost_kib` | `u32` |
//! | 36 | 4 | `time_cost` | `u32` |
//! | 40 | 4 | `parallelism` | `u32` |
//! | 44 | 20 | `reserved` | 0 |
//!
//! The KEK is `KDF(password, salt, costs)`, computed by the [`PasswordKdf`]
//! registered under `algorithm`. The costs are stored as given, and each
//! algorithm says what they mean. For `"argon2id"` the KEK is Argon2id
//! version 0x13 with `m = memory_cost_kib`, `t = time_cost`,
//! `p = parallelism` and a 32-byte output. A name with no registered
//! `PasswordKdf` still decodes. Only unlocking that slot with a password
//! fails, with [`Error::KdfUnavailable`].
//!
//! A raw key slot's `params` are a 16-byte [`SlotTag`] (UTF-8, NUL-padded)
//! and 48 zero bytes. The tag says where the key comes from;
//! `"nvlhd-recovery"` ([`SlotTag::RECOVERY`]) marks a recovery key. The
//! KEK is the caller's 32-byte key.
//!
//! A custom slot's `params` have the same layout, with the tag naming the
//! [`Unlocker`] that handles the slot. The slot's public metadata is its
//! `meta_len` bytes of the metadata area. The area is the custom slots'
//! metadata concatenated in slot order, so a slot's bytes start where the
//! previous custom slot's end. The KEK comes from the `Unlocker`.
//!
//! Open and locked slots never mix: an open container has exactly one
//! slot, of kind 0. A locked container has 1 to 16 slots, and removing the
//! last one is refused. A new slot gets `next_slot_id`, or one more than
//! the highest id in use if that is larger.
//!
//! ## Choosing and verifying a slot
//!
//! Decoding a slot rejects it with:
//!
//! - [`Error::NotContainer`] if `magic` differs;
//! - [`Error::Unsupported`] if `format_version` is not 1,
//!   `required_features` has an unknown bit, `key_mode` is not 0 or 1, or a
//!   locked slot's `kind` is unknown;
//! - [`Error::Corrupt`] if `superblock_len` is not 3820, `crc32c` doesn't
//!   match, `meta_len` is over 28,672, `meta_hash` doesn't match, the custom
//!   slots' `meta_len`s don't add up to `meta_len`, an open container
//!   doesn't have exactly one open slot, a locked container has 0 or more
//!   than 16 slots, a slot id is 0, or `toc_count` is over 128.
//!
//! An open then:
//!
//! 1. Decodes pages 0 and 1 and takes the slot with the higher
//!    `generation`, or slot A if they are equal. If neither decodes, it
//!    fails with [`Error::NotContainer`] when both lack the magic, and
//!    otherwise with the error of the slot that has it.
//! 2. Refuses an `app_id` other than the one the caller set with
//!    [`Options::app_id`] ([`Error::AppIdMismatch`]). Then it refuses a set
//!    `INCOMPLETE` bit unless the caller set [`Options::incomplete`]
//!    ([`Error::Incomplete`]). No KDF has run yet.
//! 3. Unlocks the vault key. It tries each credential in the order given
//!    against every slot it fits: a password against password slots, a raw
//!    key against raw key slots with the same tag, an `Unlocker` against
//!    custom slots with the same tag. It skips a password slot whose KDF
//!    isn't registered, or whose costs are over the ceiling for its
//!    algorithm ([`KdfParams::DEFAULT_MAX`] for Argon2id, or
//!    [`Options::max_kdf`]). If [`Options::slot`] names a slot that doesn't
//!    exist, the open fails with [`Error::NotFound`]`(`[`Entity::KeySlot`]`)`.
//!    If no slot fits, it fails with [`Error::NoMatchingSlot`]. If every
//!    slot that fits fails, it returns the most telling error: an
//!    [`Error::Unlocker`] or [`Error::Kdf`] first, then
//!    [`Error::KdfUnavailable`], then [`Error::KdfTooExpensive`], else
//!    [`Error::WrongKey`].
//! 4. Derives `sb_hmac_key` and compares `HMAC-SHA256(sb_hmac_key, bytes
//!    0..3784)` with `auth` in constant time. A mismatch is
//!    [`Error::Corrupt`], with no fallback to the other slot.
//! 5. Takes the storage lock. A writable open then writes the next slot
//!    with `key_epoch + 1` and `clean = 0` before it writes any arena page.
//!
//! The header is plaintext, so you can read it without a credential
//! ([`Container::peek`]) or by hand:
//!
//! ```rust
//! use nvlhd::advanced::{MAGIC, PAGE_SIZE};
//! use nvlhd::prelude::*;
//!
//! # let dir = tempfile::tempdir()?;
//! # let path = dir.path().join("photos.nvlhd");
//! Container::options()
//!     .password("correct horse battery staple")
//! #   .kdf(nvlhd::KdfParams::INSECURE_FAST)
//!     .create(&path)?
//!     .close()?;
//!
//! let file = std::fs::read(&path)?;
//! let u32_at = |page: &[u8], at: usize| u32::from_le_bytes(page[at..at + 4].try_into().unwrap());
//! let u64_at = |page: &[u8], at: usize| u64::from_le_bytes(page[at..at + 8].try_into().unwrap());
//!
//! // The current slot: the one with the magic and the higher generation.
//! let current = file[..2 * PAGE_SIZE]
//!     .chunks(PAGE_SIZE)
//!     .filter(|page| page[..8] == MAGIC)
//!     .max_by_key(|page| u64_at(page, 64))
//!     .expect("a container has a superblock");
//! assert_eq!(u32_at(current, 8), 1); // format_version
//! assert_eq!(u32_at(current, 12), 3820); // superblock_len
//! assert_eq!(current[76], 1); // clean: closed above
//! assert_eq!((current[77], current[78]), (1, 1)); // locked, one key slot
//! let slot = &current[96..96 + 132];
//! assert_eq!(slot[4], 1); // a password slot
//! assert_eq!(&slot[68..76], b"argon2id"); // its KDF name
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Key derivation and page encryption
//!
//! ## Key hierarchy
//!
//! ```text
//! credential --KDF, Unlocker, or the key as given--> KEK (32 bytes)
//! KEK --AES-256-GCM open of the slot's `wrapped`--> vault_key (32 bytes)
//!
//! vault_key --HKDF-SHA256, info "nvlhd-page-v1" || epoch (u32 LE)--> page_key[epoch]
//! vault_key --HKDF-SHA256, info "nvlhd-superblock"-----------------> sb_hmac_key
//! vault_key --HKDF-SHA256, info "nvlhd-app-key:" || context--------> derive_key(context)
//! ```
//!
//! Every HKDF is RFC 5869 HKDF-SHA256 with no salt and a 32-byte output.
//! The last line is [`ReadOps::derive_key`], for keys of the application's
//! own. An `Unlocker` often makes its KEK with [`Kek::derive`], which is
//! HKDF-SHA256 of the authenticator's secret with the context as `info`.
//!
//! The vault key is random at creation. Key slots wrap it, and adding,
//! replacing or removing a slot rewraps the same key. It changes only in a
//! rekeyed copy ([`Container::rekey`], [`Backup::rekey`]), which also gets
//! a new `container_uuid` and starts again at `key_epoch` 1.
//!
//! ## Encrypted page format
//!
//! Every arena page (page 16 on) and every sidecar page after the sidecar
//! header has this layout:
//!
//! ```text
//! 0                      4064         4076       4092             4096
//! | ciphertext (4064)    | nonce (12) | tag (16) | epoch (u32 LE) |
//! ```
//!
//! The AAD is 45 bytes:
//!
//! | Offset | Size | Field | Value |
//! | ---: | ---: | --- | --- |
//! | 0 | 16 | `container_uuid` | From the superblock |
//! | 16 | 1 | `domain` | 0 for the arena, 1 for a sidecar (the log or the journal) |
//! | 17 | 8 | `page_number` | `u64`. Arena: the physical page in the container. Sidecar: the page's index in the sidecar, counted from the start of the extent for an embedded log. |
//! | 25 | 4 | `epoch` | `u32`, equal to the trailer's `epoch` |
//! | 29 | 16 | `file_id` | All zero in the arena; the sidecar's `sidecar_id` |
//!
//! To seal a page:
//!
//! 1. Generate 12 random bytes for the nonce. Every write of a page uses a
//!    new nonce.
//! 2. Let `epoch` be the session's write epoch: the superblock's
//!    `key_epoch` after the writable open incremented it.
//! 3. Encrypt bytes 0..4064 in place with AES-256-GCM under
//!    `page_key[epoch]`, the nonce and the AAD.
//! 4. Write the nonce to 4064..4076, the tag to 4076..4092 and `epoch` to
//!    4092..4096.
//!
//! To open a page, read the nonce, tag and `epoch` from the trailer, derive
//! `page_key[epoch]`, and authenticate and decrypt bytes 0..4064 with the
//! AAD for the page's place. Pages written in earlier sessions open with
//! their own epoch's key. A new key per writable session bounds random
//! nonce collisions per session rather than over the container's lifetime.
//!
//! The AAD binds a page to its container, its position and its epoch, and a
//! sidecar page to one generation of that sidecar. A page moved, copied
//! from another container, or replayed from an older log fails to open.
//!
//! An index page whose 32 trailer bytes are all zero was never written: it
//! reads as 4096 zero bytes. A sealed page has an all-zero tag with
//! negligible probability. Stream pages and sidecar pages are never blank.
//!
//! # Embedded SQLite index
//!
//! The index is an ordinary SQLite database with 4096-byte pages and 32
//! reserved bytes per page, so SQLite's usable 4064 bytes are exactly one
//! sealed page's payload. It lives in arena pages, mapped through the
//! superblock's `toc_map`, and every connection opens it through the
//! `"nvlhd"` VFS.
//!
//! To read logical page `L` (byte offset `L * 4096` of the database file,
//! SQLite page `L + 1`), find its physical page through `toc_map` and open
//! it with domain 0, `page_number` the physical page, and a zero `file_id`.
//! Its 4064 plaintext bytes followed by 32 zero bytes are the SQLite page.
//! A blank page reads as 4096 zero bytes. The database file's length is
//! the mapped capacity, the sum of the `page_count`s, and SQLite's own
//! header page count says how many pages are in use.
//!
//! ## SQLite configuration
//!
//! | Setting | [`Container`] | [`Reader`] |
//! | --- | --- | --- |
//! | `locking_mode` | `NORMAL` | `NORMAL` |
//! | `foreign_keys` | `ON` | default |
//! | `temp_store` | `MEMORY` | `MEMORY` |
//! | `cache_size` | `-16384` (16 MiB) | `-8192` (8 MiB) |
//! | `query_only` | default | `ON` |
//! | `synchronous` | `FULL` when writable (`NORMAL` inside a [`Tx`]) | default |
//! | `wal_autocheckpoint` | 4096 pages when writable | default |
//! | `journal_size_limit` | 4 MiB when writable | default |
//! | `journal_mode` | `WAL` while open for writing, `DELETE` after close | as the file is |
//!
//! Creating a container sets `page_size = 4096` and
//! `SQLITE_FCNTL_RESERVE_BYTES = 32`, runs the schema, sets `user_version`
//! to 2, checks that byte 20 of the database header (the reserve) is 32,
//! and switches to `WAL`.
//!
//! The VFS keeps SQLite's shared memory and locks in memory, so readers in
//! the same process share the log index with no `-shm` file. Other
//! processes can't open the container while it is open for writing,
//! because of the storage lock ([`LockStrategy`] for a [`FileStorage`]). The
//! VFS refuses temporary files. It reports `SQLITE_IOCAP_SAFE_APPEND` and
//! `SQLITE_IOCAP_POWERSAFE_OVERWRITE`, for the reasons given under
//! [sidecar files](#sidecar-files).
//!
//! ## Growing the map
//!
//! Before a write transaction commits, nvlhd makes sure `toc_map` holds the
//! index's new page count. When SQLite writes past the mapped capacity, or
//! a commit will need more, nvlhd takes `max(missing pages, 256,
//! capacity / 8)` pages at the arena end and zeroes them, so they read as
//! blank. If they directly follow the last `toc_map` entry, that entry
//! grows. Otherwise a new entry is appended. The new map is committed to
//! the superblock before any index page is written there. Once all 128
//! entries are in use, growth fails: `SQLITE_FULL` from the write, or
//! [`Error::Unsupported`] at commit.
//!
//! ## Journal modes
//!
//! While a container is open for writing, the index runs in write-ahead log
//! mode. The log is a sidecar ([`WalLocation::Sidecar`]) or an arena extent
//! recorded in `wal_start` and `wal_pages` ([`WalLocation::Embedded`]).
//!
//! Closing checkpoints the log, returns an embedded log extent to the free
//! list and switches the index to `journal_mode = DELETE`. A cleanly closed
//! index is therefore a single-file rollback-mode database: bytes 18 and 19
//! of its header (the file format write and read versions) are 1, where
//! they are 2 in log mode. A [`Backup`] makes the same change in the copy's
//! index page 1, sealed again, so a copy of an open container also opens
//! as a single file.
//!
//! A container with `clean = 0` may have committed transactions that are
//! only in its log. A reader must give SQLite the log's bytes (decoded as
//! below) as the database's `-wal` file, and a rollback journal's bytes as
//! its `-journal` file, so SQLite replays them.
//!
//! ## Sidecar files
//!
//! The write-ahead log and the rollback journal are sidecars. A
//! [`FileStorage`] keeps them next to the container as `<container>-wal`
//! and `<container>-journal`. Another storage keeps them as its
//! [`Part::Wal`] and [`Part::Journal`].
//!
//! - The log exists while the container is open for writing. Commits
//!   append to it. A checkpoint copies the logged pages into the index's
//!   arena pages, syncs the container, and lets SQLite reuse the log from
//!   the start. Checkpoints run automatically at 4096 logged pages, and
//!   before compaction, trimming, a backup and close. Closing deletes the
//!   log. After a crash, the next open replays it.
//! - The journal exists only while the index is out of log mode: while a
//!   container is created, and while close switches the index to `DELETE`,
//!   which rewrites index page 1 alone. Closing deletes it. A storage
//!   without [`Part::Journal`] keeps the journal in memory.
//! - An embedded log uses the same format inside its arena extent, with
//!   page numbers counted from the start of the extent. Unless
//!   [`Options::wal`] says otherwise, the log is embedded when the storage
//!   has no [`Part::Wal`], when the container already has an embedded
//!   log, or with [`IoProfile::Network`].
//!
//! A sidecar is made of 4096-byte pages. Page 0 is the plaintext header,
//! zero-padded:
//!
//! | Offset | Size | Field | Meaning |
//! | ---: | ---: | --- | --- |
//! | 0 | 8 | `magic` | `"NVLHDJ\0\x01"` |
//! | 8 | 16 | `container_uuid` | Must equal the superblock's |
//! | 24 | 16 | `sidecar_id` | Random; the `file_id` in this sidecar's AAD |
//! | 40 | 4 | `crc32c` | CRC-32C of bytes 0..40 |
//!
//! Pages 1 and 2 are two commit records. Each is a sealed page whose
//! plaintext is:
//!
//! | Offset | Size | Field | Meaning |
//! | ---: | ---: | --- | --- |
//! | 0 | 8 | `seq` | `u64`, higher is newer |
//! | 8 | 8 | `len` | `u64`, the file's length in bytes |
//! | 16 | 32 | `seal` | SHA-256 over the 16-byte GCM tags of data chunks `0 .. len / 4000`, in order |
//! | 48 | `len % 4000` | `tail` | The file's partial last chunk; the rest of the page is zero |
//!
//! Page `k + 3` holds data chunk `k`: file bytes `k * 4000 .. (k + 1) *
//! 4000` in plaintext bytes 0..4000, and zeros after. Data chunks exist
//! for every full chunk. A chunk is 4000 bytes rather than 4064 so that a
//! record's head and partial chunk fit in one page.
//!
//! Every page after page 0 is sealed with domain 1, `page_number` its page
//! index in the sidecar, and `file_id = sidecar_id`.
//!
//! To load a sidecar: if the header's magic or CRC is wrong, or its
//! `container_uuid` is not the container's, the file is empty (0 bytes).
//! Otherwise take the newest record (highest `seq`) that authenticates and
//! whose full chunks all authenticate and match its `seal`. The file's
//! bytes are those chunks followed by the record's `tail`. If no record
//! qualifies, the file is empty, and the next write starts over under a
//! new `sidecar_id`.
//!
//! Writes stay in memory until SQLite syncs or closes the file. A flush
//! writes the full chunks that changed, then a record for the whole file,
//! with `seq` one higher, into the record slot the last sync did not make
//! durable. So the last durable record is never overwritten.
//!
//! SQLite rewrites a log from the start only after a checkpoint has copied
//! it home and synced, and it rewrites a journal's header only after its
//! transaction ended. So the chunks the durable record covers are not
//! rewritten while they matter, and the partial chunk being appended to
//! lives in the record. A crash during a flush therefore leaves either the
//! last synced file or the new one, never a mix, even if a page write is
//! torn. That is why the VFS reports:
//!
//! - `SQLITE_IOCAP_SAFE_APPEND`: SQLite takes a journal's record count from
//!   its size instead of writing and syncing it separately.
//! - `SQLITE_IOCAP_POWERSAFE_OVERWRITE`: SQLite doesn't pad each log
//!   commit to a sector boundary with copies of its last frame.
//!
//! ## Commit order
//!
//! A write transaction that wrote stream pages orders them to storage
//! before `COMMIT`, so the log never references data that isn't durable.
//! This is a sync, or `F_BARRIERFSYNC` (a write barrier) under
//! [`SyncMode::Full`] on Apple platforms. `COMMIT` appends the changed
//! index pages to the log and syncs the log, and that sync is the commit
//! point. A commit costs one sync, or two if it wrote stream data. Under
//! `SyncMode::Full`, the log's `F_FULLFSYNC` flushes the drive's cache for
//! both.
//!
//! A [`Durability::Deferred`] commit keeps the data barrier and skips the
//! log sync. The next immediate commit, [`Container::sync`], checkpoint or
//! close makes it durable.
//!
//! Index pages reach their arena extents only at a checkpoint, which syncs
//! the container before the log is reused.
//!
//! # Index schema
//!
//! The index's `PRAGMA user_version` is 2. An open refuses any other value
//! with [`Error::Unsupported`]. Tables whose names start with `nvlhd_`
//! (matched case-insensitively) belong to nvlhd: an authorizer stops raw
//! SQL from reading or writing them (see [`app_tables`](super::app_tables)).
//!
//! ```sql
#![doc = include_str!("../index/schema.sql")]
//! ```
//!
//! Rows refer to each other by integer keys (`oid`, `sid`, `tid`, `cid`).
//! The text ids applications use appear once, in their table's unique
//! index. Integer keys keep every index small, and rows created together sit
//! together in each B-tree, so a transaction rewrites few index pages.
//! Timestamps (`created_at`, `written_at`) are Unix seconds.
//!
//! ## Objects and metadata
//!
//! `nvlhd_objects` holds each object's id, `kind` (the application's
//! label, often a media type such as `"image/png"`) and creation time. `nvlhd_meta` holds metadata blobs in
//! the row itself: `value` is the encoded bytes, `codec` names their codec,
//! and `plain_size` is their length decoded.
//!
//! ## Streams and free space
//!
//! `nvlhd_streams` has one row per stream:
//!
//! - `placement` is 0 when the stream has extents of its own, 1 when it is
//!   in a small-object segment.
//! - `codec` names the codec, `plain_size` is the decoded length, and
//!   `stored_size` is the encoded length.
//! - `digest`, `seal` and `content_hash` are [described
//!   below](#stream-hashes).
//! - `content_type` is the media type the writer gave (`NULL` if none),
//!   and `written_at` is when the stream was written.
//!
//! A stream's stored bytes are split into pages of 4064 bytes: logical
//! page `k` holds stored bytes `k * 4064 .. (k + 1) * 4064`, and the last
//! page is zero-padded. Each page is sealed like any arena page, with its
//! physical page number. `nvlhd_extents` maps a run of logical pages,
//! starting at `logical_page`, to `page_count` physical pages from
//! `start_page`. An empty stream has a row and no extents. A small stream
//! has a single extent inside its segment. Equal content is never shared:
//! each stream has pages of its own.
//!
//! `nvlhd_free` holds free arena ranges. `nvlhd_small_segments` lists the
//! small-object segments, and `nvlhd_small_free` the free ranges inside
//! them.
//!
//! ## Collections and tags
//!
//! `nvlhd_collections` holds collections, whose titles are not unique, and
//! `nvlhd_collection_objects` their members.
//!
//! `nvlhd_tags.text_norm` is the tag text after [`normalize`] (trimmed and
//! lowercased). A tag is unique per `(namespace, text_norm)`.
//!
//! `nvlhd_object_tags` stores a link's `Option<i64>` qualifier as
//! `(has_qualifier, qualifier)`: `(0, 0)` for `None`, `(1, q)` for
//! `Some(q)`. That lets the table be `WITHOUT ROWID`, with one composite
//! primary key and one reverse index on `(tid, oid)`.
//!
//! ## Settings
//!
//! `nvlhd_settings` holds nvlhd's own keys:
//!
//! - `app_schema_version`: the application's schema version that
//!   [`Container::migrate`] records, as decimal text. If the key is
//!   missing, readers look for it in `nvlhd_app_settings`, where older
//!   containers kept it; the next migration moves it.
//! - `app_schema_migrations`: the names of the migrations that ran, one per
//!   line.
//! - `links_generation`: an integer that every commit changing tag or
//!   collection links increments (missing means 0). It tells a reader
//!   whether its read cache matches its snapshot.
//!
//! `nvlhd_app_settings` holds the application's [`Setting`]s.
//!
//! ## Codecs
//!
//! The `codec` column of `nvlhd_streams` and `nvlhd_meta` holds the codec's
//! name ([`Codec::name`]):
//!
//! | Name | Codec | Stored bytes |
//! | --- | --- | --- |
//! | `none` | [`Codec::None`] | The plain bytes |
//! | `zstd` | [`Codec::Zstd`] | One zstd frame at level [`ZSTD_LEVEL`](crate::advanced::ZSTD_LEVEL) |
//! | `zstd-max` | [`Codec::ZstdMax`] | One zstd frame at level [`ZSTD_MAX_LEVEL`](crate::advanced::ZSTD_MAX_LEVEL) |
//! | `zstd-seekable` | [`Codec::ZstdSeekable`] | Independent zstd frames of [`SEEKABLE_FRAME_SIZE`](crate::advanced::SEEKABLE_FRAME_SIZE) plain bytes each, then a zstd seekable-format seek table in a skippable frame |
//! | anything else | [`Codec::Custom`] | Whatever the application's [`StreamCodec`] of that name writes |
//!
//! A custom codec's name is its [`StreamCodec::name`]: 1 to 16 bytes of
//! UTF-8, never a built-in name. It is the only record of how the bytes were
//! encoded, so it must never change. Decoding needs the codec registered
//! with [`Options::codec`]. The digest, the seal, compaction, backups and
//! rekeying don't.
//!
//! ## Stream hashes
//!
//! Each stream row carries three hashes:
//!
//! - `digest`: BLAKE3-256 of the stored (encoded) bytes
//!   ([`content_digest`]).
//! - `seal`: SHA-256 over the 16-byte GCM tags of the stream's pages, in
//!   logical order. A tag authenticates its page's bytes, position, epoch
//!   and container, so the seal pins the exact pages the stream's last
//!   write produced. It catches an older valid page put back in place,
//!   while hashing 16 bytes per page instead of 4064. Moving a stream
//!   (compaction) seals its pages again and rewrites `seal`; `digest` stays
//!   the same.
//! - `content_hash`: BLAKE3-256 of the plain (decoded) bytes, the same
//!   whatever the codec, so applications can find content they already
//!   stored (`nvlhd_idx_streams_hash`). It is `NULL` only when the stream
//!   was written from encoded bytes without a known hash. Nothing checks
//!   it on read: `digest` and `seal` already pin the stored bytes it came
//!   from.
//!
//! Every read authenticates each page it reads. What else a read checks
//! depends on the method:
//!
//! | Read | Pages | `seal` | `digest` |
//! | --- | --- | --- | --- |
//! | [`StreamRef::read`], [`read_into`](StreamRef::read_into), [`read_encoded`](StreamRef::read_encoded) | Yes | Yes | No |
//! | [`StreamRef::read_range`] | Yes | No | No |
//! | [`StreamRef::verify`], [`CheckDepth::Deep`] | Yes | Yes | Yes |
//! | [`StreamReader`] read in order from the start | Yes | Yes | Yes |
//! | [`StreamReader`] after a seek, or [`StreamReader::read_at`] | Yes | No | No |
//!
//! The [`reading`](super::reading) guide shows these in use.
//!
//! # Threat model
//!
//! ## What a copy reveals
//!
//! Someone with a copy of a password-protected (locked) container, and no
//! credential, can see:
//!
//! - The header fields: the magic, format version, feature flags
//!   (including `INCOMPLETE`) and `app_id`.
//! - The key slots: each slot's id and kind, each password slot's KDF name,
//!   costs and salt, each raw key or custom slot's tag, and the custom
//!   slots' public metadata.
//! - The counters: `container_uuid`, which is the same in every copy and so
//!   links them; `generation` and `key_epoch`, roughly how many superblock
//!   writes and writable opens the container has had; and `clean`.
//! - The shape of the file: its size, the index extent map (and so the
//!   index's approximate size, since it grows by at least 256 pages or an
//!   eighth of its capacity), the embedded log extent, and each page's
//!   plaintext epoch. The epochs show which writable session last wrote
//!   each page, and all-zero trailers show which index pages were never
//!   written.
//! - While the container is open for writing, the `-wal` sidecar and its
//!   size. The size follows the commits since the last checkpoint: about
//!   16 MiB at most, cut back to 4 MiB after each checkpoint.
//!
//! ## What it protects
//!
//! Without a credential, no one can read object ids, counts, kinds,
//! timestamps, stream sizes, tags, collections, metadata, stream contents,
//! application tables or settings. Page epochs, and the differences between
//! two copies, still show roughly how much changed and when.
//!
//! Any change to the superblock fails `auth`. Changing, moving or truncating
//! a page, or splicing one between containers, positions, epochs or
//! sidecars, fails GCM authentication with the 45-byte AAD.
//!
//! An open checks `auth` only after it has unlocked the vault key. Until
//! then, the key slots are unauthenticated input:
//!
//! - A password slot's KDF runs with costs an attacker may have raised. The
//!   ceiling ([`KdfParams::DEFAULT_MAX`], or [`Options::max_kdf`]) bounds
//!   what an open will spend.
//! - An [`Unlocker`] gets a custom slot's metadata before it is
//!   authenticated, so it must treat that metadata as untrusted.
//!
//! ## Unprotected containers
//!
//! An unprotected container ([`Options::unprotected`]) stores the vault key
//! in its open key slot, so anyone with a copy reads everything: object
//! ids, metadata, tags, collections, application tables and stream
//! contents.
//!
//! Its pages are still sealed and its superblock still authenticated. That
//! keeps one code path for both modes and catches accidental damage: torn
//! writes, bit rot, misplaced pages. It does not stop tampering, because the
//! key travels with the file: an attacker can seal pages again and
//! recompute `auth`.
//!
//! ## Key slot changes keep the vault key
//!
//! [`Container::add_key_slot`], [`Container::replace_key_slot`],
//! [`Container::remove_key_slot`] and [`Container::set_keys`] rewrap the
//! same vault key and re-encrypt nothing. So after a password change:
//!
//! - an older copy of the file still opens with the old password;
//! - anyone who learned the vault key, or kept an unprotected copy, can
//!   still decrypt every page of the current file, including pages written
//!   later.
//!
//! To cut them off, rekey: [`Container::rekey`] replaces the container with
//! a copy under a new random vault key, and [`Backup::rekey`] writes such a
//! copy elsewhere. Every page the copy references is sealed again under the
//! new key, and unreferenced pages are zeros, so no ciphertext under the
//! old key is left in it. See [`keys`](super::keys) for how to use them.
//!
//! ## Not covered
//!
//! - Rollback. Whoever can write the storage can put back an older copy of
//!   the whole file, or an older valid version of a single page. A
//!   stream's `seal` catches an old page inside a stream on the reads the
//!   table above marks. Range reads, positional reads and index pages are
//!   not covered, and nothing detects a rollback of the whole file. A
//!   Merkle root in the superblock would be needed for that, and format
//!   version 1 has none.
//! - Hiding activity. Sizes, epochs and differences between copies are
//!   visible, as listed above.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
