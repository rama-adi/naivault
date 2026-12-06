//! Compaction (`docs/architecture.md` §9): slide streams, small-object segments and index
//! extents toward the front of the file, then give the free tail back to
//! the OS. Every move goes through the page layer, so pages are re-sealed
//! under their new position; digests do not change.

use rusqlite::{OptionalExtension, params};
use zerocopy::IntoBytes;

use crate::codec::{Seal, TagSink};
use crate::container::Container;
use crate::error::{Error, Result};
use crate::ids::ObjectIdBuf;
use crate::page_crypto::{Domain, PAGE_SIZE, PageBuf, PageFailed, ZERO_FILE_ID};
use crate::pages::{IO_PAGES, PageSpan};
use crate::recover::trim_tail;
use crate::stream::{StreamInfo, info_from_row};
use crate::tx::Tx;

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
    #[allow(dead_code)]
    pub(crate) info: StreamInfo,
}

/// What a compaction moved, and the file size after it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactStats {
    pub streams_moved: u64,
    pub segments_moved: u64,
    pub index_extents_moved: u64,
    pub file_size: u64,
}

impl Container {
    /// Extent-placed streams whose first page is at or after `from_page`,
    /// front of the file first.
    pub(crate) fn streams_by_position(
        &self,
        from_page: u64,
        limit: usize,
    ) -> Result<Vec<PositionedStream>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT o.id, s.name, e.start_page,
                    s.placement, s.codec, s.plain_size, s.stored_size, s.digest
             FROM nvlhd_extents e
             JOIN nvlhd_streams s ON s.sid = e.sid
             JOIN nvlhd_objects o ON o.oid = s.oid
             WHERE s.placement = 0 AND e.logical_page = 0 AND e.start_page >= ?1
             ORDER BY e.start_page LIMIT ?2",
        )?;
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
    /// (`docs/architecture.md` §9). A crash in between leaves pages that the next open's
    /// reconcile returns.
    pub(crate) fn compact_index(&mut self) -> Result<u64> {
        self.require_writable()?;
        // Index pages still in the log reach their extents first.
        crate::toc::checkpoint(self.conn())?;
        self.core.flush_toc_staged()?;
        let mut moved = 0;
        let mut scratch: Vec<PageBuf> = Vec::new();
        loop {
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
                return Ok(moved);
            };
            // 1. Claim the target range.
            self.write(|tx| {
                tx.conn()
                    .prepare_cached("DELETE FROM nvlhd_free WHERE start_page = ?1")?
                    .execute(params![target.0 as i64])?;
                if let Some(remainder) = PageSpan::new(target.0 + count, target.1 - count) {
                    crate::allocator::insert_free(tx.conn(), remainder)?;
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
            moved += 1;
        }
    }

    /// Hands free space at the end of the file back to the OS. Returns the
    /// new file size.
    pub fn trim(&mut self) -> Result<u64> {
        self.require_writable()?;
        crate::toc::checkpoint(self.conn())?;
        trim_tail(&self.core, self.conn())?;
        self.core.file_len()
    }

    /// Compacts the file: moves streams, small-object segments and index
    /// pages toward the front, then gives the free tail back to the OS.
    /// Every batch commits on its own, so an interrupted compaction keeps
    /// what it did.
    pub fn compact(&mut self) -> Result<CompactStats> {
        self.compact_with_progress(|_| {})
    }

    /// [`Self::compact`], calling `progress` after each batch.
    pub fn compact_with_progress(
        &mut self,
        mut progress: impl FnMut(&CompactStats),
    ) -> Result<CompactStats> {
        self.require_writable()?;
        let mut stats = CompactStats::default();
        let mut from = 0;
        loop {
            let batch = self.streams_by_position(from, 64)?;
            if batch.is_empty() {
                break;
            }
            from = batch.last().map_or(from, |stream| stream.first_page + 1);
            let moved = self.write(|tx| {
                let mut moved = 0;
                for stream in &batch {
                    if tx.relocate_stream(&stream.object, &stream.name)? {
                        moved += 1;
                    }
                }
                Ok(moved)
            })?;
            stats.streams_moved += moved;
            progress(&stats);
        }
        loop {
            let segments: Vec<i64> = {
                let mut stmt = self.conn().prepare_cached(
                    "SELECT start_page FROM nvlhd_small_segments ORDER BY start_page",
                )?;
                stmt.query_map([], |row| row.get(0))?
                    .collect::<Result<Vec<_>, _>>()?
            };
            let mut moved_any = false;
            for start in segments {
                if self.write(|tx| tx.relocate_segment(start as u64))? {
                    stats.segments_moved += 1;
                    moved_any = true;
                }
            }
            if !moved_any {
                break;
            }
            progress(&stats);
        }
        stats.index_extents_moved = self.compact_index()?;
        stats.file_size = self.trim()?;
        progress(&stats);
        Ok(stats)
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
            crate::allocator::insert_free(conn, remainder)?;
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
