//! Transactions, objects, streams and metadata.
//!
//! Every write runs in a [`Tx`]. [`Container::write`] commits when its body
//! returns `Ok` and rolls back on `Err`. [`Container::transaction`] hands you the
//! `Tx`: [`Tx::commit`] keeps its writes, and [`Tx::rollback`] or dropping it
//! discards them. A `Tx` implements [`ReadOps`], and its reads see its own
//! uncommitted writes.
//!
//! When the body returns your own error type, use [`Container::try_write`]: `?`
//! converts nvlhd errors through your `From<nvlhd::Error>`.
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # const MAX_IMPORT: usize = 64 << 20;
//! # #[derive(Debug)]
//! # enum AppError { Nvlhd(nvlhd::Error), TooBig }
//! # impl From<nvlhd::Error> for AppError {
//! #     fn from(e: nvlhd::Error) -> Self { Self::Nvlhd(e) }
//! # }
//! fn import(c: &mut Container, png: &[u8]) -> Result<ObjectIdBuf, AppError> {
//!     c.try_write(|tx| {
//!         if png.len() > MAX_IMPORT {
//!             return Err(AppError::TooBig); // rolls back
//!         }
//!         let id = tx.create_object("image/png")?;
//!         tx.write_stream(&id, "image").bytes(png, Codec::None)?;
//!         Ok(id)
//!     })
//! }
//! ```
//!
//! # Objects, streams and metadata
//!
//! An object has a kind (a media type or any string you choose), a creation
//! time, named byte streams, and small named metadata blobs.
//! [`Tx::create_object`] takes a kind or a [`NewObject`] for an explicit id or
//! `created_at`.
//!
//! Compression is CPU-bound and needs no container access, so encode large
//! payloads before the transaction, on worker threads if you have many:
//!
//! ```rust,no_run
//! use nvlhd::prelude::*;
//! use nvlhd::NewObject;
//!
//! # let mut c = Container::options().unprotected().create("photos.nvlhd")?;
//! let image = Encoded::compress(&std::fs::read("photo.png")?, Codec::Zstd)?;
//! let thumb = Encoded::plain(std::fs::read("thumb.webp")?);
//!
//! let id = c.write(|tx| {
//!     let id = tx.create_object(NewObject::new("image/png").created_at(Timestamp::now()))?;
//!     tx.write_stream(&id, "image").encoded(&image)?;
//!     tx.write_stream(&id, "thumb").encoded(&thumb)?;
//!     tx.write_stream(&id, "caption").bytes(b"a red barn at dusk", Codec::None)?;
//!     tx.put_meta(&id, "exif", br#"{"camera":"X-T5"}"#, Codec::Zstd)?;
//!     Ok(id)
//! })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! [`Encoded::compress`] keeps the plain bytes if the codec does not shrink
//! them, while [`Encoded::encode`] always uses the codec you ask for. Metadata
//! lives inside the index row; streams live in arena pages. A stream whose
//! stored size is under [`SMALL_LIMIT`](crate::advanced::SMALL_LIMIT) is packed
//! into a shared segment, and larger streams get their own extents.
//!
//! [`Tx::write_stream`] returns a [`StreamWrite`] that ends in one of:
//!
//! - [`bytes`](StreamWrite::bytes): encode with the codec given, then write.
//! - [`encoded`](StreamWrite::encoded): write bytes you already encoded.
//! - [`reader`](StreamWrite::reader): copy from an `impl Read`, in memory
//!   independent of the input's size.
//! - [`writer`](StreamWrite::writer): a [`StreamWriter`] (`io::Write`) to push
//!   bytes into as they arrive. `reader` is a copy into one of these.
//!
//! Each returns the stream's [`StreamInfo`] (codec, plain and stored sizes,
//! placement, stored-bytes digest, plain-bytes BLAKE3 content hash, content
//! type and `written_at`).
//!
//! Before the terminal call you can configure
//! [`content_type`](StreamWrite::content_type),
//! [`written_at`](StreamWrite::written_at) (to preserve a source timestamp on
//! import), [`alloc`](StreamWrite::alloc) and [`expect`](StreamWrite::expect).
//! Passing `expect` rejects the write with [`Error::ContentMismatch`] unless
//! the plain bytes match the expected hash and size:
//!
//! ```rust
//! use std::io::Write;
//! use nvlhd::Expect;
//!
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let id = c.write(|tx| tx.create_object("video/mp4"))?;
//! # let body_chunks = vec![b"frame".to_vec(); 3];
//! # let client_hash = nvlhd::content_digest(&body_chunks.concat());
//! # let client_len = 15;
//! c.write(|tx| {
//!     let mut upload = tx
//!         .write_stream(&id, "video")
//!         .content_type("video/mp4")
//!         .expect(Expect::content_hash(client_hash).size(client_len))
//!         .writer(Codec::ZstdSeekable)?;
//!     for chunk in body_chunks {
//!         upload.write_all(&chunk)?;
//!     }
//!     upload.finish()?; // checks the expectation, then replaces the old stream
//!     Ok(())
//! })?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Every stream write is atomic. If a write fails (due to an I/O error, a
//! failing reader or an unmet expectation), nothing changes and the transaction
//! can continue. A [`StreamWriter`] replaces the stream only when
//! [`finish`](StreamWriter::finish) succeeds; dropping it or calling
//! [`abort`](StreamWriter::abort) frees its pages. Because it borrows `Tx`
//! mutably, you cannot commit with an unfinished stream.
//!
//! Streams record their content hash in an indexed column. To find a duplicate
//! before importing, look it up with
//! [`streams().content_hash(..)`](StreamQuery::content_hash). Identical content
//! is not deduplicated on disk.
//!
//! # Codecs
//!
//! Four codecs are built in:
//!
//! - [`Codec::None`] stores the bytes uncompressed.
//! - [`Codec::Zstd`] is zstd at level [`ZSTD_LEVEL`](crate::advanced::ZSTD_LEVEL).
//! - [`Codec::ZstdMax`] is zstd at level [`ZSTD_MAX_LEVEL`](crate::advanced::ZSTD_MAX_LEVEL).
//! - [`Codec::ZstdSeekable`] is independent zstd frames of
//!   [`SEEKABLE_FRAME_SIZE`](crate::advanced::SEEKABLE_FRAME_SIZE) plain bytes each.
//!
//! Choose `ZstdSeekable` for large streams you read at random (see
//! [`reading`](super::reading) for seeking costs).
//!
//! To bring your own, implement [`StreamCodec`], register it with
//! [`Options::codec`], and write with [`Codec::Custom`]. Every write and read
//! path of that container uses it, [`Reader`]s and [`StreamReader`]s included.
//!
//! ```rust
//! use std::io::{self, BufRead, Read, Write};
//! use std::sync::Arc;
//! use nvlhd::{CodecName, EncodeWrite, StreamCodec};
//! # use nvlhd::prelude::*;
//!
//! /// Flips every bit: a stand-in for LZ4, Brotli and the like.
//! #[derive(Debug)]
//! struct Flip;
//!
//! const FLIP: CodecName = CodecName::new("flip-v1"); // stored with each stream: never change it
//!
//! struct FlipWriter<'w>(Box<dyn Write + Send + 'w>);
//! impl Write for FlipWriter<'_> {
//!     fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
//!         let flipped: Vec<u8> = buf.iter().map(|b| !b).collect();
//!         self.0.write_all(&flipped)?;
//!         Ok(buf.len())
//!     }
//!     fn flush(&mut self) -> io::Result<()> { self.0.flush() }
//! }
//! impl EncodeWrite for FlipWriter<'_> {
//!     fn finish(mut self: Box<Self>) -> io::Result<()> { self.0.flush() }
//! }
//!
//! struct FlipReader<'r>(Box<dyn BufRead + Send + 'r>);
//! impl Read for FlipReader<'_> {
//!     fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
//!         let n = self.0.read(out)?;
//!         out[..n].iter_mut().for_each(|b| *b = !*b);
//!         Ok(n)
//!     }
//! }
//!
//! impl StreamCodec for Flip {
//!     fn name(&self) -> CodecName { FLIP }
//!     fn encoder<'w>(&self, out: Box<dyn Write + Send + 'w>) -> io::Result<Box<dyn EncodeWrite + 'w>> {
//!         Ok(Box::new(FlipWriter(out)))
//!     }
//!     fn decoder<'r>(&self, input: Box<dyn BufRead + Send + 'r>) -> io::Result<Box<dyn Read + Send + 'r>> {
//!         Ok(Box::new(FlipReader(input)))
//!     }
//! }
//!
//! # let dir = tempfile::tempdir()?;
//! # let path = dir.path().join("c.nvlhd");
//! let mut c = Container::options().codec(Arc::new(Flip)).unprotected().create(&path)?;
//! let id = c.write(|tx| {
//!     let id = tx.create_object("text/plain")?;
//!     tx.write_stream(&id, "body").bytes(b"hello", Codec::Custom(FLIP))?;
//!     Ok(id)
//! })?;
//! assert_eq!(c.stream(&id, "body").read()?.as_deref(), Some(&b"hello"[..]));
//!
//! // Encode ahead of a write, outside any container.
//! let encoded = Encoded::encode_with(b"hello", &Flip)?;
//! assert_eq!(encoded.codec(), Codec::Custom(FLIP));
//! # drop(c);
//! # let c = Container::options().open(&path)?;
//! # assert!(matches!(c.stream(&id, "body").read(), Err(nvlhd::Error::CodecUnavailable(_))));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! The codec's name is stored with each stream, so include a version in it and
//! never rename it. Writing with an unregistered custom codec returns
//! [`Error::Invalid`].
//!
//! A container still opens even if it holds streams in a codec you did not
//! register. Decoding those streams fails with [`Error::CodecUnavailable`],
//! while [`read_encoded`](StreamRef::read_encoded),
//! [`verify`](StreamRef::verify), checks, compaction, backups and rekeying all
//! still work because none of them decode.
//!
//! # Commit cost and durability
//!
//! Each commit syncs the index log once, plus once more if it wrote streams,
//! whose pages must reach storage first. Batch imports: encode up front, then
//! commit tens to hundreds of objects per transaction.
//!
//! For commits you can afford to lose in a crash (view counts, UI state), set
//! [`Durability::Deferred`] to skip the log sync:
//!
//! ```rust
//! use nvlhd::Durability;
//!
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let id = c.write(|tx| tx.create_object("image/png"))?;
//! c.write(|tx| {
//!     tx.durability(Durability::Deferred);
//!     tx.put_meta(&id, "last_viewed", b"1700000000", Codec::None)
//! })?;
//! c.sync()?; // every commit so far is now durable
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! A deferred commit is visible to every handle at once. A crash can lose it
//! (along with any other deferred commits since the last sync), but cannot
//! corrupt the container: stream pages still reach storage before the commit
//! that references them, and freed pages are not reused until the log is
//! synced. The next immediate commit, [`Container::sync`], a checkpoint or a
//! clean close makes all pending deferred commits durable.
//!
//! # Update and delete
//!
//! Writing a stream again puts the new bytes on fresh pages; the old pages are
//! freed when the transaction commits. [`Tx::delete_stream`] and
//! [`Tx::delete_meta`] remove one each. [`Tx::delete_object`] removes the
//! object with its streams, metadata and links. Tags stay; call
//! [`Tx::delete_orphaned_tags`] in the same transaction to drop the tags that
//! lost links during it and now have none:
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let id = c.write(|tx| tx.create_object("image/png"))?;
//! c.write(|tx| {
//!     tx.delete_object(&id)?;
//!     tx.delete_orphaned_tags()?;
//!     Ok(())
//! })?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! # Clocks and ids
//!
//! Rows written without a time take it from the container's [`Clock`], and rows
//! written without an id take one from its [`IdGenerator`]. The defaults are
//! [`SystemClock`] and [`UuidV7`]. Neither is stored in the file, so pass yours
//! on every open.
//!
//! ```rust
//! use nvlhd::{Container, Entity, IdGenerator, ManualClock, MemoryStorage, ReadOps, Timestamp};
//!
//! #[derive(Debug)]
//! struct Prefixed;
//!
//! impl IdGenerator for Prefixed {
//!     fn new_id(&self, kind: Entity) -> String {
//!         format!("{kind}_{}", uuid::Uuid::now_v7().simple())
//!     }
//! }
//!
//! let clock = ManualClock::new(Timestamp::from_unix_secs(1_700_000_000));
//! let mut c = Container::options()
//!     .unprotected()
//!     .clock(clock.clone()) // keep a clone to move time forward
//!     .ids(Prefixed)
//!     .create(MemoryStorage::new())?;
//! let id = c.write(|tx| tx.create_object("text/plain"))?;
//! assert!(id.as_str().starts_with("object_"));
//! clock.advance(std::time::Duration::from_secs(60));
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Randomness is not pluggable: page nonces and generated keys always come from
//! the operating system.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
