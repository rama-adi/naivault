//! The NVLHD container format, version 1: the file layout here, the
//! superblock in [`superblock`], and stream encodings in [`codec`].
//!
//! The rest of the specification lives next to the code that implements
//! it: page encryption and the threat model in [`crate::crypto`], the
//! embedded index's configuration and schema in [`crate::index::toc`], and
//! the sidecar (write-ahead log and journal) format and commit order in
//! [`crate::index::toc_vfs`].
//!
//! All multi-byte integers are little-endian.
//!
//! # File layout
//!
//! A container is an array of [`PAGE_SIZE`] physical pages. Page `P` is at
//! byte offset `P * 4096`.
//!
//! ```text
//! page 0        superblock slot A (plaintext, 3820 bytes, zero-padded)
//! page 1        superblock slot B
//! pages 2..=8   key slot metadata area of slot A (plaintext)
//! pages 9..=15  key slot metadata area of slot B
//! page 16..     encrypted arena (ARENA_START): index extents, stream
//!               extents, small-object segments, the embedded write-ahead
//!               log (if any) and free pages, in any order
//! ```
//!
//! # Constants
//!
//! | Constant | Value | Meaning |
//! | --- | --- | --- |
//! | [`MAGIC`](superblock::MAGIC) | `4E 56 4C 48 44 0D 0A 1A` | `"NVLHD\r\n\x1a"`; the CRLF catches text-mode corruption |
//! | [`FORMAT_VERSION`](superblock::FORMAT_VERSION) | `1` | Superblock `format_version`; any other value is refused |
//! | [`TOC_SCHEMA_VERSION`](crate::index::toc::TOC_SCHEMA_VERSION) | `2` | `PRAGMA user_version` of the index; any other value is refused |
//! | [`PAGE_SIZE`] | `4096` | Physical page size in bytes |
//! | [`TRAILER_LEN`](crate::crypto::page_crypto::TRAILER_LEN) | `32` | Per-page trailer: nonce, GCM tag, key epoch |
//! | [`PAYLOAD_LEN`](crate::crypto::page_crypto::PAYLOAD_LEN) | `4064` | Plaintext bytes per page |
//! | [`ARENA_START`](crate::pages::ARENA_START) | `16` | First arena page (byte offset 65536) |
//! | [`MAX_KEY_SLOTS`](superblock::MAX_KEY_SLOTS) | `16` | Key slots per superblock |
//! | [`MAX_TOC_EXTENTS`](superblock::MAX_TOC_EXTENTS) | `128` | Entries in the index extent map |
//! | [`META_AREA_PAGES`](superblock::META_AREA_PAGES) | `7` | Pages of key slot metadata per superblock slot (28,672 bytes) |
//! | [`MAX_CUSTOM_META_LEN`](superblock::MAX_CUSTOM_META_LEN) | `4096` | Public metadata bytes one custom key slot may keep |
//! | [`SMALL_LIMIT`](crate::pages::allocator::SMALL_LIMIT) | `65536` | A non-empty stream whose stored size is below this goes into a small-object segment |
//! | [`SEGMENT_PAGES`](crate::pages::allocator::SEGMENT_PAGES) | `256` | Pages per small-object segment (1 MiB) |
//!
//! [`PAGE_SIZE`]: crate::crypto::page_crypto::PAGE_SIZE

pub(crate) mod codec;
pub(crate) mod superblock;
