//! A single-file encrypted container for objects with named byte streams,
//! tags, collections and an embedded SQLite index. Everything past the header
//! is encrypted in 4 KiB AES-256-GCM pages.
//!
//! Streams live in page extents rather than SQLite rows. They can be large,
//! compressed and seekable, and deleting one frees its pages without a
//! `VACUUM`. The index is a full SQLite database mapped into the same
//! encrypted pages, and it can hold your own tables and settings.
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
//! # Main types
//!
//! - [`Container`] is the open container. Only it can write, through a [`Tx`].
//! - [`ReadOps`] defines every read method, shared by [`Container`], [`Reader`]
//!   (a `Send` handle for other threads) and [`Tx`] (which sees its own
//!   uncommitted writes).
//! - [`Shared`] wraps a container for multi-threaded use: writes take turns
//!   while reads run on a [`ReadPool`] without waiting on a write.
//! - [`Options`] configures how you create or open a container: credentials,
//!   app id, read-only mode, codecs and I/O tuning.
//! - [`Storage`] is the backing store: a path uses [`FileStorage`],
//!   [`MemoryStorage`] keeps the container in memory, and you can implement
//!   the trait for anything else.
//!
//! Start with the [`guide`]: it opens with a whole session in one example,
//! then walks through each task. Every example runs as a doctest.
//!
//! # Security
//!
//! A protected container encrypts everything past its two plaintext
//! superblock slots: objects, streams, metadata, tags, collections and
//! application tables.
//!
//! Without a credential, someone holding the file can still see:
//!
//! - the app id, container uuid, `INCOMPLETE` flag and whether the last close
//!   was clean;
//! - the key slots and their public parameters (KDF names, costs, salts,
//!   tags and custom metadata);
//! - the write counters (`generation`, `key_epoch`) and each page's key
//!   epoch;
//! - the file size, the index extent map and, while open for writing, the
//!   size of the write-ahead log.
//!
//! Page tags and the superblock HMAC catch any modification. They do not
//! catch a rollback of the whole file, or a single page reverted to an older
//! version of itself. Within a stream, the stream's seal catches reverted
//! pages on full reads, [`StreamRef::verify`] and in-order [`StreamReader`]
//! reads.
//!
//! An unprotected container ([`Options::unprotected`]) stores its key in the
//! superblock, so its checks catch accidental corruption only. Adding,
//! replacing or removing key slots does not change the vault key. To revoke a
//! credential that may have leaked, rekey the container (see [`guide::keys`]).

#![warn(missing_docs, missing_debug_implementations)]
#![warn(clippy::missing_errors_doc, clippy::must_use_candidate)]

mod container;
mod crypto;
mod error;
mod format;
pub mod guide;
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
