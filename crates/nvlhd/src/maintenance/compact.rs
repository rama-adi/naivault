//! Compaction: slide streams, small-object segments and index extents
//! toward the front of the file, then give the free tail back to the
//! storage. Every move goes through the page layer, which reseals each
//! page under its new page number (the AAD binds it), straight from the old
//! pages to the new; digests do not change.
//!
//! ```text
//! before:  [index 0][stream A][ free ][stream B][free][index 1][stream C]
//! after:   [index 0][stream A][stream B][stream C][index 1]  <- truncated here
//! ```
//!
//! A round has three steps:
//!
//! 1. Streams: extent-placed streams in ascending order of their first
//!    page, up to [`BATCH_STREAMS`] streams or [`BATCH_PAGES`] pages per
//!    transaction. A stream moves only if the free space below its first
//!    page holds all of it, lowest free ranges first (so it may split
//!    across extents); its `seal` is rewritten from the new tags.
//! 2. Small-object segments: each whole segment moves into a single lower
//!    free range that holds it, copying only the slots in use.
//! 3. Index extents ([`Container::compact_index`]): after a checkpoint puts
//!    every index page home, each extent moves in four steps. First, claim
//!    a lower free range in an index transaction. Next, copy and reseal the
//!    extent into it and sync (unwritten pages stay blank). Then commit the
//!    new `toc_map` to the superblock. Finally, free the old pages in
//!    another transaction. A crash between steps leaves orphan pages that
//!    the next open's reconcile reclaims.
//!
//! Pages a transaction frees reach the free list only as it commits, so a
//! stream may find no room below it only because an earlier stream of the
//! same batch has not committed yet. That stream ends the batch and is
//! tried first in the next. Segment and index moves can open room for
//! streams above them, so rounds repeat until one moves nothing: a
//! completed compaction leaves nothing a second one would move. Then the
//! log is checkpointed and the file truncated after the last used page.
//!
//! [`Compact::budget`](crate::Compact::budget) starts no batch or move once
//! its time is up, then trims, and can overrun by about one batch.
//! [`ContainerStats::reclaimable_bytes`](crate::ContainerStats::reclaimable_bytes)
//! replays the same moves (same order, batches and whole-range rule) on an
//! in-memory copy of the free list, so it predicts what a run returns,
//! holes it cannot fill included.
//!
//! Free ranges that overlap pinned pages are never move targets and never
//! trimmed (`reclaimable_bytes` ignores pins). A stream being read can still
//! move: its old pages stay pinned until the reader drops. Unlike SQLite's
//! `VACUUM`, compaction needs no second copy of the file and keeps every
//! committed batch if it is interrupted.

use std::fmt;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use rusqlite::{OptionalExtension, params};
use zerocopy::IntoBytes;

use crate::container::Container;
use crate::container::read::ReadOps;
use crate::container::tx::Tx;
use crate::crypto::page_crypto::{Domain, PAGE_SIZE, PageBuf, PageFailed, ZERO_FILE_ID};
use crate::error::{Error, Result};
use crate::format::codec::{Seal, TagSink};
use crate::ids::ObjectIdBuf;
use crate::maintenance::progress::{Phase, Progress, ProgressFn, Reporter, debug_callback};
use crate::maintenance::recover::trim_tail;
use crate::pages::{IO_PAGES, PageSpan, pages_for};
use crate::stream::{StreamInfo, info_columns, info_from_row};

/// How moving an index extent failed.
enum Flip {
    /// Before the map changed.
    Unused(Error),
    /// While writing the new map.
    Unknown(Error),
}

/// An extent-placed stream and where it starts.
#[derive(Debug, Clone)]
pub(crate) struct PositionedStream {
    pub(crate) object: ObjectIdBuf,
    pub(crate) name: String,
    pub(crate) first_page: u64,
    pub(crate) info: StreamInfo,
}

/// Streams moved per transaction, at most: each batch commits on its own.
pub(crate) const BATCH_STREAMS: usize = 64;
/// Pages moved per transaction, about: a batch stops once it has this many,
/// so a time budget is kept to within one batch (8 MiB).
pub(crate) const BATCH_PAGES: u64 = 2048;

/// What a compaction moved, from [`Compact::run`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct CompactStats {
    /// Extent-placed streams moved toward the front.
    pub streams_moved: u64,
    /// Small-object segments moved toward the front.
    pub segments_moved: u64,
    /// Index extents moved toward the front.
    pub index_extents_moved: u64,
    /// Pages rewritten by the moves: the I/O the compaction did.
    pub pages_moved: u64,
    /// File size in bytes before the compaction.
    pub file_size_before: u64,
    /// File size in bytes after it.
    pub file_size: u64,
    /// Whether it compacted everything it could. `false` when its
    /// [`Compact::budget`] ran out first: run it again later to go on.
    pub completed: bool,
}

impl CompactStats {
    /// Bytes given back to the OS: `file_size_before - file_size`.
    #[must_use]
    pub fn reclaimed_bytes(&self) -> u64 {
        self.file_size_before.saturating_sub(self.file_size)
    }
}

/// A compaction, from [`Container::compact`]; run it with [`Self::run`].
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # use std::ops::ControlFlow;
/// # use std::time::Duration;
/// # fn main() -> nvlhd::Result<()> {
/// # let mut c = Container::options().open("photos.nvlhd")?;
/// // All of it:
/// let stats = c.compact().run()?;
///
/// // Or 50 ms at a time while the app is idle, with a progress bar:
/// let stats = c
///     .compact()
///     .budget(Duration::from_millis(50))
///     .progress(|p| {
///         eprint!("\r{}: {:>3.0}%", p.phase, p.fraction() * 100.0);
///         ControlFlow::Continue(())
///     })
///     .run()?;
/// if !stats.completed {
///     // schedule another slice
/// }
/// # Ok(()) }
/// ```
#[must_use = "a compaction does nothing until `.run()`"]
pub struct Compact<'c> {
    c: &'c mut Container,
    progress: Option<ProgressFn<'c>>,
    budget: Option<Duration>,
}

impl fmt::Debug for Compact<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Compact")
            .field("progress", &debug_callback(&self.progress))
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

impl<'c> Compact<'c> {
    /// Calls `progress` after each committed batch of moves. Returning
    /// [`ControlFlow::Break`] stops the compaction: [`Self::run`] returns
    /// [`Error::Cancelled`], and every batch committed so far stays.
    pub fn progress(mut self, progress: impl FnMut(&Progress) -> ControlFlow<()> + 'c) -> Self {
        self.progress = Some(Box::new(progress));
        self
    }

    /// Stops starting new batches of moves after `budget`, then trims and
    /// returns with [`CompactStats::completed`] `false`: a slice of idle
    /// time, like SQLite's `incremental_vacuum(N)`. A run can overrun the
    /// budget by about one batch (up to 64 streams or 8 MiB, or one
    /// segment or index extent). The next run picks up where this one
    /// left off: what is already at the front does not move again.
    pub fn budget(mut self, budget: Duration) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Compacts the file: moves streams, small-object segments and index
    /// extents toward the front, then gives the free tail back to the OS.
    /// Every batch commits on its own, so an interrupted compaction keeps
    /// what it did. See [`ContainerStats::reclaimable_bytes`] for how much
    /// it can give back.
    ///
    /// [`ContainerStats::reclaimable_bytes`]: crate::ContainerStats::reclaimable_bytes
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] on a read-only container; [`Error::Cancelled`]
    /// when the progress callback stopped it; I/O, index and
    /// [`Error::Corrupt`] errors from the pages it moves.
    pub fn run(self) -> Result<CompactStats> {
        let Self {
            c,
            progress,
            budget,
        } = self;
        c.require_writable()?;
        let deadline = budget.map(|budget| Instant::now() + budget);
        let before = c.stats()?;
        let total = before.stream_pages + before.small_segment_pages + before.index_mapped_pages;
        let mut reporter =
            Reporter::new(progress, Phase::MovingStreams, total).with_deadline(deadline);
        let mut stats = CompactStats {
            file_size_before: before.file_size,
            ..CompactStats::default()
        };
        let completed = c.move_to_front(&mut reporter, &mut stats)?;
        reporter.phase(Phase::Trimming);
        reporter.advance(0)?;
        stats.file_size = c.trim()?;
        stats.completed = completed;
        if completed {
            // Nothing is left to stop: the answer does not matter.
            let _ = reporter.finish();
        }
        Ok(stats)
    }
}

impl Container {
    /// Extent-placed streams whose first page is at or after `from_page`,
    /// front of the file first.
    pub(crate) fn streams_by_position(
        &self,
        from_page: u64,
        limit: usize,
    ) -> Result<Vec<PositionedStream>> {
        let mut stmt = self.conn().prepare_cached(concat!(
            "SELECT o.id, s.name, e.start_page, ",
            info_columns!(),
            " FROM nvlhd_extents e
             JOIN nvlhd_streams s ON s.sid = e.sid
             JOIN nvlhd_objects o ON o.oid = s.oid
             WHERE s.placement = 0 AND e.logical_page = 0 AND e.start_page >= ?1
             ORDER BY e.start_page LIMIT ?2"
        ))?;
        let mut rows = stmt.query(params![from_page as i64, limit as i64])?;
        let mut streams = Vec::new();
        while let Some(row) = rows.next()? {
            streams.push(PositionedStream {
                object: row.get(0)?,
                name: row.get(1)?,
                first_page: row.get::<_, i64>(2)? as u64,
                info: info_from_row(row, 3)?,
            });
        }
        Ok(streams)
    }

    /// The lowest free range below `below` with at least `pages` pages.
    fn lowest_free_fit(&self, pages: u64, below: u64) -> Result<Option<(u64, u64)>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT start_page, page_count FROM nvlhd_free
             WHERE page_count >= ?1 AND start_page < ?2 ORDER BY start_page LIMIT 64",
        )?;
        let mut rows = stmt.query(params![pages as i64, below as i64])?;
        while let Some(row) = rows.next()? {
            let (start, count) = (row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64);
            if !self.core.is_pinned(start, count) {
                return Ok(Some((start, count)));
            }
        }
        Ok(None)
    }

    /// Moves each index extent into a lower free range that holds it:
    /// claim the range, copy, flip the superblock, then free the old pages
    /// (see the module docs). A crash in between leaves pages that the next open's
    /// reconcile returns.
    /// Returns whether it finished before the reporter ran out of time.
    fn compact_index(
        &mut self,
        reporter: &mut Reporter<'_>,
        stats: &mut CompactStats,
    ) -> Result<bool> {
        self.require_writable()?;
        // Index pages still in the log reach their extents first.
        crate::index::toc::checkpoint(self.conn())?;
        self.core.flush_toc_staged()?;
        let mut scratch: Vec<PageBuf> = Vec::new();
        loop {
            if reporter.out_of_time() {
                return Ok(false);
            }
            let toc_map = self.core.state()?.sb.toc_map.clone();
            let Some((index, (start, count), target)) = toc_map
                .extents()
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, (start, count))| {
                    self.lowest_free_fit(u64::from(*count), *start)
                        .ok()
                        .flatten()
                        .map(|target| (index, (*start, u64::from(*count)), target))
                })
            else {
                return Ok(true);
            };
            // 1. Claim the target range.
            self.write(|tx| {
                tx.conn()
                    .prepare_cached("DELETE FROM nvlhd_free WHERE start_page = ?1")?
                    .execute(params![target.0 as i64])?;
                if let Some(remainder) = PageSpan::new(target.0 + count, target.1 - count) {
                    crate::pages::allocator::insert_free(tx.conn(), remainder)?;
                }
                Ok(())
            })?;
            // 2. Copy, 3. flip the map. Nothing else writes the index now.
            // The state lock is released before any recovery below, which
            // writes the index and so needs it.
            let flipped = (|| {
                let mut state = self.core.state().map_err(Flip::Unused)?;
                if state.sb.toc_map.extents().get(index) != Some(&(start, count as u32)) {
                    return Err(Flip::Unused(Error::corrupt(
                        "index map changed during compaction",
                    )));
                }
                self.core
                    .move_pages_with(start, target.0, count, None, &mut scratch)
                    .and_then(|()| self.core.sync())
                    .map_err(Flip::Unused)?;
                let mut sb = state.sb.clone();
                sb.toc_map = sb.toc_map.moved(index, target.0).ok_or_else(|| {
                    Flip::Unused(Error::corrupt("index map changed during compaction"))
                })?;
                self.core
                    .commit_superblock(&mut state, sb)
                    .map_err(Flip::Unknown)
            })();
            match flipped {
                Ok(()) => {}
                // The map still points at the old extent: the claimed range
                // holds nothing yet, so it goes back to the free list.
                Err(Flip::Unused(error)) => {
                    let returned = self.write(|tx| {
                        tx.free(target.0, count);
                        Ok(())
                    });
                    if returned.is_err() {
                        self.leaked_pages.set(true);
                    }
                    return Err(error);
                }
                // The superblock write failed part way: which map is on disk
                // is unknown. Close unclean, so the next open rebuilds the
                // free lists from the map it finds.
                Err(Flip::Unknown(error)) => {
                    self.leaked_pages.set(true);
                    return Err(error);
                }
            }
            // 4. Free the old extent.
            self.write(|tx| {
                tx.free(start, count);
                Ok(())
            })?;
            stats.index_extents_moved += 1;
            stats.pages_moved += count;
            reporter.advance(0)?;
        }
    }

    /// Hands free space at the end of the file back to the OS, without
    /// moving anything (see [`ContainerStats::trimmable_bytes`]). Returns
    /// the new file size in bytes.
    ///
    /// [`ContainerStats::trimmable_bytes`]: crate::ContainerStats::trimmable_bytes
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] on a read-only container; I/O and index errors.
    pub fn trim(&mut self) -> Result<u64> {
        self.require_writable()?;
        crate::index::toc::checkpoint(self.conn())?;
        trim_tail(&self.core, self.conn())?;
        self.core.file_len()
    }

    /// A compaction: moves streams, small-object segments and index pages
    /// toward the front, then gives the free tail back to the OS. Set a
    /// progress callback or a time budget on the [`Compact`] it returns,
    /// then [`Compact::run`] it.
    pub fn compact(&mut self) -> Compact<'_> {
        Compact {
            c: self,
            progress: None,
            budget: None,
        }
    }

    /// The moves of a compaction, in rounds until one moves nothing: a
    /// segment or index extent that moves can make room for a stream above
    /// it. Returns whether it finished before the reporter ran out of time.
    fn move_to_front(
        &mut self,
        reporter: &mut Reporter<'_>,
        stats: &mut CompactStats,
    ) -> Result<bool> {
        let mut first_round = true;
        loop {
            let moved_before = stats.pages_moved;
            if !self.move_streams(reporter, stats, first_round)?
                || !self.move_segments(reporter, stats, first_round)?
            {
                return Ok(false);
            }
            reporter.phase(Phase::MovingIndex);
            reporter.advance(0)?;
            let index_pages = self.core.state()?.sb.toc_map.capacity_pages();
            if !self.compact_index(reporter, stats)? {
                return Ok(false);
            }
            reporter.advance(if first_round { index_pages } else { 0 })?;
            if stats.pages_moved == moved_before {
                return Ok(true);
            }
            first_round = false;
        }
    }

    /// One pass over the extent-placed streams, front to back, in batches.
    /// A batch's frees land only as it commits, so a stream that finds no
    /// room after an earlier stream of its batch moved ends the batch and
    /// is tried again in the next: one pass leaves no stream that fits
    /// lower. Returns whether it finished before the reporter ran out of
    /// time.
    fn move_streams(
        &mut self,
        reporter: &mut Reporter<'_>,
        stats: &mut CompactStats,
        count_progress: bool,
    ) -> Result<bool> {
        reporter.phase(Phase::MovingStreams);
        reporter.advance(0)?;
        let mut from = 0;
        loop {
            if reporter.out_of_time() {
                return Ok(false);
            }
            let mut batch = self.streams_by_position(from, BATCH_STREAMS)?;
            if batch.is_empty() {
                return Ok(true);
            }
            let mut batch_pages = 0;
            let keep = batch
                .iter()
                .position(|stream| {
                    batch_pages += pages_for(stream.info.stored_size as usize);
                    batch_pages >= BATCH_PAGES
                })
                .map_or(batch.len(), |last| last + 1);
            batch.truncate(keep);
            let (moved, moved_pages, done) = self.write(|tx| {
                let (mut moved, mut pages) = (0, 0);
                for (done, stream) in batch.iter().enumerate() {
                    if tx.relocate_stream(&stream.object, &stream.name)? {
                        moved += 1;
                        pages += pages_for(stream.info.stored_size as usize);
                    } else if moved > 0 {
                        return Ok((moved, pages, done));
                    }
                }
                Ok((moved, pages, batch.len()))
            })?;
            stats.streams_moved += moved;
            stats.pages_moved += moved_pages;
            // Go on from the first stream not done (moved ones are lower).
            from = batch
                .get(done)
                .map_or_else(|| batch[done - 1].first_page + 1, |next| next.first_page);
            let done_pages = batch[..done]
                .iter()
                .map(|stream| pages_for(stream.info.stored_size as usize))
                .sum::<u64>();
            reporter.advance(if count_progress { done_pages } else { 0 })?;
        }
    }

    /// Passes over the small-object segments until one moves none. Returns
    /// whether it finished before the reporter ran out of time.
    fn move_segments(
        &mut self,
        reporter: &mut Reporter<'_>,
        stats: &mut CompactStats,
        count_progress: bool,
    ) -> Result<bool> {
        reporter.phase(Phase::MovingSegments);
        reporter.advance(0)?;
        let mut first_pass = count_progress;
        loop {
            let segments: Vec<(i64, i64)> = {
                let mut stmt = self.conn().prepare_cached(
                    "SELECT start_page, page_count FROM nvlhd_small_segments ORDER BY start_page",
                )?;
                stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut moved_any = false;
            for (start, count) in segments {
                if reporter.out_of_time() {
                    return Ok(false);
                }
                let count = count.max(0) as u64;
                if self.write(|tx| tx.relocate_segment(start as u64))? {
                    stats.segments_moved += 1;
                    stats.pages_moved += count;
                    moved_any = true;
                }
                // Later passes go over the same segments again.
                reporter.advance(if first_pass { count } else { 0 })?;
            }
            first_pass = false;
            if !moved_any {
                return Ok(true);
            }
        }
    }
}

impl Tx<'_> {
    /// Moves a whole small-object segment into a lower free range of the
    /// same size, re-sealing its pages. Returns whether it moved.
    pub(crate) fn relocate_segment(&mut self, start: u64) -> Result<bool> {
        let count: Option<i64> = self
            .conn()
            .prepare_cached("SELECT page_count FROM nvlhd_small_segments WHERE start_page = ?1")?
            .query_row(params![start as i64], |row| row.get(0))
            .optional()?;
        let Some(count) = count.map(|count| count as u64) else {
            return Ok(false);
        };
        let Some((target, available)) = self.c.lowest_free_fit(count, start)? else {
            return Ok(false);
        };
        let conn = self.conn();
        conn.prepare_cached("DELETE FROM nvlhd_free WHERE start_page = ?1")?
            .execute(params![target as i64])?;
        if let Some(remainder) = PageSpan::new(target + count, available - count) {
            crate::pages::allocator::insert_free(conn, remainder)?;
        }
        // Copy only the slots in use; free space inside needs no bytes.
        // Group adjacent occupied slots into contiguous runs so each run is
        // moved with one `pread` and one `pwrite`.
        let slots: Vec<(i64, u64, u64)> = {
            let mut stmt = conn.prepare_cached(
                "SELECT e.sid, e.start_page, e.page_count FROM nvlhd_extents e
                 JOIN nvlhd_streams s ON s.sid = e.sid
                 WHERE s.placement = 1 AND e.start_page >= ?1 AND e.start_page < ?2
                 ORDER BY e.start_page",
            )?;
            stmt.query_map(params![start as i64, (start + count) as i64], |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, i64>(1)? as u64,
                    row.get::<_, i64>(2)? as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        let core = &self.c.core;
        if !slots.is_empty() {
            core.mark_data_written();
        }
        let mut reseal =
            conn.prepare_cached("UPDATE nvlhd_streams SET seal = ?2 WHERE sid = ?1")?;
        let mut opener = core.codec.opener();
        let mut idx = 0;
        while idx < slots.len() {
            let run_start = slots[idx].1;
            let mut run_end = run_start + slots[idx].2;
            let mut end_idx = idx + 1;
            while end_idx < slots.len()
                && slots[end_idx].1 == run_end
                && (run_end + slots[end_idx].2 - run_start) as usize <= IO_PAGES
            {
                run_end += slots[end_idx].2;
                end_idx += 1;
            }
            let run_pages = (run_end - run_start) as usize;
            if self.scratch.len() < run_pages {
                self.scratch.resize(run_pages, [0_u8; PAGE_SIZE]);
            }
            let raw = &mut self.scratch[..run_pages];
            core.pread(raw.as_mut_bytes(), run_start * PAGE_SIZE as u64)?;
            for &(sid, slot, pages) in &slots[idx..end_idx] {
                let rel = (slot - run_start) as usize;
                let dst_slot = target + (slot - start);
                let mut seal = Seal::new();
                for (i, page) in raw[rel..rel + pages as usize].iter_mut().enumerate() {
                    let old_page = slot + i as u64;
                    let new_page = dst_slot + i as u64;
                    opener
                        .open(Domain::Arena, old_page, &ZERO_FILE_ID, page)
                        .map_err(|_| PageFailed(old_page))?;
                    let tag = core
                        .codec
                        .seal(Domain::Arena, new_page, &ZERO_FILE_ID, page)?;
                    seal.add(&tag);
                }
                reseal.execute(params![sid, seal.finish().as_slice()])?;
            }
            let dst_run = target + (run_start - start);
            core.pwrite(raw.as_bytes(), dst_run * PAGE_SIZE as u64)?;
            idx = end_idx;
        }
        let shift = start as i64 - target as i64;
        for sql in [
            "UPDATE nvlhd_extents SET start_page = start_page - ?3
             WHERE start_page >= ?1 AND start_page < ?2
               AND sid IN (SELECT sid FROM nvlhd_streams WHERE placement = 1)",
            "UPDATE nvlhd_small_free SET start_page = start_page - ?3
             WHERE start_page >= ?1 AND start_page < ?2",
            "UPDATE nvlhd_small_segments SET start_page = start_page - ?3
             WHERE start_page = ?1",
        ] {
            conn.prepare_cached(sql)?.execute(params![
                start as i64,
                (start + count) as i64,
                shift
            ])?;
        }
        self.free(start, count);
        Ok(true)
    }
}
