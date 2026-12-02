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
    /// Decrypted payload of consecutive pages from `.0` (logical page).
    buffered: Option<(u64, Vec<u8>)>,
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
            buffered: None,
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

    /// Makes sure the page holding `logical` is buffered.
    fn fill(&mut self, logical: u64) -> Result<()> {
        if let Some((first, bytes)) = &self.buffered {
            let pages = (bytes.len() / PAYLOAD_LEN) as u64;
            if logical >= *first && logical < first + pages {
                return Ok(());
            }
        }
        let extent = self
            .extents
            .iter()
            .find(|e| logical >= e.logical_page && logical < e.logical_page + e.page_count)
            .ok_or_else(|| Error::corrupt("stream position outside its extents"))?;
        let offset = logical - extent.logical_page;
        let pages = (extent.page_count - offset).min(READ_AHEAD_PAGES);
        let payload = self
            .c
            .core
            .read_payload(extent.start_page + offset, pages)?;
        self.buffered = Some((logical, payload));
        Ok(())
    }
}

impl Read for StreamReader<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.pos >= self.info.stored_size || out.is_empty() {
            return Ok(0);
        }
        let logical = self.pos / PAYLOAD_LEN as u64;
        self.fill(logical).map_err(std::io::Error::other)?;
        let (first, bytes) = self.buffered.as_ref().expect("filled above");
        let at = (self.pos - first * PAYLOAD_LEN as u64) as usize;
        let available = (bytes.len() - at).min((self.info.stored_size - self.pos) as usize);
        let take = available.min(out.len());
        out[..take].copy_from_slice(&bytes[at..at + take]);
        self.pos += take as u64;
        Ok(take)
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
