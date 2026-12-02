//! Streams: an object's named byte sequences (an image, a thumbnail), stored
//! encoded in arena pages and described by `nvlhd_streams` + `nvlhd_extents`.

use rusqlite::{OptionalExtension, params};

use crate::allocator::{Alloc, SMALL_LIMIT};
use crate::codec::{Codec, Encoded, sha256};
use crate::container::{Container, Tx};
use crate::error::{Error, Result};
use crate::page_crypto::PAYLOAD_LEN;
use crate::pages::pages_for;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Extents,
    Small,
}

impl Placement {
    fn code(self) -> i64 {
        match self {
            Self::Extents => 0,
            Self::Small => 1,
        }
    }

    fn from_code(code: i64) -> Result<Self> {
        match code {
            0 => Ok(Self::Extents),
            1 => Ok(Self::Small),
            _ => Err(Error::corrupt("unknown stream placement")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamInfo {
    pub placement: Placement,
    pub codec: Codec,
    pub plain_size: u64,
    pub stored_size: u64,
    pub digest: [u8; 32],
}

/// One extent of a stream: `page_count` pages from `start_page`, holding
/// the stream's pages from `logical_page` on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub logical_page: u64,
    pub start_page: u64,
    pub page_count: u64,
}

impl Tx<'_> {
    /// Stores `data` as the object's stream `name`, replacing any previous
    /// one (its pages are freed when this transaction commits).
    pub fn put_stream(&mut self, object_id: &str, name: &str, data: &Encoded) -> Result<()> {
        self.put_stream_with(object_id, name, data, Alloc::BestFit)
    }

    pub fn put_stream_with(
        &mut self,
        object_id: &str,
        name: &str,
        data: &Encoded,
        policy: Alloc,
    ) -> Result<()> {
        self.delete_stream(object_id, name)?;
        let pages = pages_for(data.bytes.len());
        let placement = if !data.bytes.is_empty() && data.bytes.len() < SMALL_LIMIT {
            Placement::Small
        } else {
            Placement::Extents
        };
        let extents = match placement {
            Placement::Small => vec![(self.alloc_small(pages)?, pages)],
            Placement::Extents => self.alloc(pages, policy)?,
        };
        self.write_stream_rows(object_id, name, data, placement, &extents)
    }

    fn write_stream_rows(
        &mut self,
        object_id: &str,
        name: &str,
        data: &Encoded,
        placement: Placement,
        extents: &[(u64, u64)],
    ) -> Result<()> {
        let core = &self.c.core;
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO nvlhd_streams
                (object_id, name, placement, codec, plain_size, stored_size, digest)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?
        .execute(params![
            object_id,
            name,
            placement.code(),
            data.codec.code(),
            data.plain_size as i64,
            data.bytes.len() as i64,
            data.digest().as_slice(),
        ])?;
        let mut insert = conn.prepare_cached(
            "INSERT INTO nvlhd_extents (object_id, stream, logical_page, start_page, page_count)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut logical = 0_u64;
        for (start, count) in extents {
            let from = (logical as usize * PAYLOAD_LEN).min(data.bytes.len());
            let to = ((logical + count) as usize * PAYLOAD_LEN).min(data.bytes.len());
            core.write_payload(*start, &data.bytes[from..to])?;
            insert.execute(params![
                object_id,
                name,
                logical as i64,
                *start as i64,
                *count as i64
            ])?;
            logical += count;
        }
        Ok(())
    }

    /// Removes a stream; its pages are freed when the transaction commits.
    pub fn delete_stream(&mut self, object_id: &str, name: &str) -> Result<bool> {
        let Some(info) = self.c.stream_info(object_id, name)? else {
            return Ok(false);
        };
        for extent in self.c.stream_extents(object_id, name)? {
            match info.placement {
                Placement::Small => self.free_small(extent.start_page, extent.page_count),
                Placement::Extents => self.free(extent.start_page, extent.page_count),
            }
        }
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_streams WHERE object_id = ?1 AND name = ?2")?
            .execute(params![object_id, name])?;
        Ok(true)
    }

    /// Moves an extent-placed stream to lower free addresses (compaction):
    /// its pages are re-encrypted at their new position, the digest stays.
    /// Returns whether it moved.
    pub fn relocate_stream(&mut self, object_id: &str, name: &str) -> Result<bool> {
        let Some(info) = self.c.stream_info(object_id, name)? else {
            return Ok(false);
        };
        if info.placement != Placement::Extents || info.stored_size == 0 {
            return Ok(false);
        }
        let extents = self.c.stream_extents(object_id, name)?;
        let first = extents.first().map_or(u64::MAX, |extent| extent.start_page);
        let pages = pages_for(info.stored_size as usize);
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
        let stored = self.c.read_stream_encoded(object_id, name)?;
        self.put_stream_with(object_id, name, &stored, Alloc::LowestBelow(first))?;
        Ok(true)
    }
}

impl Container {
    pub fn stream_info(&self, object_id: &str, name: &str) -> Result<Option<StreamInfo>> {
        let row: Option<(i64, i64, i64, i64, Vec<u8>)> = self
            .conn()
            .prepare_cached(
                "SELECT placement, codec, plain_size, stored_size, digest
                 FROM nvlhd_streams WHERE object_id = ?1 AND name = ?2",
            )?
            .query_row(params![object_id, name], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })
            .optional()?;
        row.map(|(placement, codec, plain_size, stored_size, digest)| {
            Ok(StreamInfo {
                placement: Placement::from_code(placement)?,
                codec: Codec::from_code(codec)?,
                plain_size: plain_size as u64,
                stored_size: stored_size as u64,
                digest: digest
                    .try_into()
                    .map_err(|_| Error::corrupt("stream digest length"))?,
            })
        })
        .transpose()
    }

    pub fn stream_extents(&self, object_id: &str, name: &str) -> Result<Vec<Extent>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT logical_page, start_page, page_count FROM nvlhd_extents
             WHERE object_id = ?1 AND stream = ?2 ORDER BY logical_page",
        )?;
        let rows = stmt
            .query_map(params![object_id, name], |row| {
                Ok(Extent {
                    logical_page: row.get::<_, i64>(0)? as u64,
                    start_page: row.get::<_, i64>(1)? as u64,
                    page_count: row.get::<_, i64>(2)? as u64,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The stream's stored (encoded) bytes, checked against its digest.
    pub fn read_stream_encoded(&self, object_id: &str, name: &str) -> Result<Encoded> {
        let info = self
            .stream_info(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        let extents = self.stream_extents(object_id, name)?;
        // Room for the last extent's pages with their trailers, which
        // `read_payload_into` needs before it packs them down.
        let room = extents.iter().map(|extent| extent.page_count).sum::<u64>() as usize
            * crate::page_crypto::PAGE_SIZE;
        let mut bytes = Vec::with_capacity(room);
        for extent in extents {
            if extent.logical_page * PAYLOAD_LEN as u64 != bytes.len() as u64 {
                return Err(Error::corrupt("stream extents are not contiguous"));
            }
            self.core
                .read_payload_into(extent.start_page, extent.page_count, &mut bytes)?;
        }
        if (bytes.len() as u64) < info.stored_size {
            return Err(Error::corrupt("stream shorter than recorded"));
        }
        bytes.truncate(info.stored_size as usize);
        if sha256(&bytes) != info.digest {
            return Err(Error::corrupt("stream digest mismatch"));
        }
        Ok(Encoded::stored(bytes, info.codec, info.plain_size))
    }

    /// The stream's decoded bytes.
    pub fn read_stream(&self, object_id: &str, name: &str) -> Result<Vec<u8>> {
        self.read_stream_encoded(object_id, name)?.decode()
    }

    /// `len` stored bytes from `offset`, reading only the pages that hold
    /// them. Not digest checked (each page is still authenticated).
    pub fn read_stream_range(
        &self,
        object_id: &str,
        name: &str,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>> {
        let info = self
            .stream_info(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        let end = (offset + len).min(info.stored_size);
        if offset >= end {
            return Ok(Vec::new());
        }
        let first_page = offset / PAYLOAD_LEN as u64;
        let last_page = (end - 1) / PAYLOAD_LEN as u64;
        // Room for the touched pages with their trailers (see
        // `read_payload_into`).
        let mut out = Vec::with_capacity(
            (last_page - first_page + 1) as usize * crate::page_crypto::PAGE_SIZE,
        );
        for extent in self.stream_extents(object_id, name)? {
            let lo = extent.logical_page.max(first_page);
            let hi = (extent.logical_page + extent.page_count).min(last_page + 1);
            if lo >= hi {
                continue;
            }
            let kept = out.len();
            self.core.read_payload_into(
                extent.start_page + (lo - extent.logical_page),
                hi - lo,
                &mut out,
            )?;
            // Keep `[from, to)` of what was just appended.
            let base = lo * PAYLOAD_LEN as u64;
            let from = (offset.max(base) - base) as usize;
            let to = (end.min(hi * PAYLOAD_LEN as u64) - base) as usize;
            out.truncate(kept + to);
            out.drain(kept..kept + from);
        }
        Ok(out)
    }
}
