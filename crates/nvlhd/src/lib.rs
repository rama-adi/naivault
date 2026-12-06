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
//! - [`Storage`] is where it lives: a path is a [`FileStorage`],
//!   [`MemoryStorage`] keeps it in memory, and any type implementing the
//!   trait can hold one.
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

mod container;
mod crypto;
mod error;
mod format;
mod ids;
mod index;
mod maintenance;
mod pages;
mod storage;
mod stream;
mod time;

#[cfg(feature = "test-util")]
pub mod testing;

pub use container::notify::Commit;
pub use container::options::{Access, Header, Options};
pub use container::read::{
    CacheGuard, ReadOps, STREAM_PAGE_SIZE, StreamCursor, StreamEntry, StreamOrder, StreamPage,
    StreamQuery, StreamRef, StreamTotals,
};
pub use container::shared::{ReadPool, Reader, Shared, SharedGuard};
pub use container::tx::{Durability, Tx};
pub use container::{Container, ContainerStats, Migration};
pub use crypto::kdf::{Argon2id, KdfParams, PasswordKdf};
pub use crypto::keys::{Enroller, FnUnlocker, Kek, RecoveryKey, Unlocker, unlock_fn};
pub use crypto::page_crypto::KEY_LEN;
pub use error::{BoxError, Entity, Error, ErrorKind, Result};
pub use format::codec::{Codec, EncodeWrite, Encoded, StreamCodec, content_digest};
pub use format::superblock::{CustomSlotRef, KeySlot, KeySpec, SlotId, SlotInfo, SlotKind};
pub use ids::{
    AppId, CodecName, CollectionId, CollectionIdBuf, IdGenerator, KdfName, ObjectId, ObjectIdBuf,
    SlotTag, TagId, TagIdBuf, UuidV7,
};
pub use index::model::{
    CollectionInfo, NewCollection, NewObject, NewTag, ObjectInfo, TagInfo, TagLink, normalize,
};
pub use index::query::{
    CachedCollection, CachedTag, Hit, LinkedTag, Membership, ObjectLinks, Query, QueryCursor,
    QueryPage, ReadCache, Sort, TagCount,
};
pub use index::raw_sql::{RawExec, RawQuery};
pub use index::settings::{Setting, SettingValue};
pub use maintenance::backup::{Backup, RekeyedBackup};
pub use maintenance::check::{Check, CheckDepth, CheckReport, PageOwner, Problem};
pub use maintenance::compact::{Compact, CompactStats};
pub use maintenance::progress::{Phase, Progress};
pub use pages::allocator::Alloc;
pub use pages::{IoProfile, SyncMode, WalLocation};
pub use rusqlite;
pub use storage::{
    FileStorage, FillFn, IntoStorage, LockStrategy, MemoryStorage, OpenMode, Part, Storage,
    StorageFile, StorageLock,
};
pub use stream::reader::StreamReader;
pub use stream::{Expect, Placement, StreamInfo, StreamWrite, StreamWriter};
pub use time::{Clock, ManualClock, SystemClock, Timestamp};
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
    pub use crate::crypto::page_crypto::{PAGE_SIZE, PAYLOAD_LEN};
    pub use crate::format::codec::{SEEKABLE_FRAME_SIZE, ZSTD_LEVEL, ZSTD_MAX_LEVEL};
    pub use crate::format::superblock::{
        MAGIC, MAX_CUSTOM_META_LEN, MAX_KEY_SLOTS, MAX_META_AREA_LEN, SALT_LEN,
    };
    pub use crate::pages::allocator::{SEGMENT_PAGES, SMALL_LIMIT};
}
