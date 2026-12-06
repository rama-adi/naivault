//! NVLHD ("NaiVault Hard Disk"): one file holding objects with named byte
//! streams, tags and collections, and an embedded SQLite index, encrypted
//! as a whole in 4 KiB AES-256-GCM pages.
//!
//! - [`Container`] is the open file. It alone writes, through a [`Tx`].
//! - [`ReadOps`] has every read, the same on a [`Container`], a [`Reader`]
//!   (a concurrent `Send` handle for other threads) and a [`Tx`] (which
//!   sees its own writes). [`Reader::read`] runs several reads on one
//!   consistent snapshot.
//! - [`Shared`] is a container for many threads: writes take turns, reads
//!   come from a [`ReadPool`] and never wait on a write.
//!   [`Container::subscribe`] reports every [`Commit`].
//! - [`Options`] says how to create or open one: credentials, app id,
//!   read-only, I/O tuning.
//!
//! ```no_run
//! use nvlhd::prelude::*;
//!
//! # fn main() -> nvlhd::Result<()> {
//! let mut c = Container::options().password("hunter2").create("photos.nvlhd")?;
//! let id = c.write(|tx| {
//!     let id = tx.create_object("image/png")?;
//!     tx.write_stream(&id, "image").bytes(b"...", Codec::Zstd)?;
//!     let tag = tx.ensure_tag(("subject", "landscape"))?;
//!     tx.link_tag(&id, &tag)?;
//!     Ok(id)
//! })?;
//! let image = c.stream(&id, "image").read()?;
//! let hits = c.query().text("land").limit(100).fetch()?;
//! # Ok(()) }
//! ```
//!
//! Guides, in the crate's `docs/` directory:
//! - `docs/quickstart.md`: the API, from creating a container to
//!   maintenance and errors.
//! - `docs/architecture.md`: the page layer, the SQLite VFS, streams, crash
//!   recovery and compaction.
//! - `docs/format.md`: the on-disk format and the threat model.
//!
//! Runnable examples are in `examples/` (`cargo run --example basic`).

#![warn(missing_docs, missing_debug_implementations)]
#![warn(clippy::missing_errors_doc, clippy::must_use_candidate)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
mod readme {}

#[cfg(doctest)]
#[doc = include_str!("../docs/quickstart.md")]
mod quickstart {}

mod allocator;
mod backup;
mod check;
mod codec;
mod compact;
mod container;
mod error;
mod ids;
mod keys;
mod lock;
mod model;
mod notify;
mod options;
mod page_crypto;
mod pages;
mod progress;
mod query;
mod raw_sql;
mod read;
mod reader;
mod recover;
mod settings;
mod shared;
mod stats;
mod stream;
mod superblock;
mod sys;
#[cfg(feature = "test-util")]
pub mod testing;
mod time;
mod toc;
mod toc_vfs;
mod tx;

pub use allocator::Alloc;
pub use backup::{Backup, RekeyedBackup};
pub use check::{Check, CheckDepth, CheckReport, PageOwner, Problem};
pub use codec::{Codec, Encoded, content_digest};
pub use compact::{Compact, CompactStats};
pub use container::{Container, ContainerStats, Migration};
pub use error::{BoxError, Entity, Error, ErrorKind, Result};
pub use ids::{
    AppId, CollectionId, CollectionIdBuf, ObjectId, ObjectIdBuf, SlotTag, TagId, TagIdBuf,
};
pub use keys::{Enroller, FnUnlocker, Kek, RecoveryKey, Unlocker, unlock_fn};
pub use lock::LockStrategy;
pub use model::{
    CollectionInfo, NewCollection, NewObject, NewTag, ObjectInfo, TagInfo, TagLink, normalize,
};
pub use notify::Commit;
pub use options::{Access, Header, Options};
pub use page_crypto::KEY_LEN;
pub use pages::{IoProfile, SyncMode, WalLocation};
pub use progress::{Phase, Progress};
pub use query::{
    CachedCollection, CachedTag, Hit, LinkedTag, Membership, ObjectLinks, Query, QueryCursor,
    QueryPage, ReadCache, Sort, TagCount,
};
pub use raw_sql::{RawExec, RawQuery};
pub use read::{
    CacheGuard, ReadOps, STREAM_PAGE_SIZE, StreamCursor, StreamEntry, StreamOrder, StreamPage,
    StreamQuery, StreamRef, StreamTotals,
};
pub use reader::StreamReader;
pub use rusqlite;
pub use settings::{Setting, SettingValue};
pub use shared::{ReadPool, Reader, Shared, SharedGuard};
pub use stream::{Expect, Placement, StreamInfo, StreamWrite, StreamWriter};
pub use superblock::{CustomSlotRef, KdfParams, KeySlot, KeySpec, SlotId, SlotInfo, SlotKind};
pub use time::Timestamp;
pub use tx::{Durability, Tx};
pub use zeroize::Zeroizing;

/// The types most programs use, and [`ReadOps`] so its methods resolve.
pub mod prelude {
    pub use crate::{
        Codec, CollectionId, CollectionIdBuf, Container, Encoded, KeySpec, ObjectId, ObjectIdBuf,
        ReadOps, Reader, Setting, Shared, TagId, TagIdBuf, Timestamp, Tx,
    };
}

/// Format constants and low-level building blocks, for tools and tests
/// that look below the API.
pub mod advanced {
    pub use crate::allocator::{SEGMENT_PAGES, SMALL_LIMIT};
    pub use crate::codec::{SEEKABLE_FRAME_SIZE, ZSTD_LEVEL, ZSTD_MAX_LEVEL};
    pub use crate::page_crypto::{PAGE_SIZE, PAYLOAD_LEN};
    pub use crate::superblock::{
        MAGIC, MAX_CUSTOM_META_LEN, MAX_KEY_SLOTS, MAX_META_AREA_LEN, SALT_LEN, derive_kek,
    };
}
