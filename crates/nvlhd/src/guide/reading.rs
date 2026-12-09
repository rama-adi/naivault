//! Reading streams and metadata, and listing streams.
//!
//! [`ReadOps::stream`] names a stream as a [`StreamRef`]; its methods read it.
//!
//! ```rust
//! use std::io::{Read, Seek, SeekFrom};
//!
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let id = c.write(|tx| {
//! #     let id = tx.create_object("image/png")?;
//! #     for name in ["image", "thumb", "video"] {
//! #         tx.write_stream(&id, name).bytes(&[7; 8192], Codec::None)?;
//! #     }
//! #     tx.put_meta(&id, "exif", b"{}", Codec::None)?;
//! #     Ok(id)
//! # })?;
//! // Whole stream, verified and decoded. None if there is no such stream.
//! let png: Option<Vec<u8>> = c.stream(&id, "image").read()?;
//!
//! // The same into a buffer you reuse; false if missing.
//! let mut buf = Vec::new();
//! c.stream(&id, "image").read_into(&mut buf)?;
//!
//! // A byte range of the plain bytes, clamped to the stream.
//! let head = c.stream(&id, "video").read_range(..1024)?;
//!
//! // Read + BufRead + Seek, for every codec.
//! let mut reader = c.stream(&id, "thumb").open()?.expect("written above");
//! reader.seek(SeekFrom::Start(64))?;
//! let mut chunk = [0u8; 256];
//! reader.read_exact(&mut chunk)?;
//!
//! // Positional reads through &self: one reader in an Arc serves concurrent
//! // range requests.
//! let shared = std::sync::Arc::new(c.stream(&id, "video").open()?.expect("written above"));
//! let n = shared.read_at(&mut chunk, 4096)?;
//!
//! let info = c.stream(&id, "image").info()?;          // StreamInfo, no data read
//! c.stream(&id, "image").verify()?;                   // whole-stream check, constant memory
//! let stored = c.stream(&id, "image").read_encoded()?; // to copy without re-encoding
//! let exif: Option<Vec<u8>> = c.meta(&id, "exif")?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A [`StreamReader`] is `Send + Sync + 'static`. You can move it to another
//! thread and let it outlive the handle that opened it. Its pages stay pinned
//! until it drops, so concurrent writes and compaction never overwrite them.
//! Call [`read_ahead_pages`](StreamReader::read_ahead_pages) to tune its read
//! window.
//!
//! Seeking cost depends on the codec. [`Codec::None`] and
//! [`Codec::ZstdSeekable`] jump directly to the page or frame holding the
//! target offset. [`Codec::Zstd`], [`Codec::ZstdMax`] and custom codecs decode
//! forward to the target, restarting from the beginning when seeking backwards.
//! The same applies to [`read_range`](StreamRef::read_range) and
//! [`read_at`](StreamReader::read_at).
//!
//! # What is checked
//!
//! Every page read is authenticated. A stream also carries a seal (a SHA-256
//! over its pages' authentication tags), which catches an older page put back
//! in place, and a stored-bytes digest ([`StreamInfo::digest`]).
//!
//! | Read | Pages | Seal | Digest |
//! | --- | --- | --- | --- |
//! | [`read_range`](StreamRef::read_range), [`StreamReader::read_at`] | Yes | No | No |
//! | [`read`](StreamRef::read), [`read_into`](StreamRef::read_into), [`read_encoded`](StreamRef::read_encoded) | Yes | Yes | No |
//! | [`verify`](StreamRef::verify), in-order [`StreamReader`] | Yes | Yes | Yes |
//!
//! A [`StreamReader`] checks the seal and digest when you read it in order
//! from the start. On a mismatch, the read of the last byte fails with
//! `io::ErrorKind::InvalidData` instead of returning EOF. Once the stream
//! checks out, [`is_verified`](StreamReader::is_verified) returns `true`. A
//! seek that changes the position, or any call to `read_at`, stops this check.
//!
//! Call [`verify`](StreamRef::verify) when you need a full check after range
//! or positional reads.
//!
//! # Listing streams
//!
//! [`ReadOps::streams`] returns a [`StreamQuery`], filtered by object, name,
//! name prefix, codec, content hash or content type, and ending in:
//!
//! - [`fetch`](StreamQuery::fetch) or [`first`](StreamQuery::first);
//! - [`page`](StreamQuery::page): a [`StreamPage`] of up to
//!   [`STREAM_PAGE_SIZE`] entries by default, and a cursor for
//!   [`after`](StreamQuery::after);
//! - [`for_each`](StreamQuery::for_each): one row at a time, for listings too
//!   large for a `Vec`;
//! - [`totals`](StreamQuery::totals): counts and byte totals, ignoring limit
//!   and cursor.
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! let mut query = c.streams().name_prefix("thumb/").limit(500);
//! loop {
//!     let page = query.page()?;
//!     for entry in &page.entries { /* ... */ }
//!     let Some(next) = page.next else { break };
//!     query = query.after(&next);
//! }
//! # Ok::<(), nvlhd::Error>(())
//! ```

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
