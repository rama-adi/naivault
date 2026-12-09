//! Streams: an object's named byte sequences (an image, a thumbnail), stored
//! encoded in arena pages and described by `nvlhd_streams` + `nvlhd_extents`.
//!
//! An object's data goes to one of three places:
//!
//! | Data | Where | Why |
//! | --- | --- | --- |
//! | Metadata ([`Tx::put_meta`](crate::Tx::put_meta)) | A `nvlhd_meta` row | Bytes to a few KiB; a page each would waste most of it |
//! | Stream with stored size below [`SMALL_LIMIT`] | A slot in a small-object segment | Small payloads written together sit together, so batch reads hit contiguous runs |
//! | Stream with stored size from [`SMALL_LIMIT`] | Arena extents | No B-tree involvement; range reads touch only the pages they need |
//!
//! The limit applies to the stored (encoded) size. Every stream has a
//! `nvlhd_streams` row, plus one `nvlhd_extents` row per extent of its
//! stored bytes ([`crate::index::toc`]). A stream with no stored bytes (an
//! empty stream written with [`Codec::None`]) has the row and no extents;
//! the zstd codecs store a frame or seek table even for empty input.
//! Compression runs above the page layer, before encryption.
//!
//! Every write runs in a savepoint, so a failed write leaves the previous
//! stream and its pages as they were. There are two paths:
//!
//! - Bytes in memory (`put_stored`, behind [`StreamWrite::bytes`] and
//!   [`StreamWrite::encoded`]): the pages are allocated at once and sealed
//!   and written [`IO_PAGES`] at a time. From 2 MiB, the write splits into
//!   contiguous runs over up to [`PARALLEL_THREADS`] threads (at least
//!   [`PARALLEL_SPAN`] each), while the digest is hashed on the other
//!   cores: BLAKE3 is a tree hash. For [`Codec::None`] the digest of the
//!   stored bytes is the content hash.
//! - Streaming writes ([`StreamWriter`], and [`StreamWrite::reader`], which
//!   copies into one): plain bytes pass through the codec's encoder and the
//!   content hasher [`WRITE_CHUNK`] at a time. Encoded bytes accumulate in
//!   a [`BATCH_BYTES`] buffer that is allocated, sealed and written as it
//!   fills, keeping memory constant. Finishing writes the final batch (into
//!   a small-object segment if the whole stream turned out small), checks
//!   [`Expect`]ations and replaces the old row. Dropping the writer
//!   unfinished rolls back the savepoint, restoring the old row and freeing
//!   the pages taken.
//!
//! Full reads (`read`, `read_into`, `read_encoded`) read straight into the
//! output buffer, split the same way over up to [`PARALLEL_THREADS`]
//! threads with the main thread feeding the tags into the seal in order,
//! and check the seal before decoding. `verify` checks the seal and the
//! digest in [`VERIFY_CHUNK`] pieces.

pub(crate) mod reader;

use std::fmt;
use std::io::{self, Read, Write};

use rusqlite::{Connection, OptionalExtension, params};

use crate::container::tx::{Mark, Tx};
use crate::crypto::page_crypto::{PAYLOAD_LEN, PageBuf, TrailerBuf};
use crate::error::{Error, Result};
use crate::format::codec::custom::SharedBuf;
use crate::format::codec::{
    Codec, EncodeWrite, Encoded, SEEKABLE_FRAME_SIZE, Seal, StreamCodec, TagSink, ZSTD_LEVEL,
    append_seek_table, digest_alongside, plain_hash_of,
};
use crate::ids::ObjectId;
use crate::pages::allocator::{Alloc, Policy, SMALL_LIMIT};
use crate::pages::{Core, IO_PAGES, pages_for};
use crate::time::Timestamp;

/// Where a stream's pages are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Placement {
    /// In runs of pages of its own.
    Extents,
    /// Packed with other small streams in a shared segment.
    Small,
}

impl Placement {
    fn code(self) -> i64 {
        match self {
            Self::Extents => 0,
            Self::Small => 1,
        }
    }

    pub(crate) fn from_code(code: i64) -> Result<Self> {
        match code {
            0 => Ok(Self::Extents),
            1 => Ok(Self::Small),
            _ => Err(Error::corrupt("unknown stream placement")),
        }
    }
}

/// What a stream holds and how it is stored, from
/// [`StreamRef::info`](crate::StreamRef::info), a listing, or the write
/// that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct StreamInfo {
    /// Where its pages are.
    pub placement: Placement,
    /// How its bytes are compressed.
    pub codec: Codec,
    /// Size of the plain (decoded) bytes.
    pub plain_size: u64,
    /// Size of the stored (encoded) bytes.
    pub stored_size: u64,
    /// [`content_digest`](crate::content_digest) of the stored bytes.
    pub digest: [u8; 32],
    /// BLAKE3 of the plain bytes: the same for the same content whatever
    /// the codec, to find content already imported with
    /// [`StreamQuery::content_hash`](crate::StreamQuery::content_hash).
    /// `None` only when the stream was written from bytes already encoded
    /// ([`Encoded::from_parts`]) without one.
    pub content_hash: Option<[u8; 32]>,
    /// The media type the write gave it
    /// ([`StreamWrite::content_type`]), e.g. `image/webp`.
    pub content_type: Option<String>,
    /// When it was written (or what [`StreamWrite::written_at`] said).
    pub written_at: Timestamp,
}

/// One extent of a stream: `page_count` pages from `start_page`, holding
/// the stream's pages from `logical_page` on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    pub logical_page: u64,
    pub start_page: u64,
    pub page_count: u64,
}

/// A stream's row and where its pages are, from one query.
pub(crate) struct Layout {
    pub(crate) sid: i64,
    pub(crate) info: StreamInfo,
    /// See [`Seal`].
    pub(crate) seal: Vec<u8>,
    pub(crate) extents: Vec<Extent>,
}

/// The `nvlhd_streams` columns [`info_from_row`] reads, in order, for
/// a query that names the table `s`.
macro_rules! info_columns {
    () => {
        "s.placement, s.codec, s.plain_size, s.stored_size, s.digest, \
         s.content_hash, s.content_type, s.written_at"
    };
}
pub(crate) use info_columns;

/// [`info_columns!`] as a constant, for `format!`.
pub(crate) const INFO_COLUMNS: &str = info_columns!();

/// The [`info_columns!`] of `nvlhd_streams`, from `at` on.
pub(crate) fn info_from_row(row: &rusqlite::Row<'_>, at: usize) -> Result<StreamInfo> {
    let digest: Vec<u8> = row.get(at + 4)?;
    let content_hash: Option<Vec<u8>> = row.get(at + 5)?;
    let hash = |bytes: Vec<u8>, what: &str| {
        <[u8; 32]>::try_from(bytes).map_err(|_| Error::corrupt(format!("stream {what} length")))
    };
    let codec = match row.get_ref(at + 1)? {
        rusqlite::types::ValueRef::Text(name) => Codec::from_sql(
            std::str::from_utf8(name).map_err(|_| Error::corrupt("stream codec name"))?,
        )?,
        _ => return Err(Error::corrupt("stream codec is not a name")),
    };
    Ok(StreamInfo {
        placement: Placement::from_code(row.get(at)?)?,
        codec,
        plain_size: row.get::<_, i64>(at + 2)? as u64,
        stored_size: row.get::<_, i64>(at + 3)? as u64,
        digest: hash(digest, "digest")?,
        content_hash: content_hash
            .map(|bytes| hash(bytes, "content hash"))
            .transpose()?,
        content_type: row.get(at + 6)?,
        written_at: row.get(at + 7)?,
    })
}

/// What a stream write must turn out to be, checked before it replaces
/// anything: see [`StreamWrite::expect`]. A write that does not match
/// fails with [`Error::ContentMismatch`] and changes nothing.
///
/// ```
/// # use nvlhd::Expect;
/// # let hash = [0_u8; 32];
/// let expect = Expect::content_hash(hash).size(1234);
/// let size_only = Expect::new().size(1234);
/// # let _ = (expect, size_only);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[must_use]
pub struct Expect {
    content_hash: Option<[u8; 32]>,
    size: Option<u64>,
}

impl Expect {
    /// Expects nothing; add expectations with the other methods.
    pub const fn new() -> Self {
        Self {
            content_hash: None,
            size: None,
        }
    }

    /// Expects the plain bytes to have this BLAKE3 hash
    /// ([`StreamInfo::content_hash`]), e.g. one the uploader sent along.
    pub const fn content_hash(hash: [u8; 32]) -> Self {
        Self {
            content_hash: Some(hash),
            size: None,
        }
    }

    /// Also expects exactly `plain_size` plain bytes.
    pub const fn size(mut self, plain_size: u64) -> Self {
        self.size = Some(plain_size);
        self
    }

    fn check_size(&self, plain_size: u64) -> Result<()> {
        match self.size {
            Some(size) if size != plain_size => Err(Error::ContentMismatch("plain size")),
            _ => Ok(()),
        }
    }

    fn check_hash(&self, content_hash: Option<[u8; 32]>) -> Result<()> {
        match self.content_hash {
            Some(hash) if content_hash != Some(hash) => Err(Error::ContentMismatch("content hash")),
            _ => Ok(()),
        }
    }
}

/// The attributes a write gives its stream, besides the bytes.
#[derive(Debug, Clone, Default)]
struct Attrs {
    content_type: Option<String>,
    written_at: Option<Timestamp>,
    expect: Expect,
}

/// A stream write, from [`Tx::write_stream`]: set its attributes, then
/// write it with one of [`Self::bytes`], [`Self::encoded`],
/// [`Self::reader`] or [`Self::writer`]. Any previous stream of that name
/// is replaced (its pages are freed when the transaction commits).
///
/// A write that fails changes nothing: the previous stream stays, and the
/// transaction can carry on and commit.
#[must_use = "a stream write does nothing until bytes, encoded, reader or writer runs"]
pub struct StreamWrite<'t, 'c> {
    tx: &'t mut Tx<'c>,
    object: &'t ObjectId,
    name: &'t str,
    alloc: Alloc,
    attrs: Attrs,
}

impl fmt::Debug for StreamWrite<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamWrite")
            .field("object", &self.object)
            .field("name", &self.name)
            .field("alloc", &self.alloc)
            .field("content_type", &self.attrs.content_type)
            .field("written_at", &self.attrs.written_at)
            .field("expect", &self.attrs.expect)
            .finish_non_exhaustive()
    }
}

impl<'t, 'c> StreamWrite<'t, 'c> {
    /// Where to put the stream's pages (default [`Alloc::BestFit`]).
    pub fn alloc(mut self, alloc: Alloc) -> Self {
        self.alloc = alloc;
        self
    }

    /// The stream's media type, e.g. `image/webp`, kept in
    /// [`StreamInfo::content_type`] for serving it.
    pub fn content_type(mut self, content_type: impl Into<String>) -> Self {
        self.attrs.content_type = Some(content_type.into());
        self
    }

    /// When the stream was written (default: now), e.g. to keep the time
    /// of an import's source.
    pub fn written_at(mut self, at: Timestamp) -> Self {
        self.attrs.written_at = Some(at);
        self
    }

    /// What the plain bytes must turn out to be: see [`Expect`]. Checked
    /// once every byte is in, before the previous stream is replaced.
    pub fn expect(mut self, expect: Expect) -> Self {
        self.attrs.expect = expect;
        self
    }

    /// Writes `plain` encoded with exactly `codec`.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if the object does not exist,
    /// [`Error::ContentMismatch`] if [`Self::expect`] does not hold,
    /// [`Error::Invalid`] for a [`Codec::Custom`] not registered with
    /// [`Options::codec`](crate::Options::codec), or an I/O error. The
    /// previous stream stays either way.
    pub fn bytes(self, plain: &[u8], codec: Codec) -> Result<StreamInfo> {
        if codec == Codec::None {
            let Self {
                tx,
                object,
                name,
                alloc,
                attrs,
            } = self;
            return tx.savepoint(|tx| {
                let (oid, policy) = tx.resolve_stream(object, name, alloc)?;
                tx.put_stored(oid, name, Stored::plain(plain), policy, &attrs)
            });
        }
        let encoded = match self.tx.c.core.codecs.for_write(codec)? {
            Some(custom) => Encoded::encode_with(plain, &**custom)?,
            None => Encoded::encode(plain, codec)?,
        };
        self.encoded(&encoded)
    }

    /// Writes bytes already encoded, e.g. compressed off the writer's
    /// thread or copied from another store.
    ///
    /// # Errors
    ///
    /// As for [`Self::bytes`].
    pub fn encoded(self, data: &Encoded) -> Result<StreamInfo> {
        let Self {
            tx,
            object,
            name,
            alloc,
            attrs,
        } = self;
        tx.c.core.codecs.for_write(data.codec())?;
        tx.savepoint(|tx| {
            let (oid, policy) = tx.resolve_stream(object, name, alloc)?;
            let stored = Stored {
                bytes: data.as_bytes(),
                codec: data.codec(),
                plain_size: data.plain_size(),
                content_hash: data.known_content_hash(),
            };
            tx.put_stored(oid, name, stored, policy, &attrs)
        })
    }

    /// Writes everything `reader` yields, encoding it with `codec` on the
    /// fly in constant memory (about 2 MiB): for payloads too large to
    /// hold in memory. The same as copying it into a [`Self::writer`].
    ///
    /// # Errors
    ///
    /// As for [`Self::bytes`], and any error `reader` returns.
    pub fn reader(self, mut reader: impl Read, codec: Codec) -> Result<StreamInfo> {
        let mut writer = self.writer(codec)?;
        let mut buf = vec![0_u8; WRITE_CHUNK];
        loop {
            let read = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error.into()),
            };
            writer.push(&buf[..read])?;
        }
        writer.finish()
    }

    /// A [`StreamWriter`] to push the plain bytes into, encoding them with
    /// `codec` in constant memory, for bytes that arrive a piece at a time
    /// (an upload, an encoder's output).
    ///
    /// ```no_run
    /// # use nvlhd::{Codec, ObjectId, Tx};
    /// # use std::io::Write;
    /// # fn f(tx: &mut Tx<'_>, id: &ObjectId, chunks: &[&[u8]]) -> nvlhd::Result<()> {
    /// let mut writer = tx.write_stream(id, "video").content_type("video/mp4").writer(Codec::ZstdSeekable)?;
    /// for chunk in chunks {
    ///     writer.write_all(chunk)?;
    /// }
    /// let info = writer.finish()?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] if the object does not exist; [`Error::Invalid`]
    /// for a [`Codec::Custom`] not registered with
    /// [`Options::codec`](crate::Options::codec).
    pub fn writer(self, codec: Codec) -> Result<StreamWriter<'t, 'c>> {
        let Self {
            tx,
            object,
            name,
            alloc,
            attrs,
        } = self;
        let encoder = Encoder::new(codec, tx.c.core.codecs.for_write(codec)?.map(|c| &**c))?;
        let (oid, policy) = tx.resolve_stream(object, name, alloc)?;
        let mark = tx.begin_savepoint()?;
        Ok(StreamWriter {
            tx,
            object,
            name,
            oid,
            attrs,
            mark: Some(mark),
            codec,
            encoder,
            plain_hasher: (codec != Codec::None).then(blake3::Hasher::new),
            plain_size: 0,
            sink: Sink::new(policy),
            failed: false,
        })
    }
}

/// Plain bytes go into a [`StreamWriter`] at most this many at a time, so
/// an encoder's output stays small however large a write is.
const WRITE_CHUNK: usize = 256 * 1024;

/// Stored bytes are written to pages this many at a time.
const BATCH_BYTES: usize = IO_PAGES * PAYLOAD_LEN;

/// A stream being written a piece at a time, from [`StreamWrite::writer`]:
/// write the plain bytes with [`std::io::Write`], then [`Self::finish`].
///
/// Memory stays constant whatever the codec or size: bytes are encoded and
/// sealed into pages about 1 MiB at a time.
///
/// Until it finishes the previous stream of that name stays as it was.
/// Dropping the writer, or [`Self::abort`], discards what was written and
/// returns its pages. While it is open it borrows the transaction, so the
/// transaction cannot commit with a stream half written.
#[must_use = "a stream writer discards what it was given unless `finish` is called"]
pub struct StreamWriter<'t, 'c> {
    tx: &'t mut Tx<'c>,
    object: &'t ObjectId,
    name: &'t str,
    oid: i64,
    attrs: Attrs,
    /// The savepoint the write runs in; `None` once it is released or
    /// rolled back.
    mark: Option<Mark>,
    codec: Codec,
    encoder: Encoder,
    /// BLAKE3 of the plain bytes, for compressed codecs (for
    /// [`Codec::None`] it is the digest of the stored bytes).
    plain_hasher: Option<blake3::Hasher>,
    plain_size: u64,
    sink: Sink,
    /// A write failed: the stream cannot be finished.
    failed: bool,
}

impl fmt::Debug for StreamWriter<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamWriter")
            .field("object", &self.object)
            .field("name", &self.name)
            .field("codec", &self.codec)
            .field("plain_size", &self.plain_size)
            .field("stored_size", &self.sink.stored_size())
            .field("content_type", &self.attrs.content_type)
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl StreamWriter<'_, '_> {
    /// The stream's media type, as [`StreamWrite::content_type`]; can be
    /// set until the writer finishes (e.g. once the first bytes are
    /// sniffed).
    #[must_use = "dropping the returned writer aborts the write"]
    pub fn content_type(mut self, content_type: impl Into<String>) -> Self {
        self.attrs.content_type = Some(content_type.into());
        self
    }

    /// Sets the media type through a `&mut` borrow; see
    /// [`Self::content_type`].
    pub fn set_content_type(&mut self, content_type: impl Into<String>) {
        self.attrs.content_type = Some(content_type.into());
    }

    /// Plain bytes written so far.
    #[must_use]
    pub fn plain_size(&self) -> u64 {
        self.plain_size
    }

    /// Writes the stream: the last bytes are encoded and written, the
    /// [`Expect`]ations checked, and the previous stream replaced.
    ///
    /// # Errors
    ///
    /// [`Error::ContentMismatch`] if [`StreamWrite::expect`] does not hold,
    /// [`Error::Invalid`] if an earlier write failed, or an I/O error. The
    /// previous stream stays either way.
    pub fn finish(mut self) -> Result<StreamInfo> {
        let result = if self.failed {
            Err(Error::Invalid("an earlier write to the stream failed"))
        } else {
            self.complete()
        };
        let mark = self
            .mark
            .take()
            .expect("an unfinished writer has a savepoint");
        match result {
            Ok(info) => {
                self.tx.release_savepoint()?;
                Ok(info)
            }
            Err(error) => {
                self.tx.rollback_savepoint(mark)?;
                Err(error)
            }
        }
    }

    /// Discards what was written, the same as dropping the writer: the
    /// previous stream stays, and the pages written are returned.
    pub fn abort(self) {}

    /// Encodes `plain` into the stream.
    fn push(&mut self, mut plain: &[u8]) -> Result<()> {
        if self.failed {
            return Err(Error::Invalid("an earlier write to the stream failed"));
        }
        while !plain.is_empty() {
            let take = plain.len().min(WRITE_CHUNK);
            let (chunk, rest) = plain.split_at(take);
            if let Err(error) = self.push_chunk(chunk) {
                self.failed = true;
                return Err(error);
            }
            plain = rest;
        }
        Ok(())
    }

    fn push_chunk(&mut self, chunk: &[u8]) -> Result<()> {
        if let Some(hasher) = &mut self.plain_hasher {
            hasher.update(chunk);
        }
        self.plain_size += chunk.len() as u64;
        let Self {
            tx, encoder, sink, ..
        } = self;
        encoder.push(chunk, |stored| sink.push(tx, stored))
    }

    /// Flushes the encoder and the last pages, and records the stream.
    fn complete(&mut self) -> Result<StreamInfo> {
        let encoder = std::mem::replace(&mut self.encoder, Encoder::Plain);
        let Self { tx, sink, .. } = self;
        encoder.finish(|stored| sink.push(tx, stored))?;
        let written = self.sink.finish(self.tx)?;
        let content_hash = match self.plain_hasher.take() {
            Some(hasher) => *hasher.finalize().as_bytes(),
            None => written.digest,
        };
        let info = StreamInfo {
            placement: written.placement,
            codec: self.codec,
            plain_size: self.plain_size,
            stored_size: written.stored_size,
            digest: written.digest,
            content_hash: Some(content_hash),
            content_type: self.attrs.content_type.clone(),
            written_at: self.attrs.written_at.unwrap_or_else(|| self.tx.c.clock.now()),
        };
        self.tx
            .record_stream(self.oid, self.name, &info, &written, &self.attrs.expect)?;
        Ok(info)
    }
}

impl Write for StreamWriter<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let take = buf.len().min(WRITE_CHUNK);
        self.push(&buf[..take]).map_err(into_io)?;
        Ok(take)
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.push(buf).map_err(into_io)
    }

    /// Does nothing: the stream is stored when it finishes, and durable
    /// when the transaction commits.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for StreamWriter<'_, '_> {
    fn drop(&mut self) {
        if let Some(mark) = self.mark.take() {
            let _ = self.tx.rollback_savepoint(mark);
        }
    }
}

/// An [`Error`] as an [`io::Error`], keeping an I/O error as it is.
fn into_io(error: Error) -> io::Error {
    match error {
        Error::Io(error) => error,
        error => io::Error::other(error),
    }
}

/// A [`StreamWriter`]'s codec: plain bytes in, stored bytes out through
/// `emit`.
enum Encoder {
    Plain,
    Zstd(Box<zstd::stream::write::Encoder<'static, Vec<u8>>>),
    Seekable(Box<SeekableEncoder>),
    /// A [`StreamCodec`]'s encoder, writing into `out`.
    Custom {
        encoder: Box<dyn EncodeWrite>,
        out: SharedBuf,
    },
}

struct SeekableEncoder {
    compressor: zstd::bulk::Compressor<'static>,
    /// Plain bytes of the frame being filled.
    frame: Vec<u8>,
    /// The compressed frame.
    out: Vec<u8>,
    /// `(compressed, plain)` size of each frame, for the seek table.
    entries: Vec<(u32, u32)>,
}

impl SeekableEncoder {
    fn flush_frame(&mut self, emit: &mut impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        if self.frame.is_empty() {
            return Ok(());
        }
        self.out.clear();
        self.compressor
            .compress_to_buffer(&self.frame, &mut self.out)
            .map_err(Error::Compression)?;
        let stored_len = u32::try_from(self.out.len())
            .map_err(|_| Error::Invalid("compressed frame too large"))?;
        self.entries.push((stored_len, self.frame.len() as u32));
        self.frame.clear();
        emit(&self.out)
    }
}

impl Encoder {
    /// The encoder for `codec`; `custom` is its implementation for a
    /// [`Codec::Custom`].
    fn new(codec: Codec, custom: Option<&dyn StreamCodec>) -> Result<Self> {
        Ok(match codec {
            Codec::None => Self::Plain,
            Codec::Custom(_) => {
                let custom = custom.ok_or(Error::Invalid(
                    "custom codec not registered with Options::codec",
                ))?;
                let out = SharedBuf::default();
                let encoder = custom
                    .encoder(Box::new(out.clone()))
                    .map_err(Error::Compression)?;
                Self::Custom { encoder, out }
            }
            Codec::Zstd | Codec::ZstdMax => {
                let level = codec.level().unwrap_or(ZSTD_LEVEL);
                let encoder = zstd::stream::write::Encoder::new(Vec::new(), level)
                    .map_err(Error::Compression)?;
                Self::Zstd(Box::new(encoder))
            }
            Codec::ZstdSeekable => Self::Seekable(Box::new(SeekableEncoder {
                compressor: zstd::bulk::Compressor::new(ZSTD_LEVEL).map_err(Error::Compression)?,
                frame: Vec::with_capacity(SEEKABLE_FRAME_SIZE),
                out: Vec::with_capacity(zstd::zstd_safe::compress_bound(SEEKABLE_FRAME_SIZE)),
                entries: Vec::new(),
            })),
        })
    }

    fn push(&mut self, mut plain: &[u8], mut emit: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        match self {
            Self::Plain => emit(plain),
            Self::Zstd(encoder) => {
                encoder.write_all(plain).map_err(Error::Compression)?;
                let out = encoder.get_mut();
                if out.is_empty() {
                    return Ok(());
                }
                let result = emit(out);
                out.clear();
                result
            }
            Self::Seekable(seekable) => {
                while !plain.is_empty() {
                    let take = (SEEKABLE_FRAME_SIZE - seekable.frame.len()).min(plain.len());
                    seekable.frame.extend_from_slice(&plain[..take]);
                    plain = &plain[take..];
                    if seekable.frame.len() == SEEKABLE_FRAME_SIZE {
                        seekable.flush_frame(&mut emit)?;
                    }
                }
                Ok(())
            }
            Self::Custom { encoder, out } => {
                encoder.write_all(plain).map_err(Error::Compression)?;
                out.drain(emit)
            }
        }
    }

    fn finish(self, mut emit: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        match self {
            Self::Plain => Ok(()),
            Self::Zstd(encoder) => {
                let out = (*encoder).finish().map_err(Error::Compression)?;
                emit(&out)
            }
            Self::Seekable(mut seekable) => {
                seekable.flush_frame(&mut emit)?;
                // Even an empty stream gets its (empty) table.
                let mut table = Vec::with_capacity(seekable.entries.len() * 8 + 17);
                append_seek_table(&mut table, &seekable.entries)?;
                emit(&table)
            }
            Self::Custom { encoder, out } => {
                encoder.finish().map_err(Error::Compression)?;
                out.drain(emit)
            }
        }
    }
}

/// Where a [`StreamWriter`]'s stored bytes go: batched into pages as they
/// come, sealed and hashed on the way.
struct Sink {
    policy: Policy,
    /// Stored bytes not yet in pages, less than [`BATCH_BYTES`].
    pending: Vec<u8>,
    extents: Vec<(u64, u64)>,
    /// [`content_digest`](crate::content_digest) of the stored bytes in
    /// pages.
    hasher: blake3::Hasher,
    seal: Seal,
    /// Stored bytes in pages.
    flushed: u64,
}

/// A stream's stored bytes, written: what its row records.
pub(crate) struct Written {
    placement: Placement,
    stored_size: u64,
    digest: [u8; 32],
    seal: [u8; 32],
    extents: Vec<(u64, u64)>,
}

impl Sink {
    fn new(policy: Policy) -> Self {
        Self {
            policy,
            pending: Vec::new(),
            extents: Vec::new(),
            hasher: blake3::Hasher::new(),
            seal: Seal::new(),
            flushed: 0,
        }
    }

    fn stored_size(&self) -> u64 {
        self.flushed + self.pending.len() as u64
    }

    fn push(&mut self, tx: &mut Tx<'_>, mut stored: &[u8]) -> Result<()> {
        while !stored.is_empty() {
            if self.pending.is_empty() && stored.len() >= BATCH_BYTES {
                // Whole batches go straight to pages.
                let (batch, rest) = stored.split_at(BATCH_BYTES);
                self.write_batch(tx, batch)?;
                stored = rest;
                continue;
            }
            if self.pending.capacity() == 0 {
                self.pending.reserve_exact(BATCH_BYTES);
            }
            let take = (BATCH_BYTES - self.pending.len()).min(stored.len());
            self.pending.extend_from_slice(&stored[..take]);
            stored = &stored[take..];
            if self.pending.len() == BATCH_BYTES {
                let pending = std::mem::take(&mut self.pending);
                let written = self.write_batch(tx, &pending);
                self.pending = pending;
                self.pending.clear();
                written?;
            }
        }
        Ok(())
    }

    /// Allocates pages for `batch`, then seals and writes it.
    fn write_batch(&mut self, tx: &mut Tx<'_>, batch: &[u8]) -> Result<()> {
        let ranges = tx.alloc(pages_for(batch.len()), self.policy)?;
        self.hasher.update(batch);
        let mut offset = 0;
        for &(start, count) in &ranges {
            let take = (count as usize * PAYLOAD_LEN).min(batch.len() - offset);
            tx.c.core.write_payload_with(
                start,
                &batch[offset..offset + take],
                &mut self.seal,
                &mut tx.scratch,
            )?;
            offset += take;
            push_merged_extent(&mut self.extents, start, count);
        }
        self.flushed += batch.len() as u64;
        Ok(())
    }

    /// Writes what is pending: into a shared segment when the whole stream
    /// is small.
    fn finish(&mut self, tx: &mut Tx<'_>) -> Result<Written> {
        let pending = std::mem::take(&mut self.pending);
        let placement = if self.flushed == 0 && !pending.is_empty() && pending.len() < SMALL_LIMIT {
            let pages = pages_for(pending.len());
            let start = tx.alloc_small(pages)?;
            self.hasher.update(&pending);
            tx.c.core
                .write_payload_with(start, &pending, &mut self.seal, &mut tx.scratch)?;
            self.extents.push((start, pages));
            self.flushed += pending.len() as u64;
            Placement::Small
        } else {
            if !pending.is_empty() {
                self.write_batch(tx, &pending)?;
            }
            Placement::Extents
        };
        Ok(Written {
            placement,
            stored_size: self.flushed,
            digest: *self.hasher.finalize().as_bytes(),
            seal: std::mem::replace(&mut self.seal, Seal::new()).finish(),
            extents: std::mem::take(&mut self.extents),
        })
    }
}

/// Stored bytes in memory to write as a stream.
struct Stored<'a> {
    bytes: &'a [u8],
    codec: Codec,
    plain_size: u64,
    /// Of the plain bytes, when known.
    content_hash: Option<[u8; 32]>,
}

impl<'a> Stored<'a> {
    fn plain(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            codec: Codec::None,
            plain_size: bytes.len() as u64,
            content_hash: None,
        }
    }
}

impl<'c> Tx<'c> {
    /// Writes the object's stream `name`; see [`StreamWrite`].
    ///
    /// ```no_run
    /// # use nvlhd::{Codec, ObjectId, Tx};
    /// # fn f(tx: &mut Tx<'_>, id: &ObjectId) -> nvlhd::Result<()> {
    /// tx.write_stream(id, "image").content_type("image/png").bytes(b"...", Codec::Zstd)?;
    /// # Ok(()) }
    /// ```
    pub fn write_stream<'t>(
        &'t mut self,
        object: &'t ObjectId,
        name: &'t str,
    ) -> StreamWrite<'t, 'c> {
        StreamWrite {
            tx: self,
            object,
            name,
            alloc: Alloc::BestFit,
            attrs: Attrs::default(),
        }
    }

    /// Removes a stream; its pages are freed when the transaction commits.
    /// Returns whether it existed.
    ///
    /// # Errors
    ///
    /// Only an I/O error: a missing object or stream is `Ok(false)`.
    pub fn delete_stream(&mut self, object: &ObjectId, name: &str) -> Result<bool> {
        let Some(oid) = self.object_key(object)? else {
            return Ok(false);
        };
        self.delete_stream_by_oid(oid, name)
    }
}

impl Tx<'_> {
    /// The object's key, and `alloc` resolved against the stream being
    /// replaced.
    fn resolve_stream(&self, object: &ObjectId, name: &str, alloc: Alloc) -> Result<(i64, Policy)> {
        let oid = self.require_object(object)?;
        let policy = match alloc {
            Alloc::BestFit => Policy::BestFit,
            Alloc::Front => {
                let first: Option<i64> = self
                    .conn()
                    .prepare_cached(
                        "SELECT e.start_page FROM nvlhd_streams s
                         JOIN nvlhd_extents e ON e.sid = s.sid AND e.logical_page = 0
                         WHERE s.oid = ?1 AND s.name = ?2 AND s.placement = 0",
                    )?
                    .query_row(params![oid, name], |row| row.get(0))
                    .optional()?;
                Policy::LowestBelow(first.map_or(u64::MAX, |page| page as u64))
            }
        };
        Ok((oid, policy))
    }

    /// Writes stored bytes held in memory, over several threads when large.
    fn put_stored(
        &mut self,
        oid: i64,
        name: &str,
        data: Stored<'_>,
        policy: Policy,
        attrs: &Attrs,
    ) -> Result<StreamInfo> {
        let (bytes, codec) = (data.bytes, data.codec);
        attrs.expect.check_size(data.plain_size)?;
        let pages = pages_for(bytes.len());
        let placement = if !bytes.is_empty() && bytes.len() < SMALL_LIMIT {
            Placement::Small
        } else {
            Placement::Extents
        };
        let extents = match placement {
            Placement::Small => vec![(self.alloc_small(pages)?, pages)],
            Placement::Extents => self.alloc(pages, policy)?,
        };
        let layout = extent_list(&extents);
        let core = &self.c.core;
        let scratch = &mut self.scratch;
        // The content digest is hashed while the pages are sealed and written.
        let (digest, seal) =
            digest_alongside(bytes, || write_extents(core, &layout, bytes, scratch))?;
        let content_hash = match (codec, data.content_hash) {
            (Codec::None, _) => Some(digest),
            (_, Some(hash)) => Some(hash),
            // Only hashed when the write must match a hash.
            (_, None) if attrs.expect.content_hash.is_some() => {
                Some(plain_hash_of(bytes, codec, &self.c.core.codecs)?)
            }
            (_, None) => None,
        };
        let info = StreamInfo {
            placement,
            codec,
            plain_size: data.plain_size,
            stored_size: bytes.len() as u64,
            digest,
            content_hash,
            content_type: attrs.content_type.clone(),
            written_at: attrs.written_at.unwrap_or_else(|| self.c.clock.now()),
        };
        let written = Written {
            placement,
            stored_size: info.stored_size,
            digest,
            seal,
            extents,
        };
        self.record_stream(oid, name, &info, &written, &attrs.expect)?;
        Ok(info)
    }

    /// Checks `expect`, then replaces the stream's row with `info`.
    fn record_stream(
        &mut self,
        oid: i64,
        name: &str,
        info: &StreamInfo,
        written: &Written,
        expect: &Expect,
    ) -> Result<()> {
        expect.check_size(info.plain_size)?;
        expect.check_hash(info.content_hash)?;
        self.delete_stream_by_oid(oid, name)?;
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO nvlhd_streams
                (oid, name, placement, codec, plain_size, stored_size, digest, seal,
                 content_hash, content_type, written_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        )?
        .execute(params![
            oid,
            name,
            info.placement.code(),
            info.codec.to_sql(),
            info.plain_size as i64,
            info.stored_size as i64,
            info.digest.as_slice(),
            written.seal.as_slice(),
            info.content_hash.as_ref().map(<[u8; 32]>::as_slice),
            info.content_type,
            info.written_at,
        ])?;
        let sid = conn.last_insert_rowid();
        if let Some(changes) = self.changes() {
            changes.stream(oid);
        }
        self.insert_extents(sid, &written.extents)
    }

    fn insert_extents(&mut self, sid: i64, extents: &[(u64, u64)]) -> Result<()> {
        let mut insert = self.conn().prepare_cached(
            "INSERT INTO nvlhd_extents (sid, logical_page, start_page, page_count)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        let mut logical = 0_u64;
        for &(start, count) in extents {
            insert.execute(params![sid, logical as i64, start as i64, count as i64])?;
            logical += count;
        }
        Ok(())
    }

    fn delete_stream_by_oid(&mut self, oid: i64, name: &str) -> Result<bool> {
        let found: Option<(i64, i64)> = self
            .conn()
            .prepare_cached(
                "SELECT sid, placement FROM nvlhd_streams WHERE oid = ?1 AND name = ?2",
            )?
            .query_row(params![oid, name], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        let Some((sid, placement)) = found else {
            return Ok(false);
        };
        let placement = Placement::from_code(placement)?;
        let extents = {
            let mut stmt = self.conn().prepare_cached(
                "SELECT start_page, page_count FROM nvlhd_extents WHERE sid = ?1",
            )?;
            stmt.query_map(params![sid], |row| {
                Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        for (start, count) in extents {
            self.free_stream_pages(placement, start, count);
        }
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_streams WHERE sid = ?1")?
            .execute(params![sid])?;
        if let Some(changes) = self.changes() {
            changes.stream(oid);
        }
        Ok(true)
    }

    /// Moves an extent-placed stream to lower free addresses (compaction):
    /// its pages are re-encrypted at their new position, nothing else is
    /// touched. Returns whether it moved.
    pub(crate) fn relocate_stream(&mut self, object: &ObjectId, name: &str) -> Result<bool> {
        let Some(layout) = stream_layout_on(self.conn(), object, name)? else {
            return Ok(false);
        };
        if layout.info.placement != Placement::Extents || layout.extents.is_empty() {
            return Ok(false);
        }
        let first = layout.extents[0].start_page;
        let pages = layout.extents.iter().map(|e| e.page_count).sum::<u64>();
        // Only move when the whole stream fits in free space below it.
        let room: i64 = self
            .conn()
            .prepare_cached(
                "SELECT COALESCE(SUM(MIN(page_count, ?1 - start_page)), 0)
                 FROM nvlhd_free WHERE start_page < ?1",
            )?
            .query_row(params![first as i64], |row| row.get(0))?;
        if (room as u64) < pages {
            return Ok(false);
        }
        let targets = self.alloc(pages, Policy::LowestBelow(first))?;
        // Walk the old and new extents together, moving the overlap of each
        // pair: logical pages keep their order.
        let mut old = layout.extents.iter().map(|e| (e.start_page, e.page_count));
        let mut new = targets.iter().copied();
        let (mut from, mut to) = (old.next(), new.next());
        let mut seal = Seal::new();
        while let (Some((from_start, from_left)), Some((to_start, to_left))) = (from, to) {
            let run = from_left.min(to_left);
            self.c.core.move_pages_with(
                from_start,
                to_start,
                run,
                Some(&mut seal),
                &mut self.scratch,
            )?;
            from = if run == from_left {
                old.next()
            } else {
                Some((from_start + run, from_left - run))
            };
            to = if run == to_left {
                new.next()
            } else {
                Some((to_start + run, to_left - run))
            };
        }
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_extents WHERE sid = ?1")?
            .execute(params![layout.sid])?;
        self.conn()
            .prepare_cached("UPDATE nvlhd_streams SET seal = ?2 WHERE sid = ?1")?
            .execute(params![layout.sid, seal.finish().as_slice()])?;
        self.insert_extents(layout.sid, &targets)?;
        for extent in &layout.extents {
            self.free(extent.start_page, extent.page_count);
        }
        Ok(true)
    }
}

/// Moves at least this many bytes per thread when a read or write is
/// split.
const PARALLEL_SPAN: usize = 1 << 20;
/// At most this many threads per read or write.
const PARALLEL_THREADS: usize = 8;

/// How many threads a read or write of `len` bytes is split over.
fn threads_for(len: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(PARALLEL_THREADS)
        .min(len / PARALLEL_SPAN)
}

/// Splits `pieces` (`len` bytes in all) into `threads` contiguous runs of
/// about equal bytes, each with the matching part of `buf`.
fn share_out<B: Buffer>(pieces: Vec<Piece>, mut buf: B, threads: usize) -> Vec<(Vec<Piece>, B)> {
    let share = buf.len().div_ceil(threads);
    let mut groups = Vec::with_capacity(threads);
    let mut pieces = pieces.into_iter().peekable();
    while pieces.peek().is_some() {
        let mut group = Vec::new();
        let mut bytes = 0;
        while let Some(piece) = pieces.next_if(|_| bytes < share) {
            bytes += piece.len;
            group.push(piece);
        }
        let (head, tail) = buf.split(bytes);
        groups.push((group, head));
        buf = tail;
    }
    groups
}

/// Runs `work` on each group on its own thread; returns the page tags each
/// group produced, in order.
fn on_threads<G: Send>(
    groups: Vec<G>,
    work: impl Fn(G, &mut Vec<u8>) -> Result<()> + Sync,
) -> Result<Vec<Vec<u8>>> {
    let work = &work;
    std::thread::scope(|scope| {
        let workers = groups
            .into_iter()
            .map(|group| {
                scope.spawn(move || {
                    let mut tags = Vec::new();
                    work(group, &mut tags).map(|()| tags)
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    })
}

/// A byte buffer a read fills or a write takes from, split front to back.
trait Buffer: Sized {
    fn len(&self) -> usize;
    fn split(self, at: usize) -> (Self, Self);
}

impl Buffer for &[u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }

    fn split(self, at: usize) -> (Self, Self) {
        self.split_at(at)
    }
}

impl Buffer for &mut [u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }

    fn split(self, at: usize) -> (Self, Self) {
        self.split_at_mut(at)
    }
}

/// Reads and opens `group`'s pieces into `out`, in order, reusing one
/// opener and trailer buffer across every piece.
fn read_group(
    core: &Core,
    group: Vec<Piece>,
    mut out: &mut [u8],
    mut tags: Option<&mut (dyn TagSink + '_)>,
) -> Result<()> {
    let mut opener = core.codec.opener();
    let mut trailers: Vec<TrailerBuf> = Vec::new();
    for piece in group {
        let (head, tail) = std::mem::take(&mut out).split_at_mut(piece.len);
        core.read_payload_with(
            piece.start_page,
            piece.offset,
            head,
            tags.as_deref_mut(),
            &mut opener,
            &mut trailers,
        )?;
        out = tail;
    }
    Ok(())
}

/// Allocated `(start, count)` ranges as extents in logical order.
fn extent_list(ranges: &[(u64, u64)]) -> Vec<Extent> {
    let mut logical_page = 0;
    ranges
        .iter()
        .map(|&(start_page, page_count)| {
            let extent = Extent {
                logical_page,
                start_page,
                page_count,
            };
            logical_page += page_count;
            extent
        })
        .collect()
}

/// Seals and writes `bytes` into `extents` (in logical order); returns the
/// stream's seal. Large writes are split over threads, with one reusable
/// scratch buffer per thread.
fn write_extents(
    core: &Core,
    extents: &[Extent],
    bytes: &[u8],
    scratch: &mut Vec<PageBuf>,
) -> Result<[u8; 32]> {
    let pieces = pieces(extents, 0, bytes.len())?;
    let write_group = |group: Vec<Piece>,
                       mut bytes: &[u8],
                       tags: &mut dyn TagSink,
                       scratch: &mut Vec<PageBuf>| {
        for piece in group {
            let (head, tail) = bytes.split_at(piece.len);
            core.write_payload_with(
                piece.start_page + piece.offset / PAYLOAD_LEN as u64,
                head,
                tags,
                scratch,
            )?;
            bytes = tail;
        }
        Ok(())
    };
    let mut seal = Seal::new();
    let threads = threads_for(bytes.len());
    if threads < 2 {
        write_group(pieces, bytes, &mut seal, scratch)?;
    } else {
        if let Some(end_page) = extents.iter().map(|e| e.start_page + e.page_count).max() {
            core.ensure_file_pages(end_page)?;
        }
        let groups = share_out(pieces, bytes, threads);
        for part in on_threads(groups, |(group, bytes), tags| {
            let mut local_scratch = Vec::new();
            write_group(group, bytes, tags, &mut local_scratch)
        })? {
            seal.add(&part);
        }
    }
    Ok(seal.finish())
}

/// A run of stored bytes inside one extent: `len` bytes from `offset`
/// into the payloads of the pages from `start_page`, split at most every
/// [`IO_PAGES`] pages so a parallel read can share them out.
struct Piece {
    start_page: u64,
    offset: u64,
    len: usize,
}

/// The pieces holding `len` stored bytes from `offset`, in order.
fn pieces(extents: &[Extent], offset: u64, len: usize) -> Result<Vec<Piece>> {
    const STEP: u64 = (IO_PAGES * PAYLOAD_LEN) as u64;
    let end = offset + len as u64;
    let mut pieces = Vec::new();
    let mut at = offset;
    for extent in extents {
        let base = extent.logical_page * PAYLOAD_LEN as u64;
        let limit = (extent.logical_page + extent.page_count) * PAYLOAD_LEN as u64;
        if limit <= at || at >= end {
            continue;
        }
        if base > at {
            return Err(Error::corrupt("stream extents are not contiguous"));
        }
        while at < limit.min(end) {
            let within = at - base;
            let to = ((within / STEP + 1) * STEP).min(limit.min(end) - base);
            pieces.push(Piece {
                start_page: extent.start_page,
                offset: within,
                len: (to - within) as usize,
            });
            at = base + to;
        }
    }
    if at < end {
        return Err(Error::corrupt("stream shorter than recorded"));
    }
    Ok(pieces)
}

fn push_merged_extent(extents: &mut Vec<(u64, u64)>, start: u64, count: u64) {
    match extents.last_mut() {
        Some((last_start, last_count)) if *last_start + *last_count == start => {
            *last_count += count;
        }
        _ => extents.push((start, count)),
    }
}

pub(crate) fn stream_layout_on(
    conn: &Connection,
    object: &ObjectId,
    name: &str,
) -> Result<Option<Layout>> {
    let mut stmt = conn.prepare_cached(concat!(
        "SELECT s.sid, ",
        info_columns!(),
        ", s.seal, e.logical_page, e.start_page, e.page_count
         FROM nvlhd_objects o
         JOIN nvlhd_streams s ON s.oid = o.oid
         LEFT JOIN nvlhd_extents e ON e.sid = s.sid
         WHERE o.id = ?1 AND s.name = ?2
         ORDER BY e.logical_page"
    ))?;
    let mut rows = stmt.query(params![object, name])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let mut layout = Layout {
        sid: row.get(0)?,
        info: info_from_row(row, 1)?,
        seal: row.get(9)?,
        extents: Vec::with_capacity(1),
    };
    let mut row = Some(row);
    while let Some(current) = row {
        if let Some(logical_page) = current.get::<_, Option<i64>>(10)? {
            layout.extents.push(Extent {
                logical_page: logical_page as u64,
                start_page: current.get::<_, i64>(11)? as u64,
                page_count: current.get::<_, i64>(12)? as u64,
            });
        }
        row = rows.next()?;
    }
    Ok(Some(layout))
}

pub(crate) fn stream_info_on(
    conn: &Connection,
    object: &ObjectId,
    name: &str,
) -> Result<Option<StreamInfo>> {
    let mut stmt = conn.prepare_cached(concat!(
        "SELECT ",
        info_columns!(),
        " FROM nvlhd_objects o JOIN nvlhd_streams s ON s.oid = o.oid
         WHERE o.id = ?1 AND s.name = ?2"
    ))?;
    let mut rows = stmt.query(params![object, name])?;
    rows.next()?.map(|row| info_from_row(row, 0)).transpose()
}

pub(crate) fn fill_from_extents_on(
    core: &Core,
    extents: &[Extent],
    offset: u64,
    out: &mut [u8],
    seal: Option<&mut Seal>,
) -> Result<()> {
    let pieces = pieces(extents, offset, out.len())?;
    let threads = threads_for(out.len());
    if threads < 2 {
        return read_group(core, pieces, out, seal.map(|seal| seal as &mut dyn TagSink));
    }
    let groups = share_out(pieces, out, threads);
    let tags = on_threads(groups, |(group, out), tags| {
        read_group(core, group, out, Some(tags))
    })?;
    if let Some(seal) = seal {
        for part in tags {
            seal.add(&part);
        }
    }
    Ok(())
}

/// The stream's stored bytes, every page authenticated and checked
/// against the stream's seal.
pub(crate) fn read_stream_on(
    conn: &Connection,
    core: &Core,
    object: &ObjectId,
    name: &str,
) -> Result<Option<(Encoded, StreamInfo)>> {
    let Some(Layout {
        info,
        seal,
        extents,
        ..
    }) = stream_layout_on(conn, object, name)?
    else {
        return Ok(None);
    };
    let mut bytes = vec![0_u8; stored_len(&info)?];
    read_sealed(core, &extents, &seal, &mut bytes)?;
    let encoded = Encoded::from_parts(info.codec, bytes, info.plain_size, info.content_hash)?;
    Ok(Some((encoded, info)))
}

/// The stream's plain bytes into `out`; whether it exists.
pub(crate) fn read_stream_into_on(
    conn: &Connection,
    core: &Core,
    object: &ObjectId,
    name: &str,
    out: &mut Vec<u8>,
) -> Result<bool> {
    out.clear();
    let Some(Layout {
        info,
        seal,
        extents,
        ..
    }) = stream_layout_on(conn, object, name)?
    else {
        return Ok(false);
    };
    // Before reading anything: a custom codec must be at hand.
    core.codecs.for_read(info.codec)?;
    let size = stored_len(&info)?;
    if info.codec == Codec::None {
        out.resize(size, 0);
        if let Err(error) = read_sealed(core, &extents, &seal, out) {
            out.clear();
            return Err(error);
        }
        return Ok(true);
    }
    let mut stored = vec![0_u8; size];
    read_sealed(core, &extents, &seal, &mut stored)?;
    let decoded =
        Encoded::from_parts(info.codec, stored, info.plain_size, None)?.decode_in(&core.codecs)?;
    out.extend_from_slice(&decoded);
    Ok(true)
}

fn stored_len(info: &StreamInfo) -> Result<usize> {
    usize::try_from(info.stored_size).map_err(|_| Error::corrupt("stream size"))
}

fn read_sealed(core: &Core, extents: &[Extent], seal: &[u8], out: &mut [u8]) -> Result<()> {
    let mut read = Seal::new();
    fill_from_extents_on(core, extents, 0, out, Some(&mut read))?;
    if read.finish().as_slice() != seal {
        return Err(Error::corrupt("stream pages do not match its seal"));
    }
    Ok(())
}

/// Bytes read at a time by [`verify_stream_on`]: whole pages, so each
/// page's tag is taken once.
const VERIFY_CHUNK: usize = 4 * IO_PAGES * PAYLOAD_LEN;

/// Reads every page of the stream, a chunk at a time, and checks its seal
/// and content digest. `Ok(false)` if the stream does not exist.
pub(crate) fn verify_stream_on(
    conn: &Connection,
    core: &Core,
    object: &ObjectId,
    name: &str,
) -> Result<bool> {
    let Some(layout) = stream_layout_on(conn, object, name)? else {
        return Ok(false);
    };
    let mut verifier = Verifier::new(&layout);
    verifier.read_rest(core, &layout.extents)?;
    verifier.check()?;
    Ok(true)
}

/// Checks a stream's pages against its seal and content digest as they
/// are read in logical order, whatever pieces they are read in.
pub(crate) struct Verifier {
    /// The next logical page to take in.
    next_page: u64,
    pages: u64,
    stored_size: u64,
    seal: Seal,
    hasher: blake3::Hasher,
    expected_seal: Vec<u8>,
    expected_digest: [u8; 32],
}

impl fmt::Debug for Verifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Verifier")
            .field("next_page", &self.next_page)
            .field("pages", &self.pages)
            .finish_non_exhaustive()
    }
}

impl Verifier {
    pub(crate) fn new(layout: &Layout) -> Self {
        let stored_size = layout.info.stored_size;
        Self {
            next_page: 0,
            pages: stored_size.div_ceil(PAYLOAD_LEN as u64),
            stored_size,
            seal: Seal::new(),
            hasher: blake3::Hasher::new(),
            expected_seal: layout.seal.clone(),
            expected_digest: layout.info.digest,
        }
    }

    /// Takes in the pages from `first_page` on: their tags, one
    /// [`TAG_LEN`](crate::crypto::page_crypto::TAG_LEN) each, and stored bytes.
    /// Pages already taken in are skipped; pages after a gap are ignored
    /// (a later read in order takes them in).
    pub(crate) fn feed(&mut self, first_page: u64, tags: &[u8], bytes: &[u8]) {
        use crate::crypto::page_crypto::TAG_LEN;
        let count = (tags.len() / TAG_LEN) as u64;
        if first_page > self.next_page || first_page + count <= self.next_page {
            return;
        }
        let skip = (self.next_page - first_page) as usize;
        self.seal.add(&tags[skip * TAG_LEN..]);
        let bytes = &bytes[(skip * PAYLOAD_LEN).min(bytes.len())..];
        if bytes.len() >= 1 << 20 {
            self.hasher.update_rayon(bytes);
        } else {
            self.hasher.update(bytes);
        }
        self.next_page = first_page + count;
    }

    /// Reads the pages not taken in yet.
    pub(crate) fn read_rest(&mut self, core: &Core, extents: &[Extent]) -> Result<()> {
        let mut buf = Vec::new();
        let mut tags = Vec::new();
        while self.next_page < self.pages {
            let offset = self.next_page * PAYLOAD_LEN as u64;
            let len = (self.stored_size - offset).min(VERIFY_CHUNK as u64) as usize;
            buf.resize(len, 0);
            tags.clear();
            fill_from_extents_tags(core, extents, offset, &mut buf, &mut tags)?;
            self.feed(self.next_page, &tags, &buf);
        }
        Ok(())
    }

    /// Whether every page was taken in.
    pub(crate) fn is_complete(&self) -> bool {
        self.next_page >= self.pages
    }

    /// Compares what was taken in with the stream's seal and digest.
    pub(crate) fn check(self) -> Result<()> {
        if !self.is_complete() {
            return Err(Error::corrupt("stream not read in full"));
        }
        if self.seal.finish().as_slice() != self.expected_seal {
            return Err(Error::corrupt("stream pages do not match its seal"));
        }
        if *self.hasher.finalize().as_bytes() != self.expected_digest {
            return Err(Error::corrupt("stream bytes do not match its digest"));
        }
        Ok(())
    }
}

/// [`fill_from_extents_on`], collecting each page's tag into `tags` in
/// logical order.
pub(crate) fn fill_from_extents_tags(
    core: &Core,
    extents: &[Extent],
    offset: u64,
    out: &mut [u8],
    tags: &mut Vec<u8>,
) -> Result<()> {
    let pieces = pieces(extents, offset, out.len())?;
    let threads = threads_for(out.len());
    if threads < 2 {
        return read_group(core, pieces, out, Some(tags as &mut dyn TagSink));
    }
    let groups = share_out(pieces, out, threads);
    for part in on_threads(groups, |(group, out), tags| {
        read_group(core, group, out, Some(tags))
    })? {
        tags.extend_from_slice(&part);
    }
    Ok(())
}
