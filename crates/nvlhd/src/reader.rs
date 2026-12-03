//! `Read + Seek` over a stream's stored bytes, a few pages at a time.
//!
//! A reader pins its stream's pages: if a write deletes or rewrites the
//! stream while the reader is open, the freed pages are not handed out
//! again until the reader is dropped, so it keeps reading what it opened.

use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;

use crate::codec::Codec;
use crate::container::Container;
use crate::error::{Error, Result};
use crate::page_crypto::PAYLOAD_LEN;
use crate::pages::{Core, PageSpan, PinId};
use crate::stream::{Extent, Layout, StreamInfo};

/// Pages decrypted per read from disk.
const READ_AHEAD_PAGES: u64 = 64;

struct Pin {
    core: Arc<Core>,
    id: PinId,
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.core.unpin(self.id);
    }
}

/// A stream opened with [`Container::open_stream`].
pub struct StreamReader<'c> {
    c: &'c Container,
    info: StreamInfo,
    extents: Vec<Extent>,
    pos: u64,
    /// Stored bytes `window..window + buf.len()`, decrypted. `buf` keeps
    /// its allocation between refills.
    window: u64,
    buf: Vec<u8>,
    _pin: Pin,
}

impl Container {
    /// Opens a stream for reading its stored (encoded) bytes. For codec
    /// `None` these are the plain bytes; [`StreamReader::decoded`] reads the
    /// plain bytes of any codec. Range reads are not digest-checked (every
    /// page is still authenticated).
    pub fn open_stream(&self, object_id: &str, name: &str) -> Result<StreamReader<'_>> {
        let Layout { info, extents, .. } = self
            .stream_layout(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        let ranges = extents
            .iter()
            .filter_map(|extent| PageSpan::new(extent.start_page, extent.page_count))
            .collect::<Vec<_>>();
        let pin = Pin {
            id: self.core.pin(&ranges),
            core: self.core.clone(),
        };
        Ok(StreamReader {
            c: self,
            info,
            extents,
            pos: 0,
            window: 0,
            buf: Vec::new(),
            _pin: pin,
        })
    }
}

impl<'c> StreamReader<'c> {
    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Stored size in bytes.
    pub fn len(&self) -> u64 {
        self.info.stored_size
    }

    pub fn is_empty(&self) -> bool {
        self.info.stored_size == 0
    }

    /// A reader of the plain bytes, decompressing on the fly (no seeking).
    pub fn decoded(self) -> Result<Box<dyn Read + 'c>> {
        Ok(match self.info.codec {
            Codec::None => Box::new(self),
            Codec::Zstd | Codec::ZstdMax => Box::new(
                zstd::stream::read::Decoder::new(self)
                    .map_err(|_| Error::corrupt("stream decoder"))?,
            ),
        })
    }

    /// Loads the window holding `pos`: up to [`READ_AHEAD_PAGES`] pages of
    /// its extent from the page `pos` is on.
    fn refill(&mut self) -> Result<()> {
        let logical = self.pos / PAYLOAD_LEN as u64;
        let extent = self
            .extents
            .iter()
            .find(|e| logical >= e.logical_page && logical < e.logical_page + e.page_count)
            .ok_or_else(|| Error::corrupt("stream position outside its extents"))?;
        let offset = logical - extent.logical_page;
        let pages = (extent.page_count - offset).min(READ_AHEAD_PAGES);
        let window = logical * PAYLOAD_LEN as u64;
        let len = (pages * PAYLOAD_LEN as u64).min(self.info.stored_size - window);
        // Whatever `buf` held is overwritten; only new room is zeroed.
        self.buf.resize(len as usize, 0);
        let read = self
            .c
            .core
            .read_payload(extent.start_page + offset, 0, &mut self.buf, None);
        if read.is_err() {
            self.buf.clear();
        }
        self.window = window;
        read
    }
}

impl Read for StreamReader<'_> {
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

impl Seek for StreamReader<'_> {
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
