//! Free-space bookkeeping on open and close, and recovery after an unclean
//! close.
//!
//! The arena end is never stored. After a clean close it is the end of the
//! last index extent, log extent, stream extent, segment or free range
//! ([`settle_arena_end`]), and the file is trimmed to it.
//!
//! After an unclean close (`clean == 0`), SQLite replays any committed
//! transactions in the log (and any hot journal) through the VFS. Pages
//! written by uncommitted transactions are then unreferenced. A writable
//! open ([`reconcile`]) collects every live range ([`used_ranges`]: index
//! and log extents from the superblock, plus stream extents and segments
//! from the index), rebuilds `nvlhd_free` and `nvlhd_small_free` as their
//! exact complement, and trims the file after the last live page. A
//! read-only open skips this; the next writable open runs it.
//!
//! Close leaves the container unclean when a `-wal` or `-journal` is still
//! there or a rolled-back write could not return its pages, so the next
//! writable open reconciles. [`Container::repair`](crate::Container::repair)
//! runs the same rebuild on demand.

use rusqlite::{Connection, OptionalExtension, params};

use crate::container::Container;
use crate::error::{Error, Result};
use crate::ids::ObjectIdBuf;
use crate::maintenance::check::PageOwner;
use crate::pages::{ARENA_START, Core};

/// A used range and what holds it, for overlap reports.
#[derive(Debug, Clone)]
pub(crate) struct Used {
    pub start: u64,
    pub count: u64,
    pub owner: PageOwner,
}

fn stream_owner(row: &rusqlite::Row<'_>, object: usize) -> rusqlite::Result<PageOwner> {
    Ok(PageOwner::Stream {
        object: row.get::<_, ObjectIdBuf>(object)?,
        name: row.get(object + 1)?,
    })
}

/// Every range the index references: index extents, the embedded
/// write-ahead log, extent-placed streams and small-object segments.
pub(crate) fn used_ranges(core: &Core, conn: &Connection) -> Result<Vec<Used>> {
    let mut used = Vec::new();
    {
        let state = core.state()?;
        for (start, count) in state.sb.toc_map.extents() {
            used.push(Used {
                start: *start,
                count: u64::from(*count),
                owner: PageOwner::Index,
            });
        }
        if let Some(wal) = state.sb.wal_extent {
            used.push(Used {
                start: wal.start(),
                count: wal.count(),
                owner: PageOwner::Wal,
            });
        }
    }
    let mut stmt = conn.prepare(
        "SELECT e.start_page, e.page_count, o.id, s.name
         FROM nvlhd_extents e
         JOIN nvlhd_streams s ON s.sid = e.sid
         JOIN nvlhd_objects o ON o.oid = s.oid
         WHERE s.placement = 0",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Used {
            start: row.get::<_, i64>(0)? as u64,
            count: row.get::<_, i64>(1)? as u64,
            owner: stream_owner(row, 2)?,
        })
    })?;
    for row in rows {
        used.push(row?);
    }
    let mut stmt = conn.prepare("SELECT start_page, page_count FROM nvlhd_small_segments")?;
    let rows = stmt.query_map([], |row| {
        Ok(Used {
            start: row.get::<_, i64>(0)? as u64,
            count: row.get::<_, i64>(1)? as u64,
            owner: PageOwner::SmallSegment,
        })
    })?;
    for row in rows {
        used.push(row?);
    }
    used.sort_by_key(|range| range.start);
    Ok(used)
}

/// A small-object slot that lies outside every segment.
#[derive(Debug, Clone)]
pub(crate) struct Stray(pub Used);

/// A small-object segment: `(start, count, slots)`.
pub(crate) type Segment = (u64, u64, Vec<Used>);

/// Small-object slots by segment, and the slots outside every segment.
pub(crate) fn small_slots_checked(conn: &Connection) -> Result<(Vec<Segment>, Vec<Stray>)> {
    let mut segments = conn
        .prepare("SELECT start_page, page_count FROM nvlhd_small_segments ORDER BY start_page")?
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                row.get::<_, i64>(1)? as u64,
                Vec::new(),
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut stmt = conn.prepare(
        "SELECT e.start_page, e.page_count, o.id, s.name
         FROM nvlhd_extents e
         JOIN nvlhd_streams s ON s.sid = e.sid
         JOIN nvlhd_objects o ON o.oid = s.oid
         WHERE s.placement = 1 ORDER BY e.start_page",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Used {
            start: row.get::<_, i64>(0)? as u64,
            count: row.get::<_, i64>(1)? as u64,
            owner: stream_owner(row, 2)?,
        })
    })?;
    let mut strays = Vec::new();
    for row in rows {
        let slot = row?;
        match segments
            .iter_mut()
            .rev()
            .find(|(start, _, _)| *start <= slot.start)
            .filter(|(start, count, _)| slot.start + slot.count <= start + count)
        {
            Some(segment) => segment.2.push(slot),
            None => strays.push(Stray(slot)),
        }
    }
    Ok((segments, strays))
}

/// Small-object slots by segment: `(segment start, count, slots)`.
/// [`Error::Corrupt`] if a slot lies outside every segment.
pub(crate) fn small_slots(conn: &Connection) -> Result<Vec<Segment>> {
    let (segments, strays) = small_slots_checked(conn)?;
    if let Some(Stray(slot)) = strays.first() {
        return Err(Error::corrupt(format!(
            "{} lies outside every segment",
            slot.owner
        )));
    }
    Ok(segments)
}

/// Gaps of `[low, high)` not covered by the sorted `used` ranges.
fn gaps(used: &[(u64, u64)], low: u64, high: u64) -> Result<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    let mut cursor = low;
    for &(start, count) in used {
        if start < cursor {
            return Err(Error::corrupt(format!(
                "overlapping ranges at page {start}"
            )));
        }
        if start > cursor {
            out.push((cursor, start - cursor));
        }
        cursor = start + count;
    }
    if high > cursor {
        out.push((cursor, high - cursor));
    }
    Ok(out)
}

/// After a clean close: the arena end from the index, and the file
/// trimmed to it.
pub(crate) fn settle_arena_end(c: &Container) -> Result<()> {
    let conn = c.conn();
    let mut end = ARENA_START;
    {
        let state = c.core.state()?;
        for (start, count) in state.sb.toc_map.extents() {
            end = end.max(start + u64::from(*count));
        }
        if let Some(wal) = state.sb.wal_extent {
            end = end.max(wal.end());
        }
    }
    for table in ["nvlhd_extents", "nvlhd_small_segments", "nvlhd_free"] {
        let max: Option<i64> = conn.query_row(
            &format!("SELECT MAX(start_page + page_count) FROM {table}"),
            [],
            |row| row.get(0),
        )?;
        end = end.max(max.unwrap_or(0) as u64);
    }
    c.core.state()?.arena_end = end;
    if c.core.file_len()? > end * crate::crypto::page_crypto::PAGE_SIZE as u64 {
        c.core.set_len_pages(end)?;
    }
    Ok(())
}

/// After an unclean close: rebuild `nvlhd_free` and `nvlhd_small_free`
/// from what the index references, and trim the file after the last used
/// page.
pub(crate) fn reconcile(c: &Container) -> Result<()> {
    let conn = c.conn();
    let used = used_ranges(&c.core, conn)?;
    let end = used
        .iter()
        .map(|range| range.start + range.count)
        .max()
        .unwrap_or(ARENA_START)
        .max(ARENA_START);
    let pairs = used
        .iter()
        .map(|range| (range.start, range.count))
        .collect::<Vec<_>>();
    let free = gaps(&pairs, ARENA_START, end)?;
    let segments = small_slots(conn)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let written = (|| -> Result<()> {
        conn.execute_batch("DELETE FROM nvlhd_free; DELETE FROM nvlhd_small_free;")?;
        let mut insert =
            conn.prepare("INSERT INTO nvlhd_free (start_page, page_count) VALUES (?1, ?2)")?;
        for (start, count) in free {
            insert.execute(params![start as i64, count as i64])?;
        }
        let mut insert =
            conn.prepare("INSERT INTO nvlhd_small_free (start_page, page_count) VALUES (?1, ?2)")?;
        for (start, count, slots) in segments {
            let slots = slots
                .iter()
                .map(|slot| (slot.start, slot.count))
                .collect::<Vec<_>>();
            for (gap_start, gap_count) in gaps(&slots, start, start + count)? {
                insert.execute(params![gap_start as i64, gap_count as i64])?;
            }
        }
        conn.execute_batch("COMMIT")?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(error);
    }
    c.core.state()?.arena_end = end;
    c.core.set_len_pages(end)?;
    c.cache.replace(None);
    Ok(())
}

impl Container {
    /// Rebuilds both free lists from what the index references and trims
    /// the file after the last used page: the recovery an unclean open
    /// runs. It fixes the problems
    /// [`Problem::fixed_by_repair`](crate::Problem::fixed_by_repair) names:
    /// leaked pages, and free ranges that are empty, doubly free or overlap
    /// data. It does not fix data that overlaps other data, or damaged
    /// streams.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] on a read-only container; [`Error::Corrupt`] if
    /// two ranges of data overlap; I/O and index errors.
    pub fn repair(&mut self) -> Result<()> {
        self.require_writable()?;
        reconcile(self)
    }
}

/// On close: a free range that ends at the arena end goes back to the OS.
pub(crate) fn trim_tail(core: &Core, conn: &Connection) -> Result<()> {
    let end = core.arena_end()?;
    let tail: Option<(i64, i64)> = conn
        .query_row(
            "SELECT start_page, page_count FROM nvlhd_free
             WHERE start_page + page_count = ?1",
            params![end as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();
    // A range an open reader still reads stays allocated to the file.
    let tail = tail.filter(|(start, count)| !core.is_pinned(*start as u64, *count as u64));
    let Some((start, _)) = tail else {
        if core.file_len()? > end * crate::crypto::page_crypto::PAGE_SIZE as u64 {
            core.set_len_pages(end)?;
        }
        return Ok(());
    };
    conn.execute(
        "DELETE FROM nvlhd_free WHERE start_page = ?1",
        params![start],
    )?;
    core.state()?.arena_end = start as u64;
    core.set_len_pages(start as u64)?;
    Ok(())
}

/// The free tail [`release_on_close`] took off the free list.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReleasedTail {
    /// Where the free tail started, if there was one.
    start: Option<u64>,
    /// The arena end it reached.
    end: u64,
}

/// On close, while the index is still in write-ahead-log mode: checkpoints
/// (so any growth of the index happens now, at the arena end, past an
/// embedded log), then in one logged transaction returns the embedded
/// log's extent to the free list and takes the free range that ends at the
/// arena end off it. The file keeps its length until [`trim_released`],
/// after the log is gone: an embedded log may lie in that range.
///
/// A crash before the superblock is marked clean leaves the superblock
/// still naming the log's extent, which the next open's [`reconcile`]
/// counts as used.
pub(crate) fn release_on_close(core: &Core, conn: &Connection) -> Result<ReleasedTail> {
    crate::index::toc::checkpoint(conn)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    if let Some(wal) = core.wal_extent()? {
        crate::pages::allocator::insert_free(conn, wal)?;
    }
    let end = core.arena_end()?;
    let tail: Option<(i64, i64)> = conn
        .query_row(
            "SELECT start_page, page_count FROM nvlhd_free
             WHERE start_page + page_count = ?1",
            params![end as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    // A range an open reader still reads stays allocated to the file.
    let tail = tail.filter(|(start, count)| !core.is_pinned(*start as u64, *count as u64));
    if let Some((start, _)) = tail {
        conn.execute(
            "DELETE FROM nvlhd_free WHERE start_page = ?1",
            params![start],
        )?;
    }
    conn.execute_batch("COMMIT")?;
    Ok(ReleasedTail {
        start: tail.map(|(start, _)| start as u64),
        end,
    })
}

/// After the log is gone: cuts the file at the start of the tail
/// [`release_on_close`] took. Returns `false` if the index grew at the
/// arena end since, leaving the tail neither free nor used.
pub(crate) fn trim_released(core: &Core, tail: ReleasedTail) -> Result<bool> {
    let end = {
        let mut state = core.state()?;
        if tail.start.is_some() && state.arena_end != tail.end {
            return Ok(false);
        }
        if let Some(start) = tail.start {
            state.arena_end = start;
        }
        state.arena_end
    };
    if core.file_len()? > end * crate::crypto::page_crypto::PAGE_SIZE as u64 {
        core.set_len_pages(end)?;
    }
    Ok(true)
}
