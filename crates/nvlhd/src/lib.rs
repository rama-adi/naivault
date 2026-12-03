//! NVLHD ("NaiVault Hard Disk"): one file holding named object streams and
//! an embedded SQLite index, encrypted as a whole in 4 KiB AES-256-GCM
//! pages.
//!
//! Guides, in the crate's `docs/` directory:
//! - `docs/quickstart.md`: using the API, from creating a container to
//!   maintenance and error handling.
//! - `docs/architecture.md`: how the page layer, the SQLite VFS, streams,
//!   crash recovery and compaction work.
//! - `docs/format.md`: the on-disk format and the threat model.
//!
//! Runnable examples live in `examples/` (`cargo run --example basic`).
//!
//! ```no_run
//! use nvlhd::{Codec, Container, CreateOptions, Encoded, NewKey, NewObject};
//! # fn main() -> nvlhd::Result<()> {
//! let c = Container::create("x.nvlhd", NewKey::Open, CreateOptions::default())?;
//! c.write(|tx| {
//!     let id = tx.create_object(NewObject { id: None, kind: "image/png", created_at: 0 })?;
//!     tx.put_stream(&id, "image", &Encoded::encode(b"bytes", Codec::Zstd)?)?;
//!     let tag = tx.tag("subject", "landscape")?;
//!     tx.link_tag(&id, &tag, None)?;
//!     Ok(())
//! })?;
//! let page = c.query().text("land").page(0, 100)?;
//! # Ok(()) }
//! ```

mod allocator;
mod check;
mod codec;
mod compact;
mod container;
mod error;
mod lock;
mod model;
mod page_crypto;
mod pages;
mod query;
mod raw_sql;
mod reader;
mod recover;
mod stream;
mod superblock;
mod sys;
mod toc;
mod toc_vfs;

pub use allocator::{Alloc, SEGMENT_PAGES, SMALL_LIMIT};
pub use check::CheckReport;
pub use codec::{
    Codec, Encoded, SEEKABLE_FRAME_SIZE, ZSTD_LEVEL, ZSTD_MAX_LEVEL, content_digest,
};
pub use compact::{CompactStats, PositionedStream};
pub use container::{
    APP_SCHEMA_VERSION_KEY, Container, ContainerStats, CreateOptions, CustomKeyResolver, Header,
    NewKey, OpenOptions, Reader, Tx, Unlock,
};
pub use error::{Error, Result};
pub use lock::LockStrategy;
pub use model::{CollectionInfo, NewObject, NewTag, ObjectInfo, TagInfo, normalize, unix_now};
pub use page_crypto::{KEY_LEN, PAGE_SIZE, PAYLOAD_LEN};
pub use pages::{IoProfile, SyncMode, WalLocation};
pub use query::{CachedCollection, CachedTag, Query, QueryPage, ReadCache, Sort};
pub use raw_sql::{RawExecStmt, RawQueryStmt};
pub use reader::{SeekableStreamReader, StreamReader, ZstdSeekReader};
pub use rusqlite;
pub use stream::{Extent, Placement, StreamInfo};
pub use superblock::{
    APP_ID_LEN, CustomSlotRef, KdfParams, KeySlot, MAGIC, MAX_CUSTOM_META_LEN, MAX_KEY_SLOTS,
    SALT_LEN, SLOT_TAG_LEN, SlotId, SlotInfo, SlotKind, app_id_from_str, derive_kek,
    slot_tag_from_str,
};
pub use zeroize::Zeroizing;
