//! Streams: an object's named byte sequences (an image, a thumbnail), stored
//! encoded in arena pages and described by `nvlhd_streams` + `nvlhd_extents`.

use rusqlite::params;

use crate::allocator::{Alloc, SMALL_LIMIT};
use crate::codec::{Codec, Encoded, Seal, TagSink, sha256_alongside};
use crate::container::{Container, Tx};
use crate::error::{Error, Result};
use crate::page_crypto::PAYLOAD_LEN;
use crate::pages::{Core, IO_PAGES, pages_for};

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

    pub(crate) fn from_code(code: i64) -> Result<Self> {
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

/// A stream's row and where its pages are, from one query.
pub(crate) struct Layout {
    pub(crate) sid: i64,
    pub(crate) info: StreamInfo,
    /// See [`Seal`].
    pub(crate) seal: Vec<u8>,
    pub(crate) extents: Vec<Extent>,
}

/// The `placement, codec, plain_size, stored_size, digest` columns of
/// `nvlhd_streams`, from `at` on.
pub(crate) fn info_from_row(row: &rusqlite::Row<'_>, at: usize) -> Result<StreamInfo> {
    let digest: Vec<u8> = row.get(at + 4)?;
    Ok(StreamInfo {
        placement: Placement::from_code(row.get(at)?)?,
        codec: Codec::from_code(row.get(at + 1)?)?,
        plain_size: row.get::<_, i64>(at + 2)? as u64,
        stored_size: row.get::<_, i64>(at + 3)? as u64,
        digest: digest
            .try_into()
            .map_err(|_| Error::corrupt("stream digest length"))?,
    })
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
        let oid = self.c.require_object(object_id)?;
        self.delete_stream(object_id, name)?;
        let pages = pages_for(data.bytes().len());
        let placement = if !data.bytes().is_empty() && data.bytes().len() < SMALL_LIMIT {
            Placement::Small
        } else {
            Placement::Extents
        };
        let extents = match placement {
            Placement::Small => vec![(self.alloc_small(pages)?, pages)],
            Placement::Extents => self.alloc(pages, policy)?,
        };
        let core = &self.c.core;
        let bytes = data.bytes();
        // The content digest is hashed while the pages are sealed and written.
        let (digest, seal) = sha256_alongside(bytes, || {
            let mut seal = Seal::new();
            let mut from = 0;
            for &(start, count) in &extents {
                let to = (from + count as usize * PAYLOAD_LEN).min(bytes.len());
                core.write_payload(start, &bytes[from..to], &mut seal)?;
                from = to;
            }
            Ok(seal.finish())
        })?;
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO nvlhd_streams
                (oid, name, placement, codec, plain_size, stored_size, digest, seal)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?
        .execute(params![
            oid,
            name,
            placement.code(),
            data.codec().code(),
            data.plain_size() as i64,
            bytes.len() as i64,
            digest.as_slice(),
            seal.as_slice(),
        ])?;
        self.insert_extents(conn.last_insert_rowid(), &extents)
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

    /// Removes a stream; its pages are freed when the transaction commits.
    pub fn delete_stream(&mut self, object_id: &str, name: &str) -> Result<bool> {
        let Some(layout) = self.c.stream_layout(object_id, name)? else {
            return Ok(false);
        };
        for extent in &layout.extents {
            self.free_stream_pages(layout.info.placement, extent.start_page, extent.page_count);
        }
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_streams WHERE sid = ?1")?
            .execute(params![layout.sid])?;
        Ok(true)
    }

    /// Moves an extent-placed stream to lower free addresses (compaction):
    /// its pages are re-encrypted at their new position, nothing else is
    /// touched. Returns whether it moved.
    pub fn relocate_stream(&mut self, object_id: &str, name: &str) -> Result<bool> {
        let Some(layout) = self.c.stream_layout(object_id, name)? else {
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
        let targets = self.alloc(pages, Alloc::LowestBelow(first))?;
        // Walk the old and new extents together, moving the overlap of each
        // pair: logical pages keep their order.
        let mut old = layout.extents.iter().map(|e| (e.start_page, e.page_count));
        let mut new = targets.iter().copied();
        let (mut from, mut to) = (old.next(), new.next());
        let mut seal = Seal::new();
        while let (Some((from_start, from_left)), Some((to_start, to_left))) = (from, to) {
            let run = from_left.min(to_left);
            self.c
                .core
                .move_pages(from_start, to_start, run, Some(&mut seal))?;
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

/// Reads at least this many bytes per thread when a read is split.
const PARALLEL_SPAN: usize = 2 << 20;
/// At most this many threads per read.
const PARALLEL_THREADS: usize = 4;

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

impl Container {
    /// A stream's key, row and extents (in logical order).
    pub(crate) fn stream_layout(&self, object_id: &str, name: &str) -> Result<Option<Layout>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT s.sid, s.placement, s.codec, s.plain_size, s.stored_size, s.digest,
                    s.seal, e.logical_page, e.start_page, e.page_count
             FROM nvlhd_objects o
             JOIN nvlhd_streams s ON s.oid = o.oid
             LEFT JOIN nvlhd_extents e ON e.sid = s.sid
             WHERE o.id = ?1 AND s.name = ?2
             ORDER BY e.logical_page",
        )?;
        let mut rows = stmt.query(params![object_id, name])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let mut layout = Layout {
            sid: row.get(0)?,
            info: info_from_row(row, 1)?,
            seal: row.get(6)?,
            extents: Vec::with_capacity(1),
        };
        let mut row = Some(row);
        while let Some(current) = row {
            if let Some(logical_page) = current.get::<_, Option<i64>>(7)? {
                layout.extents.push(Extent {
                    logical_page: logical_page as u64,
                    start_page: current.get::<_, i64>(8)? as u64,
                    page_count: current.get::<_, i64>(9)? as u64,
                });
            }
            row = rows.next()?;
        }
        Ok(Some(layout))
    }

    pub fn stream_info(&self, object_id: &str, name: &str) -> Result<Option<StreamInfo>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT s.placement, s.codec, s.plain_size, s.stored_size, s.digest
             FROM nvlhd_objects o JOIN nvlhd_streams s ON s.oid = o.oid
             WHERE o.id = ?1 AND s.name = ?2",
        )?;
        let mut rows = stmt.query(params![object_id, name])?;
        rows.next()?.map(|row| info_from_row(row, 0)).transpose()
    }

    pub fn stream_extents(&self, object_id: &str, name: &str) -> Result<Vec<Extent>> {
        Ok(self
            .stream_layout(object_id, name)?
            .map(|layout| layout.extents)
            .unwrap_or_default())
    }

    /// The stream's stored (encoded) bytes. Every page is authenticated,
    /// and their tags must match the stream's seal: the pages are exactly
    /// the ones its last write committed.
    pub fn read_stream_encoded(&self, object_id: &str, name: &str) -> Result<Encoded> {
        let Layout {
            info,
            seal,
            extents,
            ..
        } = self
            .stream_layout(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        let size = usize::try_from(info.stored_size).map_err(|_| Error::corrupt("stream size"))?;
        let mut bytes = vec![0_u8; size];
        let mut read = Seal::new();
        self.fill_from_extents(&extents, 0, &mut bytes, Some(&mut read))?;
        if read.finish().as_slice() != seal {
            return Err(Error::corrupt("stream pages do not match its seal"));
        }
        Encoded::stored(bytes, info.codec, info.plain_size)
    }

    /// Fills `out` with the stored bytes from `offset` on; `seal`, if
    /// given, takes each page's tag in order. Large reads are split by
    /// pages across a few threads: pages decrypt independently, and AES is
    /// the bound once SHA-256 is out of the read path.
    pub(crate) fn fill_from_extents(
        &self,
        extents: &[Extent],
        offset: u64,
        out: &mut [u8],
        seal: Option<&mut Seal>,
    ) -> Result<()> {
        let pieces = pieces(extents, offset, out.len())?;
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(PARALLEL_THREADS)
            .min(out.len() / PARALLEL_SPAN);
        if threads < 2 {
            let mut seal = seal;
            let mut rest = out;
            for piece in pieces {
                let (head, tail) = std::mem::take(&mut rest).split_at_mut(piece.len);
                self.core.read_payload(
                    piece.start_page,
                    piece.offset,
                    head,
                    seal.as_deref_mut().map(|seal| seal as &mut dyn TagSink),
                )?;
                rest = tail;
            }
            return Ok(());
        }
        // Contiguous runs of pieces, about equal in bytes, one per thread.
        let share = out.len().div_ceil(threads);
        let mut groups: Vec<(Vec<Piece>, &mut [u8])> = Vec::with_capacity(threads);
        let mut rest = out;
        let mut pieces = pieces.into_iter().peekable();
        while pieces.peek().is_some() {
            let mut group = Vec::new();
            let mut bytes = 0;
            while let Some(piece) = pieces.next_if(|_| bytes < share) {
                bytes += piece.len;
                group.push(piece);
            }
            let (head, tail) = std::mem::take(&mut rest).split_at_mut(bytes);
            groups.push((group, head));
            rest = tail;
        }
        let core: &Core = &self.core;
        let tags = std::thread::scope(|scope| {
            let workers = groups
                .into_iter()
                .map(|(group, mut out)| {
                    scope.spawn(move || -> Result<Vec<u8>> {
                        let mut tags = Vec::new();
                        for piece in group {
                            let (head, tail) = std::mem::take(&mut out).split_at_mut(piece.len);
                            core.read_payload(
                                piece.start_page,
                                piece.offset,
                                head,
                                Some(&mut tags),
                            )?;
                            out = tail;
                        }
                        Ok(tags)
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
                .collect::<Result<Vec<_>>>()
        })?;
        if let Some(seal) = seal {
            for part in tags {
                seal.add(&part);
            }
        }
        Ok(())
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
        let Layout { info, extents, .. } = self
            .stream_layout(object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        let end = offset.saturating_add(len).min(info.stored_size);
        if offset >= end {
            return Ok(Vec::new());
        }
        let mut out = vec![0_u8; (end - offset) as usize];
        self.fill_from_extents(&extents, offset, &mut out, None)?;
        Ok(out)
    }
}
