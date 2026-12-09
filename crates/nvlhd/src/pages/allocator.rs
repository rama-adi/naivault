//! Page allocation. A stream whose stored size is at least
//! [`SMALL_LIMIT`] gets arena extents: the smallest free range in
//! `nvlhd_free` that holds it, else the arena end
//! ([`Alloc::Front`] fills the lowest free ranges instead). A smaller
//! non-empty stream gets the lowest free slot in a [`SEGMENT_PAGES`]-page
//! small-object segment, so small payloads written together sit together.
//! An empty stream gets no pages.
//!
//! Rewrites are copy-on-write: new bytes always go to other pages, synced
//! before the commit that points at them. Frees are deferred: the pages a
//! transaction frees reach `nvlhd_free` and `nvlhd_small_free` only in
//! [`Tx::release_freed`], immediately before `COMMIT`, so a transaction never
//! reuses pages its own rollback would point back at. After the commit:
//!
//! - an immediate commit's log sync makes the frees durable before any
//!   later transaction can take the pages;
//! - a [`Durability::Deferred`](crate::Durability::Deferred) commit pins
//!   the pages it freed until the log is synced, so a crash that undoes it
//!   finds them intact;
//! - a commit while a reader snapshot is open pins them until every
//!   snapshot that could see the old rows has ended
//!   ([`crate::container::shared`]).
//!
//! A rolled-back transaction that took pages at the arena end returns
//! them to `nvlhd_free` in a transaction of its own
//! ([`Container::return_arena_pages`](crate::Container::return_arena_pages));
//! if that fails, the container is left unclean and the next writable open
//! reconciles ([`crate::maintenance::recover`]).

use rusqlite::{Connection, OptionalExtension, params};

use crate::container::tx::Tx;
use crate::error::{Error, Result};
use crate::pages::PageSpan;
use crate::stream::Placement;

/// Streams below this size go into small-object segments.
pub const SMALL_LIMIT: usize = 64 * 1024;
/// Pages per small-object segment (1 MiB).
pub const SEGMENT_PAGES: u64 = 256;

/// Where a stream write puts its pages: see
/// [`StreamWrite::alloc`](crate::StreamWrite::alloc).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Alloc {
    /// The smallest free range that holds the stream, else the end of the
    /// file: one run of pages.
    #[default]
    BestFit,
    /// The lowest free pages first, split across ranges if needed, and only
    /// below where the stream being replaced starts (anywhere for a new
    /// one); the rest at the end of the file. Rewriting streams this way
    /// slides them toward the front, so the file can shrink.
    Front,
}

/// How [`Tx::alloc`] picks pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Policy {
    /// Smallest free range that fits, else the arena end. One extent.
    BestFit,
    /// Lowest free addresses first, split across ranges if needed, using
    /// only free space that starts below `below`; the rest goes to the
    /// arena end.
    LowestBelow(u64),
}

/// Which free-range table an operation targets, using static SQL statements
/// so no table name can be misspelled or formatted at runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FreeTable {
    Main,
    Small,
}

impl FreeTable {
    fn prev_sql(self) -> &'static str {
        match self {
            Self::Main => {
                "SELECT start_page, page_count FROM nvlhd_free
                 WHERE start_page < ?1 ORDER BY start_page DESC LIMIT 1"
            }
            Self::Small => {
                "SELECT start_page, page_count FROM nvlhd_small_free
                 WHERE start_page < ?1 ORDER BY start_page DESC LIMIT 1"
            }
        }
    }

    fn next_sql(self) -> &'static str {
        match self {
            Self::Main => {
                "SELECT start_page, page_count FROM nvlhd_free
                 WHERE start_page >= ?1 ORDER BY start_page LIMIT 1"
            }
            Self::Small => {
                "SELECT start_page, page_count FROM nvlhd_small_free
                 WHERE start_page >= ?1 ORDER BY start_page LIMIT 1"
            }
        }
    }

    fn insert_sql(self) -> &'static str {
        match self {
            Self::Main => "INSERT INTO nvlhd_free (start_page, page_count) VALUES (?1, ?2)",
            Self::Small => "INSERT INTO nvlhd_small_free (start_page, page_count) VALUES (?1, ?2)",
        }
    }

    fn delete_sql(self) -> &'static str {
        match self {
            Self::Main => "DELETE FROM nvlhd_free WHERE start_page = ?1",
            Self::Small => "DELETE FROM nvlhd_small_free WHERE start_page = ?1",
        }
    }

    fn update_front_sql(self) -> &'static str {
        match self {
            Self::Main => {
                "UPDATE nvlhd_free SET start_page = ?2, page_count = ?3 WHERE start_page = ?1"
            }
            Self::Small => {
                "UPDATE nvlhd_small_free SET start_page = ?2, page_count = ?3 WHERE start_page = ?1"
            }
        }
    }
}

/// Adds a free range, merging it with its neighbours.
pub(crate) fn insert_free(conn: &Connection, span: PageSpan) -> Result<()> {
    insert_range(conn, FreeTable::Main, span, None)
}

/// Inserts `span` into a free-range table, merging with adjacent ranges
/// (only within `bound` when bounded to a small-object segment).
fn insert_range(
    conn: &Connection,
    table: FreeTable,
    span: PageSpan,
    bound: Option<PageSpan>,
) -> Result<()> {
    let mut start = span.start();
    let mut count = span.count();
    let prev: Option<(i64, i64)> = conn
        .prepare_cached(table.prev_sql())?
        .query_row(params![start as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((prev_start, prev_count)) = prev {
        let (prev_start, prev_count) = (prev_start as u64, prev_count as u64);
        if prev_start + prev_count > start {
            return Err(Error::corrupt(format!(
                "freeing pages {start}+{count} that are already free"
            )));
        }
        if prev_start + prev_count == start && bound.is_none_or(|b| prev_start >= b.start()) {
            delete_range(conn, table, prev_start)?;
            start = prev_start;
            count += prev_count;
        }
    }
    let next: Option<(i64, i64)> = conn
        .prepare_cached(table.next_sql())?
        .query_row(params![start as i64], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    if let Some((next_start, next_count)) = next {
        let (next_start, next_count) = (next_start as u64, next_count as u64);
        if next_start < start + count {
            return Err(Error::corrupt(format!(
                "freeing pages {start}+{count} that are already free"
            )));
        }
        if next_start == start + count && bound.is_none_or(|b| next_start < b.end()) {
            delete_range(conn, table, next_start)?;
            count += next_count;
        }
    }
    conn.prepare_cached(table.insert_sql())?
        .execute(params![start as i64, count as i64])?;
    Ok(())
}

fn delete_range(conn: &Connection, table: FreeTable, start: u64) -> Result<()> {
    conn.prepare_cached(table.delete_sql())?
        .execute(params![start as i64])?;
    Ok(())
}

/// Takes `take` pages from the front of the free range at `start`.
fn take_front(
    conn: &Connection,
    table: FreeTable,
    start: u64,
    count: u64,
    take: u64,
) -> Result<()> {
    if take < count {
        conn.prepare_cached(table.update_front_sql())?
            .execute(params![
                start as i64,
                (start + take) as i64,
                (count - take) as i64
            ])?;
    } else {
        delete_range(conn, table, start)?;
    }
    Ok(())
}

/// Sorts `spans` by start page and coalesces adjacent spans in place; returns
/// `Corrupt` if any two spans overlap.
fn coalesce_spans(spans: &mut Vec<PageSpan>) -> Result<()> {
    if spans.len() < 2 {
        return Ok(());
    }
    spans.sort_unstable_by_key(|span| span.start());
    let mut write = 0;
    for read in 1..spans.len() {
        let current = spans[write];
        let next = spans[read];
        if next.start() < current.end() {
            return Err(Error::corrupt(format!(
                "freeing overlapping pages {}+{}",
                next.start(),
                next.count()
            )));
        }
        if let Some(merged) = current.try_merge(next) {
            spans[write] = merged;
        } else {
            write += 1;
            spans[write] = next;
        }
    }
    spans.truncate(write + 1);
    Ok(())
}

impl Tx<'_> {
    /// Allocates `pages` pages for a stream.
    pub(crate) fn alloc(&mut self, pages: u64, policy: Policy) -> Result<Vec<(u64, u64)>> {
        if pages == 0 {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        match policy {
            Policy::BestFit => {
                let fit = self.first_unpinned(
                    "SELECT start_page, page_count FROM nvlhd_free
                     WHERE page_count >= ?1 ORDER BY page_count, start_page LIMIT 64",
                    params![pages as i64],
                )?;
                if let Some((start, count)) = fit {
                    take_front(conn, FreeTable::Main, start, count, pages)?;
                    return Ok(vec![(start, pages)]);
                }
                Ok(vec![(self.take_arena_end(pages)?, pages)])
            }
            Policy::LowestBelow(below) => {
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
                    take_front(conn, FreeTable::Main, start, count, take)?;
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
        if let Some(span) = PageSpan::new(start, pages) {
            self.arena_taken.push(span);
        }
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
            take_front(conn, FreeTable::Small, start, count, pages)?;
            return Ok(start);
        }
        let segment = SEGMENT_PAGES.max(pages);
        let (start, _) = self.alloc(segment, Policy::BestFit)?[0];
        conn.prepare_cached(
            "INSERT INTO nvlhd_small_segments (start_page, page_count) VALUES (?1, ?2)",
        )?
        .execute(params![start as i64, segment as i64])?;
        if segment > pages {
            conn.prepare_cached(FreeTable::Small.insert_sql())?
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
        if let Some(span) = PageSpan::new(start, count) {
            self.freed.push(span);
        }
    }

    pub(crate) fn free_small(&mut self, start: u64, count: u64) {
        if let Some(span) = PageSpan::new(start, count) {
            self.small_freed.push(span);
        }
    }

    /// Hands the transaction's freed pages to the free lists, just before
    /// it commits. Frees are sorted and coalesced per segment / arena in
    /// memory first so bulk deletes touch each B-tree once per contiguous run.
    /// A segment that ends up empty goes back to `nvlhd_free`.
    pub(crate) fn release_freed(&mut self) -> Result<()> {
        let conn = self.conn();
        let mut small_freed = std::mem::take(&mut self.small_freed);
        if !small_freed.is_empty() {
            small_freed.sort_unstable_by_key(|span| span.start());
            let mut idx = 0;
            while idx < small_freed.len() {
                let first = small_freed[idx];
                let segment: (i64, i64) = conn
                    .prepare_cached(
                        "SELECT start_page, page_count FROM nvlhd_small_segments
                         WHERE start_page <= ?1 ORDER BY start_page DESC LIMIT 1",
                    )?
                    .query_row(params![first.start() as i64], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?
                    .ok_or_else(|| Error::corrupt("small object outside any segment"))?;
                let seg = PageSpan::new(segment.0 as u64, segment.1 as u64)
                    .ok_or_else(|| Error::corrupt("empty small-object segment"))?;
                if first.end() > seg.end() {
                    return Err(Error::corrupt("small object outside its segment"));
                }
                // Gather and coalesce all frees belonging to this segment.
                let mut current = first;
                idx += 1;
                while idx < small_freed.len() && small_freed[idx].start() < seg.end() {
                    let next = small_freed[idx];
                    if next.end() > seg.end() {
                        return Err(Error::corrupt("small object outside its segment"));
                    }
                    if next.start() < current.end() {
                        return Err(Error::corrupt(format!(
                            "freeing overlapping small pages {}+{}",
                            next.start(),
                            next.count()
                        )));
                    }
                    if let Some(merged) = current.try_merge(next) {
                        current = merged;
                    } else {
                        insert_range(conn, FreeTable::Small, current, Some(seg))?;
                        current = next;
                    }
                    idx += 1;
                }
                insert_range(conn, FreeTable::Small, current, Some(seg))?;
                let whole: Option<i64> = conn
                    .prepare_cached(
                        "SELECT page_count FROM nvlhd_small_free WHERE start_page = ?1",
                    )?
                    .query_row(params![seg.start() as i64], |row| row.get(0))
                    .optional()?;
                if whole == Some(seg.count() as i64) {
                    delete_range(conn, FreeTable::Small, seg.start())?;
                    conn.prepare_cached("DELETE FROM nvlhd_small_segments WHERE start_page = ?1")?
                        .execute(params![seg.start() as i64])?;
                    self.freed.push(seg);
                }
            }
        }
        let mut freed = std::mem::take(&mut self.freed);
        if !freed.is_empty() {
            coalesce_spans(&mut freed)?;
            for span in freed {
                insert_free(conn, span)?;
            }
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
