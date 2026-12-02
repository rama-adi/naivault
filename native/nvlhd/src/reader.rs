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
use crate::page_crypto::{PAGE_SIZE, PAYLOAD_LEN};
use crate::pages::Core;
use crate::stream::{Extent, StreamInfo};

/// Pages decrypted per read from disk.
const READ_AHEAD_PAGES: u64 = 64;

struct Pin {
    core: Arc<Core>,
    id: u64,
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
    /// Consecutive pages from logical page `first`, decrypted in place and
    /// still in page layout (payload, then the spent trailer). `pages` is
    /// 0 when nothing is buffered; `raw` keeps its allocation either way.
    first: u64,
    pages: u64,
    raw: Vec<u8>,
    _pin: Pin,
}

impl Container {
    /// Opens a stream for reading its stored (encoded) bytes. For codec
    /// `None` these are the plain bytes; [`StreamReader::decoded`] reads the
    /// plain bytes of any codec. Range reads are not digest-checked (every
    /// page is still authenticated).
    pub fn open_stream(&self, object_id: &str, name: &str) -> Result<StreamReader<'_>> {
        let info = self
            .stream_info(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        let extents = self.stream_extents(object_id, name)?;
        let ranges = extents
            .iter()
            .map(|extent| (extent.start_page, extent.page_count))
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
            first: 0,
            pages: 0,
            raw: Vec::new(),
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

    /// Makes sure the page holding `logical` is buffered, and returns its
    /// payload.
    fn page(&mut self, logical: u64) -> Result<&[u8]> {
        if !(self.first..self.first + self.pages).contains(&logical) {
            let extent = self
                .extents
                .iter()
                .find(|e| logical >= e.logical_page && logical < e.logical_page + e.page_count)
                .ok_or_else(|| Error::corrupt("stream position outside its extents"))?;
            let offset = logical - extent.logical_page;
            let pages = (extent.page_count - offset).min(READ_AHEAD_PAGES);
            // Decrypt into the same allocation every time; nothing is
            // copied until `read` hands bytes to the caller.
            self.pages = 0;
            self.c
                .core
                .read_pages_into(extent.start_page + offset, pages, &mut self.raw)?;
            (self.first, self.pages) = (logical, pages);
        }
        let at = (logical - self.first) as usize * PAGE_SIZE;
        Ok(&self.raw[at..at + PAYLOAD_LEN])
    }
}

impl Read for StreamReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let mut done = 0;
        while done < out.len() && self.pos < self.info.stored_size {
            let logical = self.pos / PAYLOAD_LEN as u64;
            let within = (self.pos % PAYLOAD_LEN as u64) as usize;
            let left = self.info.stored_size - self.pos;
            let page = match self.page(logical) {
                Ok(page) => page,
                // Hand over what was read; the next call reports the error.
                Err(_) if done > 0 => break,
                Err(error) => return Err(std::io::Error::other(error)),
            };
            let take = (PAYLOAD_LEN - within)
                .min(out.len() - done)
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            out[done..done + take].copy_from_slice(&page[within..within + take]);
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
