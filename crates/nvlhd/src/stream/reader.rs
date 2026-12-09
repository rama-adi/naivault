//! [`StreamReader`]: a detached `Read + BufRead + Seek` over a stream's
//! plain bytes, with positional reads ([`StreamReader::read_at`]) and
//! verification of the whole stream as it is read in order.
//!
//! A reader pins its stream's pages in [`Core`]: if a write deletes,
//! rewrites or compacts the stream while the reader is open (even on
//! another thread), the freed pages are not reused until the reader drops.
//! It owns an `Arc<Core>`, so it is `'static + Send + Sync` and outlives
//! the handle that opened it.
//!
//! # Seeking
//!
//! A reader reads and seeks over plain bytes. For [`Codec::None`], plain
//! offset `o` maps to stored page `o / 4064` at byte `o % 4064`. Each read
//! loads a window of up to `read_ahead_pages` pages (64 locally, 256 under
//! [`IoProfile::Network`](crate::IoProfile::Network)), capped at the extent
//! end, using one read (vectored with trailers in a side buffer, or
//! contiguous on Windows and network shares) and decrypts the payloads in
//! place. A seek alone does no I/O. [`Codec::ZstdSeekable`] looks up the
//! target frame in the seek table and decodes only that frame. Single-frame
//! zstd and custom codecs decode forward, restarting from the beginning to
//! seek backwards.
//!
//! Positional reads ([`StreamReader::read_at`], and `read_range` on top)
//! leave the position alone, so one reader in an `Arc` serves concurrent
//! range requests: [`Codec::None`] reads only the pages in the range
//! straight into the caller's buffer, `ZstdSeekable` decodes the frames
//! holding it and keeps the last, and single-frame codecs keep a second
//! decoder behind a lock that moves forward from the previous `read_at`.
//!
//! # Verification
//!
//! When read in order from the start, a reader verifies the whole stream as
//! it goes. Each decrypted window passes its tags and bytes to a verifier
//! that consumes pages in logical order (skipping already-seen pages and
//! ignoring ahead-of-order windows such as an upfront seek-table read).
//! Once the last plain byte is read, it reads any remaining unvisited pages
//! (such as a seek table or frame epilogue) and checks the seal and digest.
//! A mismatch fails that read with [`io::ErrorKind::InvalidData`] instead
//! of returning EOF. A seek that changes the position, or a positional
//! read, turns the verifier off; every page read is still authenticated.

use std::fmt;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::crypto::page_crypto::PAYLOAD_LEN;
use crate::error::{Error, Result};
use crate::format::codec::{
    Codec, SEEKABLE_FOOTER_LEN, SEEKABLE_FOOTER_MAGIC, StreamCodec, TagSink,
};
use crate::pages::{Core, PageSpan, PinId};
use crate::stream::{Extent, Layout, StreamInfo, Verifier, fill_from_extents_on};

/// A stream's plain bytes as `Read + BufRead + Seek`, from
/// [`StreamRef::open`](crate::StreamRef::open). It owns what it needs, so
/// it can move to another thread and outlive the borrow of the handle that
/// opened it, while the container keeps reading and writing. It is `Sync`
/// too: share one (in an `Arc`) between threads that read it with
/// [`Self::read_at`]. Like a [`Reader`](crate::Reader), it keeps the
/// container's file open until it drops.
///
/// Every codec reads as plain bytes. Seeking is cheap for [`Codec::None`]
/// and [`Codec::ZstdSeekable`] (only the frame holding the position is
/// decompressed); for [`Codec::Zstd`], [`Codec::ZstdMax`] and a
/// [`Codec::Custom`] a seek decodes up to its target, from the start when
/// it goes backwards.
///
/// # Verification
///
/// Each page is authenticated as it is read. On top of that, a reader that
/// reads in order from the start checks the whole stream as it goes: its
/// seal (that the pages are exactly the ones the last write committed) and
/// its content digest. When the last byte is read, a mismatch fails the
/// read with [`io::ErrorKind::InvalidData`] instead of ending it, and
/// [`Self::is_verified`] turns true once the stream checked out. A seek
/// that moves the position, or a [`Self::read_at`], stops the check: the
/// reader then authenticates pages only.
pub struct StreamReader {
    info: StreamInfo,
    stored: Arc<StoredPages>,
    /// The frames of a [`Codec::ZstdSeekable`] stream (empty otherwise).
    frames: Arc<[Frame]>,
    /// The implementation of a [`Codec::Custom`] stream's codec.
    custom: Option<Arc<dyn StreamCodec>>,
    /// The sequential reader: `Read`, `BufRead` and `Seek`.
    body: Body,
    check: Check,
    /// A positional read ran: the sequential check stops.
    positional: AtomicBool,
    /// The frame [`Self::read_at`] decompressed last.
    frame_cache: Mutex<Option<(usize, Arc<Vec<u8>>)>>,
    /// [`Self::read_at`]'s own decoder for a stream decoded in order (a
    /// single-frame zstd stream or a custom codec's).
    decoding_at: Mutex<Option<Body>>,
}

/// Where the sequential check of the whole stream stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// Reading in order from the start: pages are being taken in.
    Running,
    /// Read to the end in order, and it matched.
    Verified,
    /// Read to the end in order, and it did not match.
    Failed,
    /// Stopped by a seek or a positional read.
    Off,
}

enum Body {
    Plain(PageReader),
    Frames(FrameReader),
    Zstd(Decoding<ZstdSource>),
    Custom(Decoding<CustomSource>),
}

impl Body {
    /// Runs `f` on the page reader the sequential reads go through.
    fn with_pages<R>(&mut self, f: impl FnOnce(&mut PageReader) -> R) -> Option<R> {
        match self {
            Self::Plain(reader) => Some(f(reader)),
            Self::Frames(reader) => Some(f(&mut reader.inner)),
            Self::Zstd(reader) => reader.source.with_pages(f),
            Self::Custom(reader) => reader.source.with_pages(f),
        }
    }

    fn position(&self) -> u64 {
        match self {
            Self::Plain(reader) => reader.pos,
            Self::Frames(reader) => reader.pos,
            Self::Zstd(reader) => reader.pos,
            Self::Custom(reader) => reader.pos,
        }
    }
}

impl BufRead for Body {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        match self {
            Self::Plain(reader) => reader.fill_buf(),
            Self::Frames(reader) => reader.fill_buf(),
            Self::Zstd(reader) => reader.fill_buf(),
            Self::Custom(reader) => reader.fill_buf(),
        }
    }

    fn consume(&mut self, amount: usize) {
        match self {
            Self::Plain(reader) => reader.consume(amount),
            Self::Frames(reader) => reader.consume(amount),
            Self::Zstd(reader) => reader.consume(amount),
            Self::Custom(reader) => reader.consume(amount),
        }
    }
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        read_buffered(self, out)
    }
}

impl Seek for Body {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Plain(reader) => reader.seek(to),
            Self::Frames(reader) => reader.seek(to),
            Self::Zstd(reader) => reader.seek(to),
            Self::Custom(reader) => reader.seek(to),
        }
    }
}

impl StreamReader {
    pub(crate) fn open(core: Arc<Core>, layout: Layout) -> Result<Self> {
        let custom = core.codecs.for_read(layout.info.codec)?.cloned();
        let verifier = Verifier::new(&layout);
        let Layout { info, extents, .. } = layout;
        let stored = Arc::new(StoredPages::new(core, &info, extents));
        let mut pages = PageReader::new(stored.clone(), Some(verifier));
        let mut frames: Arc<[Frame]> = Arc::new([]);
        let body = match info.codec {
            Codec::None => Body::Plain(pages),
            Codec::ZstdSeekable => {
                frames = read_seek_table(&mut pages, info.plain_size)?.into();
                Body::Frames(FrameReader::new(pages, frames.clone(), info.plain_size)?)
            }
            _ => decoding(pages, info.plain_size, custom.as_ref())?,
        };
        Ok(Self {
            info,
            stored,
            frames,
            custom,
            body,
            check: Check::Running,
            positional: AtomicBool::new(false),
            frame_cache: Mutex::new(None),
            decoding_at: Mutex::new(None),
        })
    }

    /// The stream's codec, sizes, hashes and attributes.
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// The plain size in bytes.
    pub fn len(&self) -> u64 {
        self.info.plain_size
    }

    /// Whether the stream has no plain bytes.
    pub fn is_empty(&self) -> bool {
        self.info.plain_size == 0
    }

    /// Whether the whole stream was read in order and matched its seal and
    /// content digest: see [Verification](Self#verification).
    pub fn is_verified(&self) -> bool {
        self.check == Check::Verified
    }

    /// How many pages each sequential read from disk decrypts at once
    /// (clamped to `1..=1024`, 4 KiB to 4 MiB). Larger reads stream faster
    /// from a network drive.
    #[must_use]
    pub fn read_ahead_pages(mut self, pages: u64) -> Self {
        let pages = pages.clamp(1, 1024);
        self.body
            .with_pages(|reader| reader.read_ahead_pages = pages);
        self
    }

    /// Reads plain bytes from `offset` into `buf` without moving the
    /// reader's position, through `&self`: one reader can serve many
    /// concurrent range requests. Returns how many bytes were read, fewer
    /// than `buf.len()` only at the end of the stream (0 from the end on).
    ///
    /// Cost per codec: [`Codec::None`] reads just the pages holding the
    /// range; [`Codec::ZstdSeekable`] decompresses the frames holding it
    /// (keeping the last one for the next call); [`Codec::Zstd`],
    /// [`Codec::ZstdMax`] and a [`Codec::Custom`] decode from the start,
    /// or from where the previous `read_at` ended when it is ahead, one
    /// call at a time.
    ///
    /// Pages are authenticated, but the stream's seal is not checked, and
    /// a reader that ran `read_at` no longer verifies its sequential reads.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::Other`] wrapping an [`Error`] when a page fails to
    /// authenticate or the stream fails to decompress.
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.positional.store(true, Ordering::Relaxed);
        let len = self.info.plain_size;
        if offset >= len || buf.is_empty() {
            return Ok(0);
        }
        let n = buf
            .len()
            .min(usize::try_from(len - offset).unwrap_or(usize::MAX));
        let out = &mut buf[..n];
        match self.info.codec {
            Codec::None => {
                fill_from_extents_on(&self.stored.core, &self.stored.extents, offset, out, None)
                    .map_err(io::Error::other)?;
            }
            Codec::ZstdSeekable => self.frames_at(out, offset)?,
            _ => {
                let mut slot = self
                    .decoding_at
                    .lock()
                    .map_err(|_| io::Error::other(Error::Poisoned))?;
                let reader = match slot.as_mut() {
                    Some(reader) => reader,
                    None => {
                        let pages = PageReader::new(self.stored.clone(), None);
                        let body =
                            decoding(pages, len, self.custom.as_ref()).map_err(io::Error::other)?;
                        slot.insert(body)
                    }
                };
                reader.seek(SeekFrom::Start(offset))?;
                reader.read_exact(out)?;
            }
        }
        Ok(n)
    }

    /// [`Self::read_at`] that fills all of `buf`.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::UnexpectedEof`] if the stream ends first, or what
    /// [`Self::read_at`] returns.
    pub fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()> {
        if self.read_at(buf, offset)? < buf.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "range past the end of the stream",
            ));
        }
        Ok(())
    }

    fn frames_at(&self, out: &mut [u8], offset: u64) -> io::Result<()> {
        let mut done = 0;
        while done < out.len() {
            let pos = offset + done as u64;
            let index = self
                .frames
                .partition_point(|f| f.plain_offset + f.plain_len as u64 <= pos);
            let Some(frame) = self.frames.get(index) else {
                return Err(corrupt_io("stream shorter than its seek table says"));
            };
            let plain = self.frame_at(index)?;
            let at = (pos - frame.plain_offset) as usize;
            let take = (plain.len() - at).min(out.len() - done);
            out[done..done + take].copy_from_slice(&plain[at..at + take]);
            done += take;
        }
        Ok(())
    }

    /// The plain bytes of frame `index`, from the cache or decompressed.
    fn frame_at(&self, index: usize) -> io::Result<Arc<Vec<u8>>> {
        if let Ok(cache) = self.frame_cache.lock()
            && let Some((cached, plain)) = cache.as_ref()
            && *cached == index
        {
            return Ok(plain.clone());
        }
        let frame = &self.frames[index];
        let mut stored = vec![0_u8; frame.stored_len];
        fill_from_extents_on(
            &self.stored.core,
            &self.stored.extents,
            frame.stored_offset,
            &mut stored,
            None,
        )
        .map_err(io::Error::other)?;
        let mut plain = Vec::with_capacity(frame.plain_len);
        decode_frame(&stored, frame.plain_len, &mut plain)?;
        let plain = Arc::new(plain);
        if let Ok(mut cache) = self.frame_cache.lock() {
            *cache = Some((index, plain.clone()));
        }
        Ok(plain)
    }

    /// Stops the sequential check after a seek or a positional read.
    fn stop_check(&mut self) {
        if self.check == Check::Running {
            self.body.with_pages(|pages| pages.verifier = None);
            self.check = Check::Off;
        }
    }

    /// At the end of the stream: reads the pages the sequential reads did
    /// not take in (a seek table, a decoder's unread tail) and compares.
    fn finish_check(&mut self) -> io::Result<()> {
        if self.positional.load(Ordering::Relaxed) {
            self.stop_check();
        }
        match self.check {
            Check::Running => {}
            Check::Failed => return Err(mismatch()),
            Check::Verified | Check::Off => return Ok(()),
        }
        let Some(mut verifier) = self
            .body
            .with_pages(|pages| pages.verifier.take())
            .flatten()
        else {
            self.check = Check::Off;
            return Ok(());
        };
        let checked = verifier
            .read_rest(&self.stored.core, &self.stored.extents)
            .and_then(|()| verifier.check());
        if checked.is_err() {
            self.check = Check::Failed;
            return Err(mismatch());
        }
        self.check = Check::Verified;
        Ok(())
    }

    fn at_end(&self) -> bool {
        self.body.position() >= self.info.plain_size
    }
}

fn mismatch() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        Error::corrupt("stream does not match its seal or content digest"),
    )
}

fn corrupt_io(what: &str) -> io::Error {
    io::Error::other(Error::corrupt(what))
}

impl fmt::Debug for StreamReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamReader")
            .field("info", &self.info)
            .field("position", &self.body.position())
            .field("verified", &self.is_verified())
            .finish_non_exhaustive()
    }
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let available = self.fill_buf()?;
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        // The last bytes are handed out only once the stream checked out.
        if self.at_end() {
            self.finish_check()?;
        }
        Ok(n)
    }
}

impl BufRead for StreamReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.at_end() {
            self.finish_check()?;
            return Ok(&[]);
        }
        if self.positional.load(Ordering::Relaxed) {
            self.stop_check();
        }
        self.body.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.body.consume(amount);
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let before = self.body.position();
        let after = self.body.seek(to)?;
        if after != before {
            self.stop_check();
        }
        Ok(after)
    }
}

/// Where a seek lands, from `pos` in a stream of `len` bytes.
fn seek_target(to: SeekFrom, pos: u64, len: u64) -> io::Result<u64> {
    match to {
        SeekFrom::Start(offset) => Some(offset),
        SeekFrom::End(delta) => len.checked_add_signed(delta),
        SeekFrom::Current(delta) => pos.checked_add_signed(delta),
    }
    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before start"))
}

/// `Read` through `BufRead`.
fn read_buffered(reader: &mut impl BufRead, out: &mut [u8]) -> io::Result<usize> {
    let available = reader.fill_buf()?;
    let n = available.len().min(out.len());
    out[..n].copy_from_slice(&available[..n]);
    reader.consume(n);
    Ok(n)
}

struct Pin {
    core: Arc<Core>,
    id: PinId,
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.core.unpin(self.id);
    }
}

/// A stream's pages, pinned while any part of a reader holds them.
struct StoredPages {
    core: Arc<Core>,
    extents: Vec<Extent>,
    stored_size: u64,
    _pin: Pin,
}

impl StoredPages {
    fn new(core: Arc<Core>, info: &StreamInfo, extents: Vec<Extent>) -> Self {
        let ranges = extents
            .iter()
            .filter_map(|extent| PageSpan::new(extent.start_page, extent.page_count))
            .collect::<Vec<_>>();
        let pin = Pin {
            id: core.pin(&ranges),
            core: core.clone(),
        };
        Self {
            core,
            extents,
            stored_size: info.stored_size,
            _pin: pin,
        }
    }
}

/// `BufRead + Seek` over a stream's stored bytes, a window of pages at a
/// time.
struct PageReader {
    stored: Arc<StoredPages>,
    pos: u64,
    read_ahead_pages: u64,
    /// Stored bytes `window..window + buf.len()`, decrypted. `buf` keeps
    /// its allocation between refills.
    window: u64,
    buf: Vec<u8>,
    /// The tags of the window's pages, for the verifier.
    tags: Vec<u8>,
    /// Takes in each window, when the whole stream is being checked.
    verifier: Option<Verifier>,
}

impl PageReader {
    fn new(stored: Arc<StoredPages>, verifier: Option<Verifier>) -> Self {
        let read_ahead_pages = stored.core.io_profile.stream_read_ahead_pages();
        Self {
            stored,
            pos: 0,
            read_ahead_pages,
            window: 0,
            buf: Vec::new(),
            tags: Vec::new(),
            verifier,
        }
    }

    /// Loads the window holding `pos`: up to `read_ahead_pages` pages of
    /// its extent from the page `pos` is on.
    fn refill(&mut self) -> Result<()> {
        let logical = self.pos / PAYLOAD_LEN as u64;
        let extent = self
            .stored
            .extents
            .iter()
            .find(|e| logical >= e.logical_page && logical < e.logical_page + e.page_count)
            .ok_or_else(|| Error::corrupt("stream position outside its extents"))?;
        let offset = logical - extent.logical_page;
        let pages = (extent.page_count - offset).min(self.read_ahead_pages);
        let window = logical * PAYLOAD_LEN as u64;
        let len = (pages * PAYLOAD_LEN as u64).min(self.stored.stored_size - window);
        self.buf.resize(len as usize, 0);
        self.tags.clear();
        let tags = match self.verifier {
            Some(_) => Some(&mut self.tags as &mut dyn TagSink),
            None => None,
        };
        let read =
            self.stored
                .core
                .read_payload(extent.start_page + offset, 0, &mut self.buf, tags);
        if read.is_err() {
            self.buf.clear();
            return read;
        }
        self.window = window;
        if let Some(verifier) = &mut self.verifier {
            verifier.feed(logical, &self.tags, &self.buf);
        }
        Ok(())
    }
}

impl BufRead for PageReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.stored.stored_size {
            return Ok(&[]);
        }
        let buffered = self.window..self.window + self.buf.len() as u64;
        if !buffered.contains(&self.pos) {
            self.refill().map_err(io::Error::other)?;
        }
        Ok(&self.buf[(self.pos - self.window) as usize..])
    }

    fn consume(&mut self, amount: usize) {
        self.pos = (self.pos + amount as u64).min(self.stored.stored_size);
    }
}

impl Read for PageReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        read_buffered(self, out)
    }
}

impl Seek for PageReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.stored.stored_size)?;
        Ok(self.pos)
    }
}

/// One frame of a [`Codec::ZstdSeekable`] stream.
struct Frame {
    stored_offset: u64,
    stored_len: usize,
    plain_offset: u64,
    plain_len: usize,
}

/// Parses the seek table at the end of a [`Codec::ZstdSeekable`] stream.
fn read_seek_table(pages: &mut PageReader, plain_size: u64) -> Result<Vec<Frame>> {
    let stored_len = pages.stored.stored_size;
    if stored_len < SEEKABLE_FOOTER_LEN as u64 {
        return Err(Error::corrupt("seekable zstd footer missing"));
    }
    pages.seek(SeekFrom::Start(stored_len - SEEKABLE_FOOTER_LEN as u64))?;
    let mut footer = [0_u8; SEEKABLE_FOOTER_LEN];
    pages.read_exact(&mut footer)?;
    let le32 = |bytes: &[u8]| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let frame_count = le32(&footer[0..4]) as usize;
    let descriptor = footer[4];
    if le32(&footer[5..9]) != SEEKABLE_FOOTER_MAGIC {
        return Err(Error::corrupt("invalid seekable zstd magic"));
    }
    let entry_size = if descriptor & 0x80 != 0 { 12 } else { 8 };
    let table_bytes = frame_count
        .checked_mul(entry_size)
        .ok_or_else(|| Error::corrupt("seek table overflow"))?;
    let table_start = stored_len
        .checked_sub((table_bytes + SEEKABLE_FOOTER_LEN) as u64)
        .ok_or_else(|| Error::corrupt("seek table truncated"))?;
    pages.seek(SeekFrom::Start(table_start))?;
    let mut table = vec![0_u8; table_bytes];
    pages.read_exact(&mut table)?;
    let mut frames = Vec::with_capacity(frame_count);
    let (mut stored_offset, mut plain_offset) = (0_u64, 0_u64);
    for entry in table.chunks_exact(entry_size) {
        let stored_len = le32(&entry[0..4]) as usize;
        let plain_len = le32(&entry[4..8]) as usize;
        frames.push(Frame {
            stored_offset,
            stored_len,
            plain_offset,
            plain_len,
        });
        stored_offset = stored_offset
            .checked_add(stored_len as u64)
            .ok_or_else(|| Error::corrupt("seek table offset overflow"))?;
        plain_offset = plain_offset
            .checked_add(plain_len as u64)
            .ok_or_else(|| Error::corrupt("seek table size overflow"))?;
    }
    if plain_offset != plain_size {
        return Err(Error::corrupt("seekable stream plain size mismatch"));
    }
    // The frames end where the table's skippable frame header begins.
    if stored_offset > table_start {
        return Err(Error::corrupt("seekable frames overlap their seek table"));
    }
    Ok(frames)
}

/// Decompresses one seekable frame into `plain`.
fn decode_frame(stored: &[u8], plain_len: usize, plain: &mut Vec<u8>) -> io::Result<()> {
    plain.clear();
    plain.reserve(plain_len);
    let written = zstd::bulk::Decompressor::new()
        .and_then(|mut decompressor| decompressor.decompress_to_buffer(stored, plain))
        .map_err(|_| corrupt_io("seekable zstd frame failed to decompress"))?;
    if written != plain_len {
        return Err(corrupt_io("seekable zstd frame size mismatch"));
    }
    Ok(())
}

/// A [`Codec::ZstdSeekable`] stream read in order: only the frame holding
/// the position is decompressed.
struct FrameReader {
    inner: PageReader,
    frames: Arc<[Frame]>,
    plain_size: u64,
    pos: u64,
    loaded: Option<usize>,
    decompressor: zstd::bulk::Decompressor<'static>,
    stored_buf: Vec<u8>,
    plain_buf: Vec<u8>,
}

impl FrameReader {
    fn new(inner: PageReader, frames: Arc<[Frame]>, plain_size: u64) -> Result<Self> {
        Ok(Self {
            inner,
            frames,
            plain_size,
            pos: 0,
            loaded: None,
            decompressor: zstd::bulk::Decompressor::new().map_err(Error::Compression)?,
            stored_buf: Vec::new(),
            plain_buf: Vec::new(),
        })
    }

    fn load(&mut self, index: usize) -> io::Result<()> {
        if self.loaded == Some(index) {
            return Ok(());
        }
        self.loaded = None;
        let frame = &self.frames[index];
        self.stored_buf.resize(frame.stored_len, 0);
        self.inner.seek(SeekFrom::Start(frame.stored_offset))?;
        self.inner.read_exact(&mut self.stored_buf)?;
        self.plain_buf.clear();
        self.plain_buf.reserve(frame.plain_len);
        let written = self
            .decompressor
            .decompress_to_buffer(&self.stored_buf, &mut self.plain_buf)
            .map_err(|_| corrupt_io("seekable zstd frame failed to decompress"))?;
        if written != frame.plain_len {
            return Err(corrupt_io("seekable zstd frame size mismatch"));
        }
        self.loaded = Some(index);
        Ok(())
    }
}

impl BufRead for FrameReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.plain_size {
            return Ok(&[]);
        }
        let index = self
            .frames
            .partition_point(|f| f.plain_offset + f.plain_len as u64 <= self.pos);
        if index >= self.frames.len() {
            return Err(corrupt_io("stream shorter than its seek table says"));
        }
        self.load(index)?;
        let at = (self.pos - self.frames[index].plain_offset) as usize;
        Ok(&self.plain_buf[at..])
    }

    fn consume(&mut self, amount: usize) {
        self.pos = (self.pos + amount as u64).min(self.plain_size);
    }
}

impl Read for FrameReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        read_buffered(self, out)
    }
}

impl Seek for FrameReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.plain_size)?;
        Ok(self.pos)
    }
}

type Decoder = zstd::stream::read::Decoder<'static, PageReader>;

/// Plain bytes a [`Decoding`] reader decodes at a time.
const DECODE_CHUNK: usize = 128 * 1024;

/// The reader of a stream decoded in order: a single-frame zstd stream, or
/// a custom codec's (`custom`).
fn decoding(
    pages: PageReader,
    plain_size: u64,
    custom: Option<&Arc<dyn StreamCodec>>,
) -> Result<Body> {
    Ok(match custom {
        Some(codec) => Body::Custom(Decoding::new(
            CustomSource::new(codec.clone(), pages)?,
            plain_size,
        )),
        None => Body::Zstd(Decoding::new(ZstdSource::new(pages)?, plain_size)),
    })
}

/// A decoder of a stream's stored bytes that can start over.
trait Source: Read {
    /// Decodes from the first stored byte again.
    fn restart(&mut self) -> io::Result<()>;

    /// Runs `f` on the page reader under the decoder.
    fn with_pages<R>(&mut self, f: impl FnOnce(&mut PageReader) -> R) -> Option<R>;
}

/// A single-frame zstd stream's decoder.
struct ZstdSource {
    /// `None` only while being restarted.
    decoder: Option<Decoder>,
}

fn decoder(pages: PageReader) -> Result<Decoder> {
    zstd::stream::read::Decoder::with_buffer(pages).map_err(|_| Error::corrupt("stream decoder"))
}

impl ZstdSource {
    fn new(pages: PageReader) -> Result<Self> {
        Ok(Self {
            decoder: Some(decoder(pages)?),
        })
    }
}

impl Read for ZstdSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.decoder
            .as_mut()
            .ok_or_else(|| corrupt_io("stream decoder lost"))?
            .read(out)
    }
}

impl Source for ZstdSource {
    fn restart(&mut self) -> io::Result<()> {
        let decoder = self
            .decoder
            .take()
            .ok_or_else(|| corrupt_io("stream decoder lost"))?;
        let mut pages = decoder.finish();
        pages.seek(SeekFrom::Start(0))?;
        self.decoder = Some(decoder_io(pages)?);
        Ok(())
    }

    fn with_pages<R>(&mut self, f: impl FnOnce(&mut PageReader) -> R) -> Option<R> {
        self.decoder.as_mut().map(|decoder| f(decoder.get_mut()))
    }
}

fn decoder_io(pages: PageReader) -> io::Result<Decoder> {
    decoder(pages).map_err(io::Error::other)
}

/// A custom codec's decoder. Its page reader is shared with the decoder's
/// input, so the sequential check and the read-ahead setting reach it.
struct CustomSource {
    codec: Arc<dyn StreamCodec>,
    pages: Arc<Mutex<PageReader>>,
    /// In a mutex only to be `Sync`: reached through `&mut self`.
    decoder: Mutex<Box<dyn Read + Send>>,
}

impl CustomSource {
    fn new(codec: Arc<dyn StreamCodec>, pages: PageReader) -> Result<Self> {
        let pages = Arc::new(Mutex::new(pages));
        let decoder = custom_decoder(&*codec, &pages)?;
        Ok(Self {
            codec,
            pages,
            decoder: Mutex::new(decoder),
        })
    }
}

fn custom_decoder(
    codec: &dyn StreamCodec,
    pages: &Arc<Mutex<PageReader>>,
) -> Result<Box<dyn Read + Send>> {
    codec
        .decoder(Box::new(SharedPages {
            pages: pages.clone(),
            buf: Vec::new(),
            at: 0,
        }))
        .map_err(|error| Error::corrupt(format!("stream decoder: {error}")))
}

fn poisoned() -> io::Error {
    io::Error::other(Error::Poisoned)
}

impl Read for CustomSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.decoder
            .get_mut()
            .map_err(|_| poisoned())?
            .read(out)
            .map_err(|error| match error.kind() {
                io::ErrorKind::Interrupted => error,
                _ if error.get_ref().is_some_and(|inner| inner.is::<Error>()) => error,
                _ => io::Error::other(Error::corrupt(format!("stream failed to decode: {error}"))),
            })
    }
}

impl Source for CustomSource {
    fn restart(&mut self) -> io::Result<()> {
        let (stored, read_ahead_pages) = {
            let pages = self.pages.lock().map_err(|_| poisoned())?;
            (pages.stored.clone(), pages.read_ahead_pages)
        };
        // A restart follows a seek, which stopped the sequential check.
        let mut pages = PageReader::new(stored, None);
        pages.read_ahead_pages = read_ahead_pages;
        self.pages = Arc::new(Mutex::new(pages));
        *self.decoder.get_mut().map_err(|_| poisoned())? =
            custom_decoder(&*self.codec, &self.pages).map_err(io::Error::other)?;
        Ok(())
    }

    fn with_pages<R>(&mut self, f: impl FnOnce(&mut PageReader) -> R) -> Option<R> {
        self.pages.lock().ok().map(|mut pages| f(&mut pages))
    }
}

/// A custom decoder's input: the stored bytes of a shared [`PageReader`],
/// a window at a time.
struct SharedPages {
    pages: Arc<Mutex<PageReader>>,
    /// A copy of the page reader's last window, from `at` on unread.
    buf: Vec<u8>,
    at: usize,
}

impl BufRead for SharedPages {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.at >= self.buf.len() {
            let mut pages = self.pages.lock().map_err(|_| poisoned())?;
            let window = pages.fill_buf()?;
            self.buf.clear();
            self.buf.extend_from_slice(window);
            let taken = window.len();
            pages.consume(taken);
            self.at = 0;
        }
        Ok(&self.buf[self.at..])
    }

    fn consume(&mut self, amount: usize) {
        self.at = (self.at + amount).min(self.buf.len());
    }
}

impl Read for SharedPages {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        read_buffered(self, out)
    }
}

/// A stream decoded in order. A seek moves a target; the next read decodes
/// up to it, from the start when it lies behind.
struct Decoding<S> {
    source: S,
    plain_size: u64,
    /// Plain bytes the source has produced.
    decoded: u64,
    /// Where the next read starts.
    pos: u64,
    /// The last plain bytes decoded: `decoded - buf.len()..decoded`.
    buf: Vec<u8>,
}

impl<S: Source> Decoding<S> {
    fn new(source: S, plain_size: u64) -> Self {
        Self {
            source,
            plain_size,
            decoded: 0,
            pos: 0,
            buf: Vec::new(),
        }
    }

    /// Brings the source to `pos`, with nothing buffered.
    fn catch_up(&mut self) -> io::Result<()> {
        if self.pos < self.decoded - self.buf.len() as u64 {
            self.source.restart()?;
            self.decoded = 0;
        }
        self.buf.clear();
        let skip = self.pos.min(self.plain_size) - self.decoded;
        if skip > 0 {
            let copied = io::copy(&mut (&mut self.source).take(skip), &mut io::sink())?;
            self.decoded += copied;
            if copied < skip {
                return Err(corrupt_io("stream shorter than recorded"));
            }
        }
        Ok(())
    }
}

impl<S: Source> BufRead for Decoding<S> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.plain_size {
            return Ok(&[]);
        }
        let start = self.decoded - self.buf.len() as u64;
        if self.pos < start || self.pos >= self.decoded {
            self.catch_up()?;
            let want = (self.plain_size - self.decoded).min(DECODE_CHUNK as u64) as usize;
            let mut buf = std::mem::take(&mut self.buf);
            buf.resize(want, 0);
            let read = loop {
                match self.source.read(&mut buf) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    read => break read,
                }
            };
            let read = read.inspect_err(|_| buf.clear())?;
            buf.truncate(read);
            self.buf = buf;
            self.decoded += read as u64;
            if read == 0 {
                return Err(corrupt_io("stream shorter than recorded"));
            }
        }
        let start = self.decoded - self.buf.len() as u64;
        Ok(&self.buf[(self.pos - start) as usize..])
    }

    fn consume(&mut self, amount: usize) {
        self.pos = (self.pos + amount as u64).min(self.plain_size);
    }
}

impl<S: Source> Read for Decoding<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        read_buffered(self, out)
    }
}

impl<S> Seek for Decoding<S> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.plain_size)?;
        Ok(self.pos)
    }
}

const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<StreamReader>();
};
