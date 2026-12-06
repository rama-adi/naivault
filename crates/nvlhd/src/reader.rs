//! [`StreamReader`]: a detached `Read + Seek` over a stream's plain bytes.
//!
//! A reader pins its stream's pages in [`Core`]: if a write deletes,
//! rewrites or compacts the stream while the reader is open (even on
//! another thread), the freed pages are not reused until the reader drops.

use std::io::{BufReader, Read, Seek, SeekFrom};
use std::sync::Arc;

use crate::codec::{Codec, SEEKABLE_FOOTER_LEN, SEEKABLE_FOOTER_MAGIC};
use crate::error::{Error, Result};
use crate::page_crypto::PAYLOAD_LEN;
use crate::pages::{Core, PageSpan, PinId};
use crate::stream::{Extent, Layout, StreamInfo};

/// A stream's plain bytes as `Read + Seek`, from
/// [`StreamRef::open`](crate::StreamRef::open). It owns what it needs, so
/// it can move to another thread and outlive the borrow of the handle that
/// opened it, while the container keeps reading and writing.
///
/// Every codec reads as plain bytes. Seeking is cheap for [`Codec::None`]
/// and [`Codec::ZstdSeekable`] (only the frame holding the position is
/// decompressed); for [`Codec::Zstd`] and [`Codec::ZstdMax`] a seek
/// decompresses up to its target, from the start when it goes backwards.
///
/// Each page is authenticated as it is read; the stream's seal is not
/// checked, since a reader may never see every page.
pub struct StreamReader {
    info: StreamInfo,
    body: Body,
}

enum Body {
    Plain(PageReader),
    Frames(FrameReader),
    Zstd(ZstdReader),
}

impl StreamReader {
    pub(crate) fn open(core: Arc<Core>, layout: Layout) -> Result<Self> {
        let Layout { info, extents, .. } = layout;
        let pages = PageReader::new(core, &info, extents);
        let body = match info.codec {
            Codec::None => Body::Plain(pages),
            Codec::ZstdSeekable => Body::Frames(FrameReader::open(pages, info.plain_size)?),
            Codec::Zstd | Codec::ZstdMax => Body::Zstd(ZstdReader::new(pages, info.plain_size)?),
        };
        Ok(Self { info, body })
    }

    /// The stream's codec, sizes and digest.
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// The plain size in bytes.
    pub fn len(&self) -> u64 {
        self.info.plain_size
    }

    pub fn is_empty(&self) -> bool {
        self.info.plain_size == 0
    }

    /// How many pages each read from disk decrypts at once (clamped to
    /// `1..=1024`, 4 KiB to 4 MiB). Larger reads stream faster from a
    /// network drive.
    pub fn with_read_ahead_pages(mut self, pages: u64) -> Self {
        let pages = pages.clamp(1, 1024);
        match &mut self.body {
            Body::Plain(reader) => reader.read_ahead_pages = pages,
            Body::Frames(reader) => reader.inner.read_ahead_pages = pages,
            Body::Zstd(reader) => reader.set_read_ahead_pages(pages),
        }
        self
    }
}

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match &mut self.body {
            Body::Plain(reader) => reader.read(out),
            Body::Frames(reader) => reader.read(out),
            Body::Zstd(reader) => reader.read(out),
        }
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        match &mut self.body {
            Body::Plain(reader) => reader.seek(to),
            Body::Frames(reader) => reader.seek(to),
            Body::Zstd(reader) => reader.seek(to),
        }
    }
}

/// Where a seek lands, from `pos` in a stream of `len` bytes.
fn seek_target(to: SeekFrom, pos: u64, len: u64) -> std::io::Result<u64> {
    match to {
        SeekFrom::Start(offset) => Some(offset),
        SeekFrom::End(delta) => len.checked_add_signed(delta),
        SeekFrom::Current(delta) => pos.checked_add_signed(delta),
    }
    .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start"))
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

/// `Read + Seek` over a stream's stored bytes, a window of pages at a time.
struct PageReader {
    core: Arc<Core>,
    extents: Vec<Extent>,
    stored_size: u64,
    pos: u64,
    read_ahead_pages: u64,
    /// Stored bytes `window..window + buf.len()`, decrypted. `buf` keeps
    /// its allocation between refills.
    window: u64,
    buf: Vec<u8>,
    _pin: Pin,
}

impl PageReader {
    fn new(core: Arc<Core>, info: &StreamInfo, extents: Vec<Extent>) -> Self {
        let ranges = extents
            .iter()
            .filter_map(|extent| PageSpan::new(extent.start_page, extent.page_count))
            .collect::<Vec<_>>();
        let pin = Pin {
            id: core.pin(&ranges),
            core: core.clone(),
        };
        let read_ahead_pages = core.io_profile.stream_read_ahead_pages();
        Self {
            core,
            extents,
            stored_size: info.stored_size,
            pos: 0,
            read_ahead_pages,
            window: 0,
            buf: Vec::new(),
            _pin: pin,
        }
    }

    /// Loads the window holding `pos`: up to `read_ahead_pages` pages of
    /// its extent from the page `pos` is on.
    fn refill(&mut self) -> Result<()> {
        let logical = self.pos / PAYLOAD_LEN as u64;
        let extent = self
            .extents
            .iter()
            .find(|e| logical >= e.logical_page && logical < e.logical_page + e.page_count)
            .ok_or_else(|| Error::corrupt("stream position outside its extents"))?;
        let offset = logical - extent.logical_page;
        let pages = (extent.page_count - offset).min(self.read_ahead_pages);
        let window = logical * PAYLOAD_LEN as u64;
        let len = (pages * PAYLOAD_LEN as u64).min(self.stored_size - window);
        self.buf.resize(len as usize, 0);
        let read = self
            .core
            .read_payload(extent.start_page + offset, 0, &mut self.buf, None);
        if read.is_err() {
            self.buf.clear();
        }
        self.window = window;
        read
    }
}

impl Read for PageReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut done = 0;
        while done < out.len() && self.pos < self.stored_size {
            let buffered = self.window..self.window + self.buf.len() as u64;
            if !buffered.contains(&self.pos) {
                match self.refill() {
                    Ok(()) => {}
                    // Hand over what was read; the next call reports the error.
                    Err(_) if done > 0 => break,
                    Err(error) => return Err(std::io::Error::other(error)),
                }
            }
            let at = (self.pos - self.window) as usize;
            let take = (self.buf.len() - at).min(out.len() - done);
            out[done..done + take].copy_from_slice(&self.buf[at..at + take]);
            done += take;
            self.pos += take as u64;
        }
        Ok(done)
    }
}

impl Seek for PageReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.stored_size)?;
        Ok(self.pos)
    }
}

struct Frame {
    stored_offset: u64,
    stored_len: usize,
    plain_offset: u64,
    plain_len: usize,
}

/// A [`Codec::ZstdSeekable`] stream: the trailing seek table is parsed
/// once, and only the frame holding the position is decompressed.
struct FrameReader {
    inner: PageReader,
    frames: Vec<Frame>,
    plain_size: u64,
    pos: u64,
    loaded: Option<usize>,
    stored_buf: Vec<u8>,
    plain_buf: Vec<u8>,
}

impl FrameReader {
    fn open(mut inner: PageReader, plain_size: u64) -> Result<Self> {
        let stored_len = inner.stored_size;
        if stored_len < SEEKABLE_FOOTER_LEN as u64 {
            return Err(Error::corrupt("seekable zstd footer missing"));
        }
        inner.seek(SeekFrom::Start(stored_len - SEEKABLE_FOOTER_LEN as u64))?;
        let mut footer = [0_u8; SEEKABLE_FOOTER_LEN];
        inner.read_exact(&mut footer)?;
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
        inner.seek(SeekFrom::Start(table_start))?;
        let mut table = vec![0_u8; table_bytes];
        inner.read_exact(&mut table)?;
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
        Ok(Self {
            inner,
            frames,
            plain_size,
            pos: 0,
            loaded: None,
            stored_buf: Vec::new(),
            plain_buf: Vec::new(),
        })
    }

    fn load(&mut self, index: usize) -> std::io::Result<()> {
        if self.loaded == Some(index) {
            return Ok(());
        }
        let frame = &self.frames[index];
        self.stored_buf.resize(frame.stored_len, 0);
        self.inner.seek(SeekFrom::Start(frame.stored_offset))?;
        self.inner.read_exact(&mut self.stored_buf)?;
        let corrupt = |what| std::io::Error::other(Error::corrupt(what));
        let plain = zstd::bulk::decompress(&self.stored_buf, frame.plain_len)
            .map_err(|_| corrupt("seekable zstd frame failed to decompress"))?;
        if plain.len() != frame.plain_len {
            return Err(corrupt("seekable zstd frame size mismatch"));
        }
        self.plain_buf = plain;
        self.loaded = Some(index);
        Ok(())
    }
}

impl Read for FrameReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut done = 0;
        while done < out.len() && self.pos < self.plain_size {
            let index = self
                .frames
                .partition_point(|f| f.plain_offset + f.plain_len as u64 <= self.pos);
            if index >= self.frames.len() {
                break;
            }
            self.load(index)?;
            let at = (self.pos - self.frames[index].plain_offset) as usize;
            let take = (self.plain_buf.len() - at).min(out.len() - done);
            out[done..done + take].copy_from_slice(&self.plain_buf[at..at + take]);
            done += take;
            self.pos += take as u64;
        }
        Ok(done)
    }
}

impl Seek for FrameReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.plain_size)?;
        Ok(self.pos)
    }
}

type Decoder = zstd::stream::read::Decoder<'static, BufReader<PageReader>>;

/// A single-frame zstd stream: decompressed in order. A seek moves a
/// target; the next read decompresses up to it, from the start when it lies
/// behind.
struct ZstdReader {
    /// `None` only while being restarted.
    decoder: Option<Decoder>,
    plain_size: u64,
    /// Plain bytes the decoder has produced.
    decoded: u64,
    /// Where the next read starts.
    pos: u64,
}

fn decoder(pages: PageReader) -> Result<Decoder> {
    zstd::stream::read::Decoder::new(pages).map_err(|_| Error::corrupt("stream decoder"))
}

impl ZstdReader {
    fn new(pages: PageReader, plain_size: u64) -> Result<Self> {
        Ok(Self {
            decoder: Some(decoder(pages)?),
            plain_size,
            decoded: 0,
            pos: 0,
        })
    }

    fn set_read_ahead_pages(&mut self, pages: u64) {
        if let Some(decoder) = &mut self.decoder {
            decoder.get_mut().get_mut().read_ahead_pages = pages;
        }
    }

    fn decoder(&mut self) -> std::io::Result<&mut Decoder> {
        self.decoder
            .as_mut()
            .ok_or_else(|| std::io::Error::other(Error::corrupt("stream decoder lost")))
    }

    /// Brings the decoder to `pos`.
    fn catch_up(&mut self) -> std::io::Result<()> {
        if self.pos < self.decoded {
            let decoder = self
                .decoder
                .take()
                .ok_or_else(|| std::io::Error::other(Error::corrupt("stream decoder lost")))?;
            let mut pages = decoder.finish().into_inner();
            pages.seek(SeekFrom::Start(0))?;
            self.decoder = Some(decoder_io(pages)?);
            self.decoded = 0;
        }
        let skip = self.pos.min(self.plain_size) - self.decoded;
        if skip > 0 {
            let copied = std::io::copy(&mut self.decoder()?.take(skip), &mut std::io::sink())?;
            self.decoded += copied;
            if copied < skip {
                return Err(std::io::Error::other(Error::corrupt(
                    "stream shorter than recorded",
                )));
            }
        }
        Ok(())
    }
}

fn decoder_io(pages: PageReader) -> std::io::Result<Decoder> {
    decoder(pages).map_err(std::io::Error::other)
}

impl Read for ZstdReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.plain_size || out.is_empty() {
            return Ok(0);
        }
        self.catch_up()?;
        let read = self.decoder()?.read(out)?;
        self.decoded += read as u64;
        self.pos = self.decoded;
        Ok(read)
    }
}

impl Seek for ZstdReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = seek_target(to, self.pos, self.plain_size)?;
        Ok(self.pos)
    }
}
