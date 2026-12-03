//! Detached `'static + Send` `Read + Seek` over a stream's stored bytes, plus
//! random-access seeking over [`Codec::ZstdSeekable`] streams.
//!
//! A reader pins its stream's pages in [`Core`]: if a write deletes, rewrites,
//! or compacts the stream while the reader is open (even on another thread),
//! the freed pages are never reused until the reader drops.

use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use crate::codec::{Codec, SEEKABLE_FOOTER_LEN, SEEKABLE_FOOTER_MAGIC};
use crate::container::Container;
use crate::error::{Error, Result};
use crate::page_crypto::PAYLOAD_LEN;
use crate::pages::{Core, PageSpan, PinId};
use crate::stream::{Extent, Layout, StreamInfo};

struct Pin {
    core: Arc<Core>,
    id: PinId,
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.core.unpin(self.id);
    }
}

/// A detached, `Send` stream opened with [`Container::open_stream`] or
/// [`crate::Reader::open_stream`]. Can be moved across threads while the
/// container continues to serve reads and writes.
pub struct StreamReader {
    core: Arc<Core>,
    info: StreamInfo,
    extents: Vec<Extent>,
    pos: u64,
    read_ahead_pages: u64,
    /// Stored bytes `window..window + buf.len()`, decrypted. `buf` keeps
    /// its allocation between refills.
    window: u64,
    buf: Vec<u8>,
    _pin: Pin,
}

pub(crate) fn open_stream_from_layout(core: Arc<Core>, layout: Layout) -> StreamReader {
    let Layout { info, extents, .. } = layout;
    let ranges = extents
        .iter()
        .filter_map(|extent| PageSpan::new(extent.start_page, extent.page_count))
        .collect::<Vec<_>>();
    let pin = Pin {
        id: core.pin(&ranges),
        core: core.clone(),
    };
    let read_ahead_pages = core.io_profile.stream_read_ahead_pages();
    StreamReader {
        core,
        info,
        extents,
        pos: 0,
        read_ahead_pages,
        window: 0,
        buf: Vec::new(),
        _pin: pin,
    }
}

impl Container {
    /// Opens a detached `Send` reader over a stream's stored (encoded) bytes.
    /// For codec `None` these are the plain bytes; [`StreamReader::decoded`]
    /// reads the plain bytes of any codec, and [`StreamReader::decoded_seekable`]
    /// supports random-access seeking on `Codec::None` and `Codec::ZstdSeekable`.
    /// Range reads are not seal-checked (every page is still authenticated).
    pub fn open_stream(&self, object_id: &str, name: &str) -> Result<StreamReader> {
        let layout = self
            .stream_layout(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        Ok(open_stream_from_layout(self.core.clone(), layout))
    }
}

impl StreamReader {
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Sets how many contiguous pages each disk refill decrypts (clamped to
    /// `1..=1024`, i.e., 4 KiB to 4 MiB). Larger windows improve streaming
    /// throughput over high-latency network drives.
    pub fn with_read_ahead_pages(mut self, pages: u64) -> Self {
        self.read_ahead_pages = pages.clamp(1, 1024);
        self
    }

    /// Stored size in bytes.
    pub fn len(&self) -> u64 {
        self.info.stored_size
    }

    pub fn is_empty(&self) -> bool {
        self.info.stored_size == 0
    }

    /// A reader of the plain bytes, decompressing on the fly (no seeking).
    pub fn decoded(self) -> Result<Box<dyn Read + Send>> {
        Ok(match self.info.codec {
            Codec::None => Box::new(self),
            Codec::Zstd | Codec::ZstdMax | Codec::ZstdSeekable => Box::new(
                zstd::stream::read::Decoder::new(self)
                    .map_err(|_| Error::corrupt("stream decoder"))?,
            ),
        })
    }

    /// A `Read + Seek` reader over the plain (decompressed) bytes.
    /// Supported for [`Codec::None`] and [`Codec::ZstdSeekable`]; returns
    /// [`Error::Invalid`] for single-frame [`Codec::Zstd`] / [`Codec::ZstdMax`].
    pub fn decoded_seekable(self) -> Result<SeekableStreamReader> {
        match self.info.codec {
            Codec::None => Ok(SeekableStreamReader::Raw(self)),
            Codec::ZstdSeekable => Ok(SeekableStreamReader::Zstd(ZstdSeekReader::open(self)?)),
            Codec::Zstd | Codec::ZstdMax => Err(Error::Invalid(
                "stream codec does not support random-access seeking",
            )),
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
        let len = (pages * PAYLOAD_LEN as u64).min(self.info.stored_size - window);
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

impl Read for StreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut done = 0;
        while done < out.len() && self.pos < self.info.stored_size {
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

impl Seek for StreamReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.info.stored_size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        }
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start")
        })?;
        self.pos = target;
        Ok(target)
    }
}

/// Random-access `Read + Seek` over plain bytes, returned by
/// [`StreamReader::decoded_seekable`].
pub enum SeekableStreamReader {
    Raw(StreamReader),
    Zstd(ZstdSeekReader),
}

impl SeekableStreamReader {
    /// Plaintext length in bytes.
    pub fn len(&self) -> u64 {
        match self {
            Self::Raw(r) => r.info.plain_size,
            Self::Zstd(r) => r.plain_size,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Read for SeekableStreamReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Raw(r) => r.read(out),
            Self::Zstd(r) => r.read(out),
        }
    }
}

impl Seek for SeekableStreamReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Raw(r) => r.seek(to),
            Self::Zstd(r) => r.seek(to),
        }
    }
}

struct FrameEntry {
    comp_offset: u64,
    comp_len: usize,
    plain_offset: u64,
    plain_len: usize,
}

/// Random-access reader over a [`Codec::ZstdSeekable`] stream: parses the
/// trailing seek table once and decompresses only the single frame covering
/// the current seek position.
pub struct ZstdSeekReader {
    inner: StreamReader,
    frames: Vec<FrameEntry>,
    plain_size: u64,
    pos: u64,
    loaded_frame: Option<usize>,
    comp_buf: Vec<u8>,
    plain_buf: Vec<u8>,
}

impl ZstdSeekReader {
    fn open(mut inner: StreamReader) -> Result<Self> {
        let stored_len = inner.info.stored_size;
        if stored_len < SEEKABLE_FOOTER_LEN as u64 {
            return Err(Error::corrupt("seekable zstd footer missing"));
        }
        inner.seek(SeekFrom::Start(stored_len - SEEKABLE_FOOTER_LEN as u64))?;
        let mut footer = [0_u8; SEEKABLE_FOOTER_LEN];
        inner.read_exact(&mut footer)?;
        let num_frames = u32::from_le_bytes(footer[0..4].try_into().unwrap()) as usize;
        let descriptor = footer[4];
        let magic = u32::from_le_bytes(footer[5..9].try_into().unwrap());
        if magic != SEEKABLE_FOOTER_MAGIC {
            return Err(Error::corrupt("invalid seekable zstd magic"));
        }
        let has_checksum = descriptor & 0x80 != 0;
        let entry_size = if has_checksum { 12 } else { 8 };
        let table_bytes = num_frames
            .checked_mul(entry_size)
            .ok_or_else(|| Error::corrupt("seek table overflow"))?;
        let table_start = stored_len
            .checked_sub((table_bytes + SEEKABLE_FOOTER_LEN) as u64)
            .ok_or_else(|| Error::corrupt("seek table truncated"))?;
        inner.seek(SeekFrom::Start(table_start))?;
        let mut raw_table = vec![0_u8; table_bytes];
        inner.read_exact(&mut raw_table)?;

        let mut frames = Vec::with_capacity(num_frames);
        let mut comp_offset = 0_u64;
        let mut plain_offset = 0_u64;
        for chunk in raw_table.chunks_exact(entry_size) {
            let comp_len = u32::from_le_bytes(chunk[0..4].try_into().unwrap()) as usize;
            let plain_len = u32::from_le_bytes(chunk[4..8].try_into().unwrap()) as usize;
            frames.push(FrameEntry {
                comp_offset,
                comp_len,
                plain_offset,
                plain_len,
            });
            comp_offset = comp_offset
                .checked_add(comp_len as u64)
                .ok_or_else(|| Error::corrupt("seek table offset overflow"))?;
            plain_offset = plain_offset
                .checked_add(plain_len as u64)
                .ok_or_else(|| Error::corrupt("seek table size overflow"))?;
        }
        if plain_offset != inner.info.plain_size {
            return Err(Error::corrupt("seekable stream plain size mismatch"));
        }
        Ok(Self {
            inner,
            frames,
            plain_size: plain_offset,
            pos: 0,
            loaded_frame: None,
            comp_buf: Vec::new(),
            plain_buf: Vec::new(),
        })
    }

    fn load_frame(&mut self, idx: usize) -> std::io::Result<()> {
        if self.loaded_frame == Some(idx) {
            return Ok(());
        }
        let frame = &self.frames[idx];
        self.comp_buf.resize(frame.comp_len, 0);
        self.inner.seek(SeekFrom::Start(frame.comp_offset))?;
        self.inner.read_exact(&mut self.comp_buf)?;
        let decoded = zstd::bulk::decompress(&self.comp_buf, frame.plain_len).map_err(|_| {
            std::io::Error::other(Error::corrupt("seekable zstd frame failed to decompress"))
        })?;
        if decoded.len() != frame.plain_len {
            return Err(std::io::Error::other(Error::corrupt(
                "seekable zstd frame size mismatch",
            )));
        }
        self.plain_buf = decoded;
        self.loaded_frame = Some(idx);
        Ok(())
    }
}

impl Read for ZstdSeekReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut done = 0;
        while done < out.len() && self.pos < self.plain_size {
            let idx = self
                .frames
                .partition_point(|f| f.plain_offset + f.plain_len as u64 <= self.pos);
            if idx >= self.frames.len() {
                break;
            }
            self.load_frame(idx)?;
            let frame_start = self.frames[idx].plain_offset;
            let at = (self.pos - frame_start) as usize;
            let take = (self.plain_buf.len() - at).min(out.len() - done);
            out[done..done + take].copy_from_slice(&self.plain_buf[at..at + take]);
            done += take;
            self.pos += take as u64;
        }
        Ok(done)
    }
}

impl Seek for ZstdSeekReader {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.plain_size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        }
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start")
        })?;
        self.pos = target;
        Ok(target)
    }
}
