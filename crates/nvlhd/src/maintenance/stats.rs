//! [`ContainerStats`]: where a container's pages go, and how much of the
//! file compaction and trimming would give back.

use std::collections::BTreeMap;

use rusqlite::Connection;

use crate::crypto::page_crypto::PAGE_SIZE;
use crate::error::Result;
use crate::pages::{ARENA_START, Core};

/// Space use, from [`ReadOps::stats`](crate::ReadOps::stats).
///
/// The file is a header of 16 pages, then the *arena*: every page after
/// it up to the last one in use. Arena pages hold the index, streams
/// (extent-placed, or packed in small-object segments), the embedded
/// write-ahead log, or are free. All counts are 4 KiB pages unless named
/// `_bytes`.
///
/// [`Self::reclaimable_bytes`] says what
/// [`Container::compact`](crate::Container::compact) would give back,
/// [`Self::trimmable_bytes`] what [`Container::trim`](crate::Container::trim)
/// alone would, and [`Self::fragmentation`] how much of the used space is
/// holes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ContainerStats {
    /// Length of the container file in bytes.
    pub file_size: u64,
    /// Pages in the arena: from the end of the header to the end of the
    /// last range in use or on the free list.
    pub arena_pages: u64,
    /// Pages mapped for the index: its extents, including pages reserved
    /// for growth that hold nothing yet.
    pub index_mapped_pages: u64,
    /// Pages the index (SQLite's database) uses.
    pub index_used_pages: u64,
    /// Pages of extent-placed streams (streams of 64 KiB and more).
    pub stream_pages: u64,
    /// Pages of small-object segments, which pack small streams in 1 MiB
    /// runs; includes their free slots.
    pub small_segment_pages: u64,
    /// Free slots inside small-object segments. New small streams reuse
    /// them; compaction moves segments whole, so it does not give them
    /// back.
    pub small_free_pages: u64,
    /// Pages on the main free list, anywhere in the arena.
    pub free_pages: u64,
    /// The free pages that end the arena: what [`Container::trim`] hands
    /// back to the OS. Part of `free_pages`.
    ///
    /// [`Container::trim`]: crate::Container::trim
    pub tail_free_pages: u64,
    /// Pages of the write-ahead log kept inside the file (0 with a sidecar
    /// log).
    pub wal_pages: u64,
    /// Number of objects.
    pub objects: u64,
    /// Number of streams.
    pub streams: u64,
    /// Bytes of the write-ahead log not yet checkpointed into the index.
    pub wal_bytes: u64,
    /// What a compaction would give back: see [`Self::reclaimable_bytes`].
    reclaimable: u64,
}

impl ContainerStats {
    /// Bytes past the end of the arena: a file longer than what it holds,
    /// which a trim truncates.
    fn slack_bytes(&self) -> u64 {
        self.file_size
            .saturating_sub((ARENA_START + self.arena_pages) * PAGE_SIZE as u64)
    }

    /// The bytes [`Container::compact`](crate::Container::compact) (which
    /// trims at the end) would give back now: the file size minus the size
    /// it would leave.
    ///
    /// Worked out by playing compaction's moves on the current layout:
    /// each stream moves when the free space below it holds it; a
    /// small-object segment or an index extent moves only into one free
    /// range below it that holds it whole. So a hole too small for the
    /// index extent after it stays, and is not counted. Neither are free
    /// slots inside small-object segments, the embedded write-ahead log,
    /// or leaked pages ([`Container::repair`](crate::Container::repair)
    /// returns those). Pages a [`StreamReader`](crate::StreamReader) still
    /// reads, which compaction leaves alone, are counted as if free.
    #[must_use]
    pub fn reclaimable_bytes(&self) -> u64 {
        self.reclaimable
    }

    /// The bytes [`Container::trim`](crate::Container::trim) gives back
    /// without moving anything: the free pages at the end of the arena,
    /// plus any file length past it.
    #[must_use]
    pub fn trimmable_bytes(&self) -> u64 {
        self.tail_free_pages * PAGE_SIZE as u64 + self.slack_bytes()
    }

    /// The share of the used arena that is holes, in `0.0..=1.0`: free
    /// pages before the last page in use, over all pages before it.
    ///
    /// ```text
    /// fragmentation = (free_pages - tail_free_pages)
    ///               / (arena_pages - tail_free_pages)
    /// ```
    ///
    /// `0.0` means the data is packed at the front (any free tail is a
    /// trim away); `0.25` means a quarter of the space up to the last used
    /// page is free. Free slots inside small-object segments do not count:
    /// compaction does not reclaim them. A hint for when to compact; see
    /// [`Self::reclaimable_bytes`] for how much it would give back.
    #[must_use]
    pub fn fragmentation(&self) -> f64 {
        let used_span = self.arena_pages.saturating_sub(self.tail_free_pages);
        if used_span == 0 {
            return 0.0;
        }
        let holes = self.free_pages.saturating_sub(self.tail_free_pages);
        (holes as f64 / used_span as f64).clamp(0.0, 1.0)
    }
}

/// Bytes in the write-ahead log, not yet checkpointed into the index.
pub(crate) fn wal_bytes(core: &Core) -> u64 {
    core.shared_wal
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|w| w.read().ok().map(|s| s.len() as u64))
        })
        .unwrap_or(0)
}

pub(crate) fn stats_on(core: &Core, conn: &Connection) -> Result<ContainerStats> {
    let file_size = core.file_len()?;
    let (arena_end, index_mapped_pages, wal_pages) = {
        let state = core.state()?;
        (
            state.arena_end,
            state.sb.toc_map.capacity_pages(),
            state.sb.wal_extent.map_or(0, |wal| wal.count()),
        )
    };
    let count = |sql: &str| -> Result<u64> {
        let value: i64 = conn.prepare_cached(sql)?.query_row([], |row| row.get(0))?;
        Ok(value.max(0) as u64)
    };
    let tail_free_pages: i64 = conn
        .prepare_cached(
            "SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_free
             WHERE start_page + page_count = ?1",
        )?
        .query_row([arena_end as i64], |row| row.get(0))?;
    let wal_bytes = wal_bytes(core);
    let compacted_end = compacted_arena_end(core, conn, arena_end)?;
    Ok(ContainerStats {
        file_size,
        arena_pages: arena_end.saturating_sub(ARENA_START),
        index_mapped_pages,
        index_used_pages: count("PRAGMA page_count")?,
        stream_pages: count(
            "SELECT COALESCE(SUM(e.page_count), 0)
             FROM nvlhd_extents e JOIN nvlhd_streams s ON s.sid = e.sid
             WHERE s.placement = 0",
        )?,
        small_segment_pages: count(
            "SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_small_segments",
        )?,
        small_free_pages: count("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_small_free")?,
        free_pages: count("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_free")?,
        tail_free_pages: tail_free_pages.max(0) as u64,
        wal_pages,
        objects: count("SELECT COUNT(*) FROM nvlhd_objects")?,
        streams: count("SELECT COUNT(*) FROM nvlhd_streams")?,
        wal_bytes,
        reclaimable: file_size.saturating_sub(compacted_end * PAGE_SIZE as u64),
    })
}

/// The free list as compaction sees it: ranges by first page, merged.
#[derive(Default)]
struct FreeList(BTreeMap<u64, u64>);

impl FreeList {
    fn insert(&mut self, mut start: u64, mut count: u64) {
        if count == 0 {
            return;
        }
        if let Some((&before, &before_count)) = self.0.range(..start).next_back()
            && before + before_count == start
        {
            self.0.remove(&before);
            start = before;
            count += before_count;
        }
        if let Some(after_count) = self.0.remove(&(start + count)) {
            count += after_count;
        }
        self.0.insert(start, count);
    }

    /// Free pages in ranges that start below `below`.
    fn room_below(&self, below: u64) -> u64 {
        self.0
            .range(..below)
            .map(|(start, count)| (*count).min(below - start))
            .sum()
    }

    /// Takes `pages` from the lowest ranges below `below`, as
    /// `Policy::LowestBelow` does, and returns the pieces. The caller
    /// checked there is room.
    fn take_lowest_below(&mut self, below: u64, mut pages: u64) -> Vec<(u64, u64)> {
        let mut pieces = Vec::new();
        while pages > 0 {
            let Some((&start, &count)) = self.0.range(..below).next() else {
                break;
            };
            let take = count.min(pages);
            self.0.remove(&start);
            if count > take {
                self.0.insert(start + take, count - take);
            }
            pieces.push((start, take));
            pages -= take;
        }
        pieces
    }

    /// Takes `pages` from the lowest range below `below` that holds them
    /// whole, as segment and index moves do. Returns where they went.
    fn take_fit_below(&mut self, below: u64, pages: u64) -> Option<u64> {
        let (&start, &count) = self.0.range(..below).find(|(_, count)| **count >= pages)?;
        self.0.remove(&start);
        if count > pages {
            self.0.insert(start + pages, count - pages);
        }
        Some(start)
    }
}

/// Where the arena would end after a compaction and its trim: the moves
/// of [`Container::compact`](crate::Container::compact) played on the
/// layout as it is, in the same order and batches.
fn compacted_arena_end(core: &Core, conn: &Connection, arena_end: u64) -> Result<u64> {
    use crate::maintenance::compact::{BATCH_PAGES, BATCH_STREAMS};

    let mut free = FreeList::default();
    for row in conn
        .prepare_cached("SELECT start_page, page_count FROM nvlhd_free")?
        .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?
    {
        let (start, count) = row?;
        free.insert(start.max(0) as u64, count.max(0) as u64);
    }
    // Extent-placed streams by where they start, each with its extents.
    let mut streams: Vec<Vec<(u64, u64)>> = Vec::new();
    {
        let mut stmt = conn.prepare_cached(
            "SELECT e.sid, e.start_page, e.page_count FROM nvlhd_extents e
             JOIN nvlhd_streams s ON s.sid = e.sid
             WHERE s.placement = 0 ORDER BY e.sid, e.logical_page",
        )?;
        let mut rows = stmt.query([])?;
        let mut last_sid = None;
        while let Some(row) = rows.next()? {
            let sid: i64 = row.get(0)?;
            let extent = (row.get::<_, i64>(1)? as u64, row.get::<_, i64>(2)? as u64);
            match streams.last_mut() {
                Some(extents) if last_sid == Some(sid) => extents.push(extent),
                _ => streams.push(vec![extent]),
            }
            last_sid = Some(sid);
        }
    }
    streams.sort_by_key(|extents| extents[0].0);
    let mut segments = conn
        .prepare_cached(
            "SELECT start_page, page_count FROM nvlhd_small_segments ORDER BY start_page",
        )?
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let (mut index, wal) = {
        let state = core.state()?;
        let index = state
            .sb
            .toc_map
            .extents()
            .iter()
            .map(|(start, count)| (*start, u64::from(*count)))
            .collect::<Vec<_>>();
        (
            index,
            state.sb.wal_extent.map(|wal| (wal.start(), wal.count())),
        )
    };

    // Where data is once compaction is done: the embedded log and leaked
    // pages (neither free nor referenced) never move.
    let mut placed = wal.into_iter().collect::<Vec<_>>();
    {
        let mut ranges = streams
            .iter()
            .flatten()
            .chain(&segments)
            .chain(&index)
            .chain(&placed)
            .copied()
            .chain(free.0.iter().map(|(start, count)| (*start, *count)))
            .collect::<Vec<_>>();
        ranges.sort_unstable();
        let mut cursor = ARENA_START;
        for (start, count) in ranges {
            if start > cursor {
                placed.push((cursor, start - cursor));
            }
            cursor = cursor.max(start + count);
        }
        if arena_end > cursor {
            placed.push((cursor, arena_end - cursor));
        }
    }

    // Rounds of stream, segment and index moves, until one moves nothing.
    loop {
        let mut moved_any = false;

        // One pass over the streams, front to back, in batches: a batch's
        // frees land as it commits, and a stream that finds no room after
        // an earlier one in its batch moved ends the batch.
        let mut next = 0;
        while next < streams.len() {
            let rest = &streams[next..];
            let mut pages = 0;
            let size = rest
                .iter()
                .take(BATCH_STREAMS)
                .position(|stream| {
                    pages += stream.iter().map(|(_, count)| count).sum::<u64>();
                    pages >= BATCH_PAGES
                })
                .map_or(rest.len().min(BATCH_STREAMS), |last| last + 1);
            // (stream, new extents); the old extents free up at the commit.
            let mut moves: Vec<(usize, Vec<(u64, u64)>)> = Vec::new();
            let mut done = size;
            for (offset, stream) in rest[..size].iter().enumerate() {
                let first = stream[0].0;
                let pages = stream.iter().map(|(_, count)| count).sum::<u64>();
                if free.room_below(first) >= pages {
                    moves.push((next + offset, free.take_lowest_below(first, pages)));
                } else if !moves.is_empty() {
                    done = offset;
                    break;
                }
            }
            moved_any |= !moves.is_empty();
            for (moved, extents) in moves {
                for (start, count) in std::mem::replace(&mut streams[moved], extents) {
                    free.insert(start, count);
                }
            }
            next += done;
        }
        streams.sort_by_key(|extents| extents[0].0);

        // Segments, pass after pass while any moves.
        loop {
            let mut moved = false;
            for segment in &mut segments {
                if let Some(target) = free.take_fit_below(segment.0, segment.1) {
                    free.insert(segment.0, segment.1);
                    segment.0 = target;
                    moved = true;
                }
            }
            if !moved {
                break;
            }
            moved_any = true;
            segments.sort_unstable();
        }

        // Index extents: the last one that fits somewhere lower, until
        // none does.
        while let Some(position) = index
            .iter()
            .rposition(|(start, count)| free.0.range(..*start).any(|(_, free)| free >= count))
        {
            let (start, count) = index[position];
            if let Some(target) = free.take_fit_below(start, count) {
                free.insert(start, count);
                index[position].0 = target;
                moved_any = true;
            }
        }
        if !moved_any {
            break;
        }
    }

    // The free list is merged, so its last range, if it ends the arena, is
    // what the trim cuts: the arena then ends where the data does.
    Ok(placed
        .iter()
        .chain(streams.iter().flatten())
        .chain(&segments)
        .chain(&index)
        .map(|(start, count)| start + count)
        .fold(ARENA_START, u64::max))
}
