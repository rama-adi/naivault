//! The embedded SQLite index: its schema ([`toc`]), the VFS that stores it
//! in encrypted pages ([`toc_vfs`]), and the typed reads and writes over it.
//!
//! The index is the container's table of contents: objects, stream
//! headers and extent maps, free lists, tags, collections, settings, and
//! the application's own tables. Stream bytes stay out of it, in arena
//! extents, so the B-trees stay small and a stream can be range-read,
//! moved or rewritten without touching other rows.
//!
//! # One SQLite page, one physical page
//!
//! The index uses 4096-byte pages with 32 reserved bytes
//! (`SQLITE_FCNTL_RESERVE_BYTES`), so SQLite's usable 4064 bytes are exactly
//! one sealed page's [`PAYLOAD_LEN`](crate::crypto::page_crypto::PAYLOAD_LEN).
//! The VFS seals each SQLite page into one arena page on `xWrite` and opens
//! it on `xRead`, handing SQLite the reserved bytes as zeros:
//!
//! ```text
//! SQLite page L:   | B-tree page (4064)                 | reserved (32), zero |
//!                                 seal on xWrite, open on xRead
//! arena page P:    | ciphertext (4064)                  | nonce | tag | epoch |
//! ```
//!
//! SQLite sees one contiguous file. The VFS maps logical page `L` to
//! physical page `P` through the superblock's `toc_map`, an ordered list
//! of `(start_page, page_count)` extents
//! ([`TocMap`](crate::format::superblock::TocMap)). SQLite reads only the
//! pages a statement touches, so only those pages are decrypted. Its page
//! cache (16 MiB for [`Container`](crate::Container), 8 MiB per
//! [`Reader`](crate::Reader); see [`toc::configure`]) keeps them decrypted
//! in memory.
//!
//! # Growing the map
//!
//! When SQLite writes past the mapped capacity, or a commit needs more
//! pages than are mapped ([`Core::reserve_toc`](crate::pages::Core::reserve_toc)),
//! [`Core::grow_toc`](crate::pages::Core::grow_toc) allocates
//! `max(pages needed, 256, capacity / 8)` pages at the arena end and zeroes
//! them so they read as blank. It extends the last `toc_map` entry if they
//! are adjacent or appends a new entry, then commits the updated map to the
//! superblock before any index page is written there. Once all 128 entries
//! are used, further growth fails (`SQLITE_FULL` from `xWrite`,
//! [`Error::Unsupported`] at commit).
//!
//! [`Error::Unsupported`]: crate::Error::Unsupported

pub(crate) mod model;
pub(crate) mod query;
pub(crate) mod raw_sql;
pub(crate) mod settings;
pub(crate) mod toc;
pub(crate) mod toc_vfs;
