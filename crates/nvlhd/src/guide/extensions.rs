//! A proposal, not implemented: room for metadata that must be readable
//! before unlock but doesn't fit in the superblock.
//!
//! Nothing on this page is implemented. No build of nvlhd reads or writes
//! superblock extensions, and format version 1 containers don't use them.
//! The feature bit, fields and record names below are not reserved in the
//! code. This is a design note for a future format change, and a map of
//! where the format has room to grow.
//!
//! Everything nvlhd can read before unlock lives in the two superblock slots
//! (pages 0 and 1) and their key slot metadata areas (pages 2 to 15). That
//! is what [`Container::peek`] returns as a [`Header`]: the [`AppId`], the
//! key slots and the flags. This space is fixed. The proposal is one
//! plaintext extent in the arena, pointed to from the superblock together
//! with its hash, for pre-unlock metadata that outgrows it. The
//! [`format`](mod@super::format) page describes the current layout.
//!
//! # When to use an extension, and when to use the index
//!
//! An open container already has an encrypted SQLite index for your data:
//! [`Setting`]s and your own tables ([`app_tables`](super::app_tables)).
//! Anything that can wait until the container is unlocked belongs there.
//!
//! An extension is only for data that must be read before the vault key is
//! unwrapped, or before the index is opened. For example:
//!
//! - More key slots than the superblock holds
//!   ([`MAX_KEY_SLOTS`](crate::advanced::MAX_KEY_SLOTS), 16), for team
//!   vaults with dozens or hundreds of wrapped keys.
//! - Public key-wrapping metadata bigger than custom slots can keep: more
//!   than [`MAX_CUSTOM_META_LEN`](crate::advanced::MAX_CUSTOM_META_LEN)
//!   (4,096) bytes for one slot, or more than
//!   [`MAX_META_AREA_LEN`](crate::advanced::MAX_META_AREA_LEN) (28,672)
//!   bytes for all custom slots together. X.509 certificate chains and
//!   threshold share descriptors can get there. A hybrid X25519 + ML-KEM-768
//!   ciphertext (about 1.1 KiB) already fits in one custom slot.
//! - Display metadata shown before asking for credentials, such as a vault
//!   title or a small icon.
//! - Container-wide integrity metadata, such as a Merkle root over the live
//!   pages.
//!
//! Like the key slots, an extension is plaintext. Anyone with the file can
//! read it, so it must not hold secrets.
//!
//! # Proposal
//!
//! ## One extent and a hash, not a linked list
//!
//! A chain of pages (superblock, then page P1, then P2, then P3) would cause
//! three problems below the index:
//!
//! - Updates stop being one A/B flip. Changing P2 means copying P2, then P1
//!   so it points at the new P2, then the superblock, and collecting the old
//!   pages before SQLite is open.
//! - Each link costs a round trip. On SMB, NFS or a NAS, reading a chain of
//!   `k` pages takes `k` reads, one after another.
//! - Old pages can be spliced back in, unless every link carries its own
//!   hash.
//!
//! Instead, the superblock points at one contiguous arena extent, the way it
//! already points at the index extents (`toc_map`) and the embedded log
//! (`wal_start`, `wal_pages`). It also stores the extent's length and hash,
//! the way it covers the key slot metadata area (`meta_len`, `meta_hash`).
//! Reading the extent is one contiguous read whatever its size, and
//! replacing it is one superblock commit.
//!
//! ## The feature bit and the descriptor
//!
//! A container that uses an extension sets bit 1 of `required_features`
//! (`FEATURE_SB_EXT = 1 << 1`, `0x2`). Bit 0 is `INCOMPLETE`, the only bit
//! format v1 defines. A v1 build that meets an unknown required bit refuses
//! the slot with [`Error::Unsupported`], so it never misreads the container.
//! That holds only while the slot's `superblock_len` stays 3,820 (see
//! [constraints](#constraints)).
//!
//! The superblock gains a 48-byte descriptor. Where it goes in the slot is
//! an [open question](#open-questions).
//!
//! | Field | Type | Size | Meaning |
//! | --- | --- | ---: | --- |
//! | `ext_start` | `u64` | 8 | First arena page of the extent (16 or more); 0 when unused |
//! | `ext_pages` | `u32` | 4 | Pages allocated: at least `ext_len / 4096`, rounded up |
//! | `ext_len` | `u32` | 4 | Exact length of the record stream, in bytes |
//! | `ext_hash` | `[u8; 32]` | 32 | BLAKE3-256 of those `ext_len` bytes |
//!
//! On [`Container::peek`] or open, a reader reads `ext_len` bytes from
//! `ext_start` in one read and checks `ext_hash` before it parses any
//! record. `ext_len` is a `u32`, so a reader should refuse a length above a
//! cap before it allocates, to keep a crafted file from making `peek`
//! allocate 4 GiB. The suggested cap is 16 MiB (4,096 pages).
//!
//! What the hash protects against depends on when it is checked:
//!
//! - Before unlock, `ext_hash` and `crc32c` catch damage, not tampering.
//!   Whoever can write the file can rewrite the extent and the descriptor
//!   together, as they can rewrite the inline key slots today.
//! - After unlock, open verifies the superblock's `auth` HMAC. If the
//!   descriptor is inside the bytes `auth` covers, an older or substituted
//!   extent fails there.
//!
//! ## Records
//!
//! The `ext_len` bytes hold records back to back, each padded to a multiple
//! of 4 bytes. Integers are little-endian, as everywhere in the format.
//!
//! ```text
//! offset  size          field
//!      0  2             flags        u16, below
//!      2  1             name_len     u8, 1..=255; 0 is corrupt
//!      3  1             reserved     0
//!      4  4             payload_len  u32
//!      8  name_len      name         ASCII: a-z, 0-9, '.', '-', '_'
//!      .  payload_len   payload
//!      .  0..=3         padding      zeros, to a multiple of 4
//! ```
//!
//! `name_len` is a `u8`, so the wire type itself limits names to 255 bytes,
//! a little above the 253 characters a DNS name can have.
//!
//! ## Names
//!
//! Names are namespaced by who defines them:
//!
//! - `nvlhd.*` for records the crate defines, such as
//!   `nvlhd.keyslots.overflow.v1` and `nvlhd.merkle.v1`.
//! - Reverse DNS (`<tld>.<org>.*`) for applications and other libraries,
//!   such as `com.naivault.ext.display_meta` and `io.backup.sync_cursor`.
//!
//! Reverse-DNS names avoid collisions without a central registry, even when
//! several plugins extend the same application's containers. They also make
//! errors readable: "unsupported required extension: com.example.pq_kem.v1".
//! A container has one extent, empty when unused and usually a few hundred
//! bytes when used, so string names cost little.
//!
//! ## Required and optional records
//!
//! Bit 0 of `flags` (`FLAG_REQUIRED`, `0x0001`) marks a record that a reader
//! must understand to open the container. Bits 1 to 15 are reserved and
//! written as 0.
//!
//! When a reader meets a name it doesn't know:
//!
//! - If the record is optional, the reader checks that it ends inside the
//!   stream (`offset + 8 + name_len + payload_len + padding <= ext_len`),
//!   skips it and goes on.
//! - If the record is required, the reader refuses to open the container
//!   with [`Error::Unsupported`], naming the record.
//!
//! This keeps forward compatibility per record, so a new record type
//! doesn't use up a superblock feature bit.
//!
//! ## Updates and crash recovery
//!
//! Replacing the extent follows the same order as moving an index extent
//! during compaction:
//!
//! 1. Claim a free range that holds the new extent, or grow the arena, in
//!    an index transaction.
//! 2. Write the whole record stream to it in one write, and sync.
//! 3. Commit the superblock: write the inactive slot with `generation + 1`
//!    and the new descriptor, and sync.
//! 4. Free the old extent in an index transaction.
//!
//! What a crash leaves behind:
//!
//! - Before step 3, the active slot still points at the old extent, which
//!   is untouched. The container was open for writing, so it is unclean,
//!   and the next writable open's reconcile returns the new pages to the
//!   free list.
//! - During step 3, the torn slot fails its `crc32c` and open takes the
//!   other slot, which points at the old extent.
//! - Between steps 3 and 4, the new slot wins with a verified extent, and
//!   reconcile returns the old pages.
//!
//! These cases rely on reconcile counting the extent as in use, below.
//!
//! ## Maintenance
//!
//! Everything that accounts for arena pages has to know the extent, as it
//! knows the index and log extents:
//!
//! - `used_ranges` and `settle_arena_end` in the private
//!   `maintenance::recover` module, so that reconcile,
//!   [`Container::repair`] and the arena end count the extent as live.
//! - [`ReadOps::check`], which otherwise reports its pages as leaked
//!   (neither free nor in use). [`PageOwner`] needs a variant for it; the
//!   enum is `#[non_exhaustive]`.
//! - [`Container::compact`], which moves it toward the front of the file in
//!   the same four steps as an index extent. Unlike every other move, its
//!   pages are copied as they are, not resealed.
//! - [`Backup`], which writes a new superblock for the copy and so must
//!   carry the descriptor over. A rekeyed copy ([`Backup::rekey`],
//!   [`Container::rekey`]) also writes zeros to every page the index
//!   doesn't reference, so it must copy the extent explicitly.
//!
//! # Constraints
//!
//! Any final design has to live with these facts about format v1:
//!
//! - Space. A superblock slot uses 3,820 of its 4,096 bytes, which leaves
//!   276 spare. `auth` covers bytes 0 to 3,784 and `crc32c` bytes 0 to
//!   3,816, so nothing after byte 3,820 is checked today. Pages 2 to 15 are
//!   the two key slot metadata areas (7 pages each), not free space.
//! - The length check comes first. A v1 reader rejects a slot whose
//!   `superblock_len` isn't 3,820 with [`Error::Corrupt`], before it looks
//!   at `required_features`. If the descriptor grows the checked range, v1
//!   builds report a corrupt container, not an unsupported one.
//! - v1 writers drop what they don't know. A v1 build that opens a
//!   container for writing writes its next slot as 3,820 bytes followed by
//!   zeros, so a descriptor in the spare bytes is lost. Its free-space
//!   bookkeeping doesn't count the extent, so it can reuse or trim those
//!   pages. Only a required bit keeps v1 builds away; a `compat_features`
//!   bit would not.
//! - Arena pages are encrypted. Every page from 16 on is sealed with
//!   AES-256-GCM and bound to its page number. The extent would be the first
//!   plaintext range in the arena, so the page layer, compaction, checks and
//!   backups each need a path for it.
//! - Authentication needs the key. `auth` is an HMAC under a key derived
//!   from the vault key, so `peek` and the unlock step can only check
//!   `crc32c` and the hash. The inline key slots have the same limit today.
//! - Error names are static. [`Error::Unsupported`] carries a
//!   `&'static str`, so it can't name a record read from the file.
//! - Updates must stay a single superblock commit, and reads a single
//!   contiguous read, or the extent loses the reasons for choosing it.
//!
//! # Open questions
//!
//! - Where the descriptor goes. One option grows `superblock_len` so the
//!   descriptor sits inside the bytes `auth` and `crc32c` cover; that moves
//!   both fields, and v1 builds then report [`Error::Corrupt`]. The other
//!   keeps `superblock_len` at 3,820 and puts the descriptor in the spare
//!   bytes with its own MAC and checksum; v1 builds still read the slot and
//!   refuse it on the required bit with [`Error::Unsupported`], at the cost
//!   of a second MAC.
//! - Whether a `compat_features` bit is ever right for an extent with only
//!   optional records. It is only safe once every writer that might open
//!   the container knows the extent.
//! - Which hash. BLAKE3 is proposed, and stream digests use it; `meta_hash`
//!   uses SHA-256. One hash for both would be simpler.
//! - How a refusal names the record, given that [`Error::Unsupported`]
//!   holds a `&'static str`.
//! - How the records reach callers: through [`Header`], which is
//!   `#[non_exhaustive]`, and how an application registers the names it
//!   understands.
//! - Whether the 16 MiB cap is a reader limit or a format limit.
//! - Whether a chain of extents is ever needed. It is not proposed: it
//!   breaks the single A/B flip and costs a round trip per link on network
//!   storage.
//!
//! # Ideas for records
//!
//! These are examples of what could live in the extent, not part of the
//! proposal. None of them is decided.
//!
//! Records the crate could define:
//!
//! - `nvlhd.keyslots.overflow.v1`: key slots beyond the 16 in the
//!   superblock, for vaults with many users or devices, optionally with a
//!   label and creation or expiry times per slot.
//! - `nvlhd.keyslots.pq.v1`: post-quantum and public-key wraps whose public
//!   parameters don't fit in custom slots: larger schemes, `age` or SSH
//!   recipients, smartcard or PIV envelopes.
//! - `nvlhd.keyslots.threshold.v1`: M-of-N (Shamir) descriptors, so that
//!   any M of N keys or devices can rebuild a recovery key-encryption key.
//! - `nvlhd.merkle.v1`: a Merkle root over the live pages, or externally
//!   signed generation checkpoints, to detect a rollback of the whole file
//!   or of single pages, which per-page GCM tags alone don't catch.
//! - `nvlhd.rekey.v1`: state for rotating the vault key in place and
//!   resuming after a crash: the old key wrapped next to the new one, and a
//!   progress mark. [`Container::rekey`] writes a whole new copy instead.
//! - `nvlhd.sync_cursor.v1`: sync or backup metadata (a sync cursor, a
//!   snapshot lineage id, a changed-page bitmap) that a sync daemon or
//!   backup agent can read without the key.
//!
//! Records an application could define under its reverse-DNS name, all
//! optional:
//!
//! - Display metadata: a vault title, a theme color or a small icon for a
//!   vault switcher.
//! - Authenticator hints: a WebAuthn relying-party id, a KMS key ARN and
//!   region, or the prompt text for a hardware key.
//! - Provenance: a detached Ed25519 signature over the superblock, for
//!   signed read-only archives.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
