//! Page allocation (`docs/architecture.md` §5, §8): best fit from `nvlhd_free`, else the arena end;
//! small objects packed into 1 MiB segments. Frees are deferred: a
//! transaction's freed pages reach the free lists only as it commits, so it
//! never writes into pages its own rollback would need.

use rusqlite::{Connection, OptionalExtension, params};

use crate::container::Tx;
use crate::error::{Error, Result};
use crate::stream::Placement;

/// Streams below this size go into small-object segments.
pub const SMALL_LIMIT: usize = 64 * 1024;
/// Pages per small-object segment (1 MiB).
pub const SEGMENT_PAGES: u64 = 256;

/// Where to put a stream's pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alloc {
    /// Smallest free range that fits, else the arena end. One extent.
    BestFit,
    /// Lowest free addresses first, split across ranges if needed, using
    /// only free space that starts below `below`; the rest goes to the
    /// arena end. Compaction uses this to slide data toward the front.
    LowestBelow(u64),
}

/// Adds a free range, merging it with its neighbours.
pub(crate) fn insert_free(conn: &Connection, start: u64, count: u64) -> Result<()> {
    insert_range(conn, "nvlhd_free", start, count, None)
}

/// Inserts `[start, start+count)` into a free-range table, merging with
/// adjacent ranges (only within `[bound.0, bound.1)` when bounded).
fn insert_range(
    conn: &Connection,
    table: &str,
    mut start: u64,
    mut count: u64,
    bound: Option<(u64, u64)>,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    let prev: Option<(i64, i64)> = conn
        .prepare_cached(&format!(
            "SELECT start_page, page_count FROM {table}
             WHERE start_page < ?1 ORDER BY start_page DESC LIMIT 1"
        ))?
        .query_row(params![start as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((prev_start, prev_count)) = prev {
        let (prev_start, prev_count) = (prev_start as u64, prev_count as u64);
        if prev_start + prev_count > start {
            return Err(Error::corrupt(format!(
                "freeing pages {start}+{count} that are already free"
            )));
        }
        if prev_start + prev_count == start && bound.is_none_or(|(low, _)| prev_start >= low) {
            delete_range(conn, table, prev_start)?;
            start = prev_start;
            count += prev_count;
        }
    }
    let next: Option<(i64, i64)> = conn
        .prepare_cached(&format!(
            "SELECT start_page, page_count FROM {table}
             WHERE start_page >= ?1 ORDER BY start_page LIMIT 1"
        ))?
        .query_row(params![start as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((next_start, next_count)) = next {
        let (next_start, next_count) = (next_start as u64, next_count as u64);
        if next_start < start + count {
            return Err(Error::corrupt(format!(
                "freeing pages {start}+{count} that are already free"
            )));
        }
        if next_start == start + count && bound.is_none_or(|(_, high)| next_start < high) {
            delete_range(conn, table, next_start)?;
            count += next_count;
        }
    }
    conn.prepare_cached(&format!(
        "INSERT INTO {table} (start_page, page_count) VALUES (?1, ?2)"
    ))?
    .execute(params![start as i64, count as i64])?;
    Ok(())
}

fn delete_range(conn: &Connection, table: &str, start: u64) -> Result<()> {
    conn.prepare_cached(&format!("DELETE FROM {table} WHERE start_page = ?1"))?
        .execute(params![start as i64])?;
    Ok(())
}

/// Takes `take` pages from the front of the free range at `start`.
fn take_front(conn: &Connection, table: &str, start: u64, count: u64, take: u64) -> Result<()> {
    delete_range(conn, table, start)?;
    if take < count {
        conn.prepare_cached(&format!(
            "INSERT INTO {table} (start_page, page_count) VALUES (?1, ?2)"
        ))?
        .execute(params![(start + take) as i64, (count - take) as i64])?;
    }
    Ok(())
}

impl Tx<'_> {
    /// Allocates `pages` pages for a stream.
    pub(crate) fn alloc(&mut self, pages: u64, policy: Alloc) -> Result<Vec<(u64, u64)>> {
        if pages == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        match policy {
            Alloc::BestFit => {
                let fit = self.first_unpinned(
                    "SELECT start_page, page_count FROM nvlhd_free
                     WHERE page_count >= ?1 ORDER BY page_count, start_page LIMIT 64",
                    params![pages as i64],
                )?;
                if let Some((start, count)) = fit {
                    take_front(conn, "nvlhd_free", start, count, pages)?;
                    return Ok(vec![(start, pages)]);
                }
                Ok(vec![(self.take_arena_end(pages)?, pages)])
            }
            Alloc::LowestBelow(below) => {
                let mut extents = Vec::new();
                let mut needed = pages;
                while needed > 0 {
                    let lowest = self.first_unpinned(
                        "SELECT start_page, page_count FROM nvlhd_free
                         WHERE start_page < ?1 ORDER BY start_page LIMIT 256",
                        // SQLite integers are i64: clamp, so `u64::MAX` means
                        // "anywhere" instead of wrapping to -1.
                        params![below.min(i64::MAX as u64) as i64],
                    )?;
                    let Some((start, count)) = lowest else {
                        break;
                    };
                    let take = count.min(needed);
                    take_front(conn, "nvlhd_free", start, count, take)?;
                    push_extent(&mut extents, start, take);
                    needed -= take;
                }
                if needed > 0 {
                    let start = self.take_arena_end(needed)?;
                    push_extent(&mut extents, start, needed);
                }
                Ok(extents)
            }
        }
    }

    /// The first range `sql` yields that no reader has pinned.
    fn first_unpinned(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Option<(u64, u64)>> {
        let mut stmt = self.conn().prepare_cached(sql)?;
        let mut rows = stmt.query(params)?;
        while let Some(row) = rows.next()? {
            let (start, count) = (row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64);
            if !self.c.core.is_pinned(start, count) {
                return Ok(Some((start, count)));
            }
        }
        Ok(None)
    }

    fn take_arena_end(&mut self, pages: u64) -> Result<u64> {
        let start = self.c.core.take_arena_end(pages)?;
        self.arena_taken.push((start, pages));
        Ok(start)
    }

    /// Allocates a slot of `pages` pages inside a small-object segment,
    /// lowest address first so thumbnails stay in insertion order.
    pub(crate) fn alloc_small(&mut self, pages: u64) -> Result<u64> {
        let conn = self.conn();
        let fit = self.first_unpinned(
            "SELECT start_page, page_count FROM nvlhd_small_free
             WHERE page_count >= ?1 ORDER BY start_page LIMIT 64",
            params![pages as i64],
        )?;
        if let Some((start, count)) = fit {
            take_front(conn, "nvlhd_small_free", start, count, pages)?;
            return Ok(start);
        }
        let segment = SEGMENT_PAGES.max(pages);
        let (start, _) = self.alloc(segment, Alloc::BestFit)?[0];
        conn.prepare_cached(
            "INSERT INTO nvlhd_small_segments (start_page, page_count) VALUES (?1, ?2)",
        )?
        .execute(params![start as i64, segment as i64])?;
        if segment > pages {
            conn.prepare_cached(
                "INSERT INTO nvlhd_small_free (start_page, page_count) VALUES (?1, ?2)",
            )?
            .execute(params![(start + pages) as i64, (segment - pages) as i64])?;
        }
        Ok(start)
    }

    /// Frees a stream's extent, by where it was placed.
    pub(crate) fn free_stream_pages(&mut self, placement: Placement, start: u64, count: u64) {
        match placement {
            Placement::Small => self.free_small(start, count),
            Placement::Extents => self.free(start, count),
        }
    }

    pub(crate) fn free(&mut self, start: u64, count: u64) {
        self.freed.push((start, count));
    }

    pub(crate) fn free_small(&mut self, start: u64, count: u64) {
        self.small_freed.push((start, count));
    }

    /// Hands the transaction's freed pages to the free lists, just before
    /// it commits. A segment that ends up empty goes back to `nvlhd_free`.
    pub(crate) fn release_freed(&mut self) -> Result<()> {
        let conn = self.conn();
        for (start, count) in std::mem::take(&mut self.small_freed) {
            let segment: (i64, i64) = conn
                .prepare_cached(
                    "SELECT start_page, page_count FROM nvlhd_small_segments
                     WHERE start_page <= ?1 ORDER BY start_page DESC LIMIT 1",
                )?
                .query_row(params![start as i64], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?
                .ok_or_else(|| Error::corrupt("small object outside any segment"))?;
            let (seg_start, seg_count) = (segment.0 as u64, segment.1 as u64);
            if start + count > seg_start + seg_count {
                return Err(Error::corrupt("small object outside its segment"));
            }
            insert_range(
                conn,
                "nvlhd_small_free",
                start,
                count,
                Some((seg_start, seg_start + seg_count)),
            )?;
            let whole: Option<i64> = conn
                .prepare_cached("SELECT page_count FROM nvlhd_small_free WHERE start_page = ?1")?
                .query_row(params![seg_start as i64], |row| row.get(0))
                .optional()?;
            if whole == Some(seg_count as i64) {
                delete_range(conn, "nvlhd_small_free", seg_start)?;
                delete_range(conn, "nvlhd_small_segments", seg_start)?;
                self.freed.push((seg_start, seg_count));
            }
        }
        for (start, count) in std::mem::take(&mut self.freed) {
            insert_free(conn, start, count)?;
        }
        Ok(())
    }
}

fn push_extent(extents: &mut Vec<(u64, u64)>, start: u64, count: u64) {
    match extents.last_mut() {
        Some((last_start, last_count)) if *last_start + *last_count == start => {
            *last_count += count;
        }
        _ => extents.push((start, count)),
    }
}
