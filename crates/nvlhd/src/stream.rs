//! Streams: an object's named byte sequences (an image, a thumbnail), stored
//! encoded in arena pages and described by `nvlhd_streams` + `nvlhd_extents`.

use std::io::Read;

use rusqlite::{Connection, OptionalExtension, params};

use crate::allocator::{Alloc, SMALL_LIMIT};
use crate::codec::{
    Codec, Encoded, SEEKABLE_FRAME_SIZE, Seal, TagSink, ZSTD_LEVEL, append_seek_table,
    digest_alongside,
};
use crate::container::{Container, Tx};
use crate::error::{Error, Result};
use crate::page_crypto::{PAYLOAD_LEN, PageBuf, TrailerBuf};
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
    /// [`content_digest`](crate::content_digest) of the stored bytes.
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
        self.delete_stream_by_oid(oid, name)?;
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
        let bytes = data.bytes();
        let layout = extent_list(&extents);
        let core = &self.c.core;
        let scratch = &mut self.scratch;
        // The content digest is hashed while the pages are sealed and written.
        let (digest, seal) =
            digest_alongside(bytes, || write_extents(core, &layout, bytes, scratch))?;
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

    /// Streams bytes from `reader` into the object's stream `name` using
    /// constant (~2 MiB) memory, compressing on the fly with `codec`, hashing
    /// BLAKE3, and sealing pages in batches. Suitable for multi-gigabyte
    /// payloads that should not be buffered in RAM.
    pub fn put_stream_reader(
        &mut self,
        object_id: &str,
        name: &str,
        codec: Codec,
        policy: Alloc,
        mut reader: impl Read,
    ) -> Result<StreamInfo> {
        const BATCH_BYTES: usize = IO_PAGES * PAYLOAD_LEN;
        let oid = self.c.require_object(object_id)?;
        self.delete_stream_by_oid(oid, name)?;

        let mut hasher = blake3::Hasher::new();
        let mut seal = Seal::new();
        let mut extents: Vec<(u64, u64)> = Vec::new();
        let mut stored_size = 0_u64;
        let mut plain_size = 0_u64;
        let mut pending = Vec::with_capacity(BATCH_BYTES);

        let flush_batch = |tx: &mut Tx<'_>,
                           chunk: &[u8],
                           extents: &mut Vec<(u64, u64)>,
                           hasher: &mut blake3::Hasher,
                           seal: &mut Seal,
                           stored_size: &mut u64|
         -> Result<()> {
            let pages = pages_for(chunk.len());
            let allocs = tx.alloc(pages, policy)?;
            let batch_layout = extent_list(&allocs);
            hasher.update(chunk);
            let mut offset = 0_usize;
            for ext in &batch_layout {
                let take = ((ext.page_count as usize) * PAYLOAD_LEN).min(chunk.len() - offset);
                tx.c.core.write_payload_with(
                    ext.start_page,
                    &chunk[offset..offset + take],
                    seal,
                    &mut tx.scratch,
                )?;
                offset += take;
            }
            for (start, count) in allocs {
                push_merged_extent(extents, start, count);
            }
            *stored_size += chunk.len() as u64;
            Ok(())
        };

        let push_stored = |tx: &mut Tx<'_>,
                               mut data: &[u8],
                               pending: &mut Vec<u8>,
                               extents: &mut Vec<(u64, u64)>,
                               hasher: &mut blake3::Hasher,
                               seal: &mut Seal,
                               stored_size: &mut u64|
         -> Result<()> {
            while !data.is_empty() {
                let space = BATCH_BYTES - pending.len();
                let take = space.min(data.len());
                pending.extend_from_slice(&data[..take]);
                data = &data[take..];
                if pending.len() == BATCH_BYTES {
                    flush_batch(tx, pending, extents, hasher, seal, stored_size)?;
                    pending.clear();
                }
            }
            Ok(())
        };

        match codec {
            Codec::None => {
                let mut buf = vec![0_u8; 64 * 1024];
                loop {
                    let n = reader.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    plain_size += n as u64;
                    push_stored(
                        self,
                        &buf[..n],
                        &mut pending,
                        &mut extents,
                        &mut hasher,
                        &mut seal,
                        &mut stored_size,
                    )?;
                }
            }
            Codec::Zstd | Codec::ZstdMax => {
                struct CountingReader<'r, R> {
                    inner: &'r mut R,
                    count: &'r mut u64,
                }
                impl<R: Read> Read for CountingReader<'_, R> {
                    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                        let n = self.inner.read(buf)?;
                        *self.count += n as u64;
                        Ok(n)
                    }
                }
                let level = codec.level().unwrap_or(ZSTD_LEVEL);
                let mut encoder = zstd::stream::read::Encoder::new(
                    CountingReader {
                        inner: &mut reader,
                        count: &mut plain_size,
                    },
                    level,
                )
                .map_err(|_| Error::Invalid("compression failed"))?;
                let mut buf = vec![0_u8; 64 * 1024];
                loop {
                    let n = encoder.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    push_stored(
                        self,
                        &buf[..n],
                        &mut pending,
                        &mut extents,
                        &mut hasher,
                        &mut seal,
                        &mut stored_size,
                    )?;
                }
            }
            Codec::ZstdSeekable => {
                let mut frame_buf = vec![0_u8; SEEKABLE_FRAME_SIZE];
                let mut entries: Vec<(u32, u32)> = Vec::new();
                loop {
                    let mut filled = 0;
                    while filled < SEEKABLE_FRAME_SIZE {
                        let n = reader.read(&mut frame_buf[filled..])?;
                        if n == 0 {
                            break;
                        }
                        filled += n;
                    }
                    if filled == 0 {
                        break;
                    }
                    plain_size += filled as u64;
                    let compressed = zstd::bulk::compress(&frame_buf[..filled], ZSTD_LEVEL)
                        .map_err(|_| Error::Invalid("compression failed"))?;
                    let comp_len = u32::try_from(compressed.len())
                        .map_err(|_| Error::Invalid("compressed frame too large"))?;
                    entries.push((comp_len, filled as u32));
                    push_stored(
                        self,
                        &compressed,
                        &mut pending,
                        &mut extents,
                        &mut hasher,
                        &mut seal,
                        &mut stored_size,
                    )?;
                }
                if plain_size > 0 {
                    let mut table = Vec::with_capacity(entries.len() * 8 + 17);
                    append_seek_table(&mut table, &entries)?;
                    push_stored(
                        self,
                        &table,
                        &mut pending,
                        &mut extents,
                        &mut hasher,
                        &mut seal,
                        &mut stored_size,
                    )?;
                }
            }
        }

        let placement = if extents.is_empty() && !pending.is_empty() && pending.len() < SMALL_LIMIT
        {
            let pages = pages_for(pending.len());
            let start = self.alloc_small(pages)?;
            hasher.update(&pending);
            self.c
                .core
                .write_payload_with(start, &pending, &mut seal, &mut self.scratch)?;
            extents.push((start, pages));
            stored_size += pending.len() as u64;
            Placement::Small
        } else {
            if !pending.is_empty() {
                flush_batch(
                    self,
                    &pending,
                    &mut extents,
                    &mut hasher,
                    &mut seal,
                    &mut stored_size,
                )?;
            }
            Placement::Extents
        };

        let digest = *hasher.finalize().as_bytes();
        let seal_bytes = seal.finish();
        let actual_codec = if stored_size == 0 && plain_size == 0 {
            Codec::None
        } else {
            codec
        };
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
            actual_codec.code(),
            plain_size as i64,
            stored_size as i64,
            digest.as_slice(),
            seal_bytes.as_slice(),
        ])?;
        self.insert_extents(conn.last_insert_rowid(), &extents)?;
        Ok(StreamInfo {
            placement,
            codec: actual_codec,
            plain_size,
            stored_size,
            digest,
        })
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
            .prepare_cached("SELECT sid, placement FROM nvlhd_streams WHERE oid = ?1 AND name = ?2")?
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
        Ok(true)
    }

    /// Removes a stream; its pages are freed when the transaction commits.
    pub fn delete_stream(&mut self, object_id: &str, name: &str) -> Result<bool> {
        let Some(oid) = self.c.object_key(object_id)? else {
            return Ok(false);
        };
        self.delete_stream_by_oid(oid, name)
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
        if let Some(end_page) = extents
            .iter()
            .map(|e| e.start_page + e.page_count)
            .max()
        {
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
    object_id: &str,
    name: &str,
) -> Result<Option<Layout>> {
    let mut stmt = conn.prepare_cached(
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

pub(crate) fn stream_info_on(
    conn: &Connection,
    object_id: &str,
    name: &str,
) -> Result<Option<StreamInfo>> {
    let mut stmt = conn.prepare_cached(
        "SELECT s.placement, s.codec, s.plain_size, s.stored_size, s.digest
         FROM nvlhd_objects o JOIN nvlhd_streams s ON s.oid = o.oid
         WHERE o.id = ?1 AND s.name = ?2",
    )?;
    let mut rows = stmt.query(params![object_id, name])?;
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

pub(crate) fn read_stream_with_info_on(
    conn: &Connection,
    core: &Core,
    object_id: &str,
    name: &str,
) -> Result<(Encoded, StreamInfo)> {
    let Layout {
        info,
        seal,
        extents,
        ..
    } = stream_layout_on(conn, object_id, name)?.ok_or(Error::NotFound("stream"))?;
    let size = usize::try_from(info.stored_size).map_err(|_| Error::corrupt("stream size"))?;
    let mut bytes = vec![0_u8; size];
    let mut read = Seal::new();
    fill_from_extents_on(core, &extents, 0, &mut bytes, Some(&mut read))?;
    if read.finish().as_slice() != seal {
        return Err(Error::corrupt("stream pages do not match its seal"));
    }
    let encoded = Encoded::stored(bytes, info.codec, info.plain_size)?;
    Ok((encoded, info))
}

pub(crate) fn read_stream_into_on(
    conn: &Connection,
    core: &Core,
    object_id: &str,
    name: &str,
    out: &mut Vec<u8>,
) -> Result<()> {
    let Layout {
        info,
        seal,
        extents,
        ..
    } = stream_layout_on(conn, object_id, name)?.ok_or(Error::NotFound("stream"))?;
    let size = usize::try_from(info.stored_size).map_err(|_| Error::corrupt("stream size"))?;
    if info.codec == Codec::None {
        out.clear();
        out.resize(size, 0);
        let mut read = Seal::new();
        fill_from_extents_on(core, &extents, 0, out, Some(&mut read))?;
        if read.finish().as_slice() != seal {
            out.clear();
            return Err(Error::corrupt("stream pages do not match its seal"));
        }
        return Ok(());
    }
    let mut stored = vec![0_u8; size];
    let mut read = Seal::new();
    fill_from_extents_on(core, &extents, 0, &mut stored, Some(&mut read))?;
    if read.finish().as_slice() != seal {
        return Err(Error::corrupt("stream pages do not match its seal"));
    }
    let decoded = Encoded::stored(stored, info.codec, info.plain_size)?.decode()?;
    out.clear();
    out.extend_from_slice(&decoded);
    Ok(())
}

pub(crate) fn read_stream_range_into_on(
    conn: &Connection,
    core: &Core,
    object_id: &str,
    name: &str,
    offset: u64,
    len: u64,
    out: &mut Vec<u8>,
) -> Result<()> {
    let Layout { info, extents, .. } =
        stream_layout_on(conn, object_id, name)?.ok_or(Error::NotFound("stream"))?;
    out.clear();
    let end = offset.saturating_add(len).min(info.stored_size);
    if offset >= end {
        return Ok(());
    }
    out.resize((end - offset) as usize, 0);
    if let Err(error) = fill_from_extents_on(core, &extents, offset, out, None) {
        out.clear();
        return Err(error);
    }
    Ok(())
}

impl Container {
    /// A stream's key, row and extents (in logical order).
    pub(crate) fn stream_layout(&self, object_id: &str, name: &str) -> Result<Option<Layout>> {
        stream_layout_on(self.conn(), object_id, name)
    }

    pub fn stream_info(&self, object_id: &str, name: &str) -> Result<Option<StreamInfo>> {
        stream_info_on(self.conn(), object_id, name)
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
        Ok(self.read_stream_with_info(object_id, name)?.0)
    }

    pub(crate) fn read_stream_with_info(
        &self,
        object_id: &str,
        name: &str,
    ) -> Result<(Encoded, StreamInfo)> {
        read_stream_with_info_on(self.conn(), &self.core, object_id, name)
    }

    /// The stream's decoded bytes.
    pub fn read_stream(&self, object_id: &str, name: &str) -> Result<Vec<u8>> {
        self.read_stream_encoded(object_id, name)?.decode()
    }

    /// Reads the stream's decoded bytes into `out`, reusing its allocation
    /// (zero extra allocation for [`Codec::None`]).
    pub fn read_stream_into(&self, object_id: &str, name: &str, out: &mut Vec<u8>) -> Result<()> {
        read_stream_into_on(self.conn(), &self.core, object_id, name, out)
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
        let mut out = Vec::new();
        self.read_stream_range_into(object_id, name, offset, len, &mut out)?;
        Ok(out)
    }

    /// Like [`Self::read_stream_range`], reusing `out`'s allocation.
    pub fn read_stream_range_into(
        &self,
        object_id: &str,
        name: &str,
        offset: u64,
        len: u64,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        read_stream_range_into_on(self.conn(), &self.core, object_id, name, offset, len, out)
    }
}
