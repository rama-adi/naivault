//! [`ReadOps::check`](crate::ReadOps::check): read-only consistency checks.
//!
//! Leaked pages (arena pages neither free nor referenced, what a crash or
//! a failed rollback leaves) are reported only where every page is
//! accounted for: on the writer's connection outside a transaction, or on
//! a container nothing writes. A [`Reader`](crate::Reader) cannot tell a
//! leak from pages an open transaction just took from the arena end.
//! [`Container::repair`](crate::Container::repair) fixes leaked, lost and
//! doubly-free space (the free-list rebuild in
//! [`crate::maintenance::recover`]); it does not fix overlapping data.

use std::fmt;
use std::ops::ControlFlow;
use std::sync::Arc;

use rusqlite::{Connection, DatabaseName};

use crate::container::read::Parts;
use crate::crypto::page_crypto::PAGE_SIZE;
use crate::error::{Error, Result};
use crate::ids::{ObjectId, ObjectIdBuf};
use crate::maintenance::progress::{Phase, Progress, ProgressFn, Reporter, debug_callback};
use crate::maintenance::recover::{Stray, Used, small_slots_checked, used_ranges};
use crate::pages::{ARENA_START, Core};

/// How thoroughly [`ReadOps::check`](crate::ReadOps::check) looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CheckDepth {
    /// The index (SQLite's `integrity_check` and foreign keys) and the page
    /// layout: every range inside the file, none overlapping, none leaked.
    /// Fast: reads the index, not the streams.
    #[default]
    Quick,
    /// Also reads every stream, authenticating each page and checking its
    /// seal and content digest. Reads the whole file.
    Deep,
}

/// What holds a range of pages, in a [`Problem`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PageOwner {
    /// An extent of the index.
    Index,
    /// The write-ahead log kept inside the file.
    Wal,
    /// A stream: an extent of an extent-placed stream, or a small stream's
    /// slot inside a small-object segment.
    Stream {
        /// The object the stream belongs to.
        object: ObjectIdBuf,
        /// The stream's name.
        name: String,
    },
    /// A small-object segment as a whole.
    SmallSegment,
    /// A free slot inside a small-object segment.
    SegmentFree,
    /// A range on the main free list.
    Free,
}

impl PageOwner {
    /// Whether this is free space: the free lists are what
    /// [`Container::repair`](crate::Container::repair) rebuilds.
    #[must_use]
    pub fn is_free(&self) -> bool {
        matches!(self, Self::Free | Self::SegmentFree)
    }

    /// The stream, if a stream holds the range.
    #[must_use]
    pub fn stream(&self) -> Option<(&ObjectId, &str)> {
        match self {
            Self::Stream { object, name } => Some((object, name)),
            _ => None,
        }
    }
}

impl fmt::Display for PageOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Index => f.write_str("the index"),
            Self::Wal => f.write_str("the embedded write-ahead log"),
            Self::Stream { object, name } => write!(f, "stream {object}/{name}"),
            Self::SmallSegment => f.write_str("a small-object segment"),
            Self::SegmentFree => f.write_str("free space in a small-object segment"),
            Self::Free => f.write_str("free space"),
        }
    }
}

/// One inconsistency [`ReadOps::check`](crate::ReadOps::check) found.
///
/// [`Self::fixed_by_repair`] says whether
/// [`Container::repair`](crate::Container::repair) fixes it, and
/// [`CheckReport::damaged_streams`] lists the streams the rest put at risk.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum Problem {
    /// SQLite's `integrity_check` reported this.
    #[error("index: {message}")]
    Index {
        /// SQLite's message.
        message: String,
    },
    /// A row of this index table refers to a row that does not exist
    /// (SQLite's `foreign_key_check`).
    #[error("dangling reference in index table {table}")]
    DanglingReference {
        /// The table with the dangling row.
        table: String,
    },
    /// A page range with no pages in it.
    #[error("{owner} is an empty page range at page {start}")]
    EmptyRange {
        /// What the range belongs to.
        owner: PageOwner,
        /// Its first page.
        start: u64,
    },
    /// A page range that starts inside the header (pages `0..16`).
    #[error("{owner} starts inside the header (pages {start}+{count})")]
    InHeader {
        /// What the range belongs to.
        owner: PageOwner,
        /// Its first page.
        start: u64,
        /// Its length in pages.
        count: u64,
    },
    /// A page range that runs past the end of the file.
    #[error(
        "{owner} runs past the end of the file (pages {start}+{count}, the file has {file_pages})"
    )]
    PastEnd {
        /// What the range belongs to.
        owner: PageOwner,
        /// Its first page.
        start: u64,
        /// Its length in pages.
        count: u64,
        /// Pages in the file.
        file_pages: u64,
    },
    /// Two page ranges overlap.
    #[error("{owner} (pages {start}+{count}) overlaps {other} (pages {other_start}+{other_count})")]
    Overlap {
        /// One range's owner.
        owner: PageOwner,
        /// Its first page.
        start: u64,
        /// Its length in pages.
        count: u64,
        /// The range it overlaps: the one before it in the file.
        other: PageOwner,
        /// That range's first page.
        other_start: u64,
        /// That range's length in pages.
        other_count: u64,
    },
    /// Two slots inside the small-object segment at `segment` overlap.
    #[error("{owner} overlaps {other} in the small-object segment at page {segment}")]
    SegmentOverlap {
        /// One slot's owner.
        owner: PageOwner,
        /// The slot it overlaps.
        other: PageOwner,
        /// The segment's first page.
        segment: u64,
    },
    /// A small stream's slot lies outside every small-object segment.
    #[error("{owner} (pages {start}+{count}) lies outside every small-object segment")]
    OutsideSegment {
        /// The stream.
        owner: PageOwner,
        /// The slot's first page.
        start: u64,
        /// The slot's length in pages.
        count: u64,
    },
    /// Arena pages that are neither free nor in use: space lost until a
    /// repair returns it to the free list. Left by a crash or a failed
    /// rollback; harmless otherwise.
    #[error("pages {start}+{count} are leaked: neither free nor in use")]
    Leaked {
        /// The first leaked page.
        start: u64,
        /// How many pages from it.
        count: u64,
    },
    /// A stream failed to read: a page failed to authenticate, or its pages
    /// are not the ones its last write committed ([`CheckDepth::Deep`]).
    #[error("stream {object}/{name} is unreadable: {error}")]
    Unreadable {
        /// The object the stream belongs to.
        object: ObjectIdBuf,
        /// The stream's name.
        name: String,
        /// Why it failed to read.
        #[source]
        error: Arc<Error>,
    },
    /// A stream read, but its bytes do not match its content digest
    /// ([`CheckDepth::Deep`]).
    #[error("stream {object}/{name}: content digest mismatch")]
    DigestMismatch {
        /// The object the stream belongs to.
        object: ObjectIdBuf,
        /// The stream's name.
        name: String,
    },
}

impl Problem {
    /// Whether [`Container::repair`](crate::Container::repair) fixes this:
    /// leaked pages, and free ranges that are empty, misplaced or overlap
    /// something (the free lists are rebuilt from what the index uses).
    /// Problems with the index itself, with data overlapping data, and
    /// with stream contents it does not fix.
    #[must_use]
    pub fn fixed_by_repair(&self) -> bool {
        match self {
            Self::Leaked { .. } => true,
            Self::EmptyRange { owner, .. }
            | Self::InHeader { owner, .. }
            | Self::PastEnd { owner, .. } => owner.is_free(),
            Self::Overlap { owner, other, .. } | Self::SegmentOverlap { owner, other, .. } => {
                owner.is_free() || other.is_free()
            }
            Self::Index { .. }
            | Self::DanglingReference { .. }
            | Self::OutsideSegment { .. }
            | Self::Unreadable { .. }
            | Self::DigestMismatch { .. } => false,
        }
    }

    /// The streams this problem damages or puts at risk, if it is not one
    /// a repair fixes.
    fn damaged_streams(&self) -> Vec<(&ObjectId, &str)> {
        if self.fixed_by_repair() {
            return Vec::new();
        }
        match self {
            Self::Unreadable { object, name, .. } | Self::DigestMismatch { object, name } => {
                vec![(object.as_ref(), name.as_str())]
            }
            Self::EmptyRange { owner, .. }
            | Self::InHeader { owner, .. }
            | Self::PastEnd { owner, .. }
            | Self::OutsideSegment { owner, .. } => owner.stream().into_iter().collect(),
            Self::Overlap { owner, other, .. } | Self::SegmentOverlap { owner, other, .. } => {
                owner.stream().into_iter().chain(other.stream()).collect()
            }
            Self::Index { .. } | Self::DanglingReference { .. } | Self::Leaked { .. } => Vec::new(),
        }
    }
}

/// What [`ReadOps::check`](crate::ReadOps::check) found.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CheckReport {
    /// How thoroughly the check looked.
    pub depth: CheckDepth,
    /// Every inconsistency found, in the order found.
    pub problems: Vec<Problem>,
    /// Objects in the container.
    pub objects: u64,
    /// Streams read ([`CheckDepth::Deep`] only).
    pub streams_checked: u64,
    /// Whether the check ran to the end. `false` when its progress callback
    /// stopped it: `problems` then holds what it found until then.
    pub complete: bool,
}

impl CheckReport {
    /// Whether the check ran to the end and found nothing wrong.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.complete && self.problems.is_empty()
    }

    /// Whether the check ran to the end; see [`Self::complete`].
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Whether any problem is one [`Container::repair`](crate::Container::repair)
    /// fixes.
    pub fn needs_repair(&self) -> bool {
        self.problems.iter().any(Problem::fixed_by_repair)
    }

    /// The streams the problems damage or put at risk, as `(object, stream
    /// name)` pairs, sorted and without repeats: unreadable streams, digest
    /// mismatches, and streams whose pages overlap other data or lie
    /// outside the file. A repair does not bring these back; restore them
    /// from a backup or delete them.
    pub fn damaged_streams(&self) -> Vec<(ObjectIdBuf, String)> {
        let mut streams = self
            .problems
            .iter()
            .flat_map(Problem::damaged_streams)
            .map(|(object, name)| (object.to_owned(), name.to_owned()))
            .collect::<Vec<_>>();
        streams.sort();
        streams.dedup();
        streams
    }
}

/// A consistency check with a progress callback, from
/// [`ReadOps::check_with`](crate::ReadOps::check_with); run it with
/// [`Self::run`].
#[must_use = "a check does nothing until `.run()`"]
pub struct Check<'a> {
    parts: Parts<'a>,
    depth: CheckDepth,
    progress: Option<ProgressFn<'a>>,
}

impl fmt::Debug for Check<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Check")
            .field("depth", &self.depth)
            .field("progress", &debug_callback(&self.progress))
            .finish_non_exhaustive()
    }
}

impl<'a> Check<'a> {
    pub(crate) fn new(parts: Parts<'a>, depth: CheckDepth) -> Self {
        Self {
            parts,
            depth,
            progress: None,
        }
    }

    /// Calls `progress` as the check goes: after the index check and after
    /// each stream read. [`ControlFlow::Break`] stops the check; [`Self::run`]
    /// then returns what it found so far, with
    /// [`CheckReport::complete`] `false`.
    pub fn progress(mut self, progress: impl FnMut(&Progress) -> ControlFlow<()> + 'a) -> Self {
        self.progress = Some(Box::new(progress));
        self
    }

    /// Runs the check. Finding problems is not an error: they are in the
    /// report.
    ///
    /// # Errors
    ///
    /// Only when the check itself cannot run: an I/O or index error while
    /// reading the index. A stopped check is not an error either.
    pub fn run(self) -> Result<CheckReport> {
        // On a `Reader`, one snapshot: a commit landing part way through
        // would otherwise look like damage.
        let _scope = self.parts.read_scope()?;
        check_on(self.parts.core, self.parts.conn, self.depth, self.progress)
    }
}

fn count(conn: &Connection, sql: &str) -> Result<u64> {
    let value: i64 = conn.query_row(sql, [], |row| row.get(0))?;
    Ok(value.max(0) as u64)
}

fn check_on(
    core: &Core,
    conn: &Connection,
    depth: CheckDepth,
    progress: Option<ProgressFn<'_>>,
) -> Result<CheckReport> {
    let mut report = CheckReport {
        depth,
        problems: Vec::new(),
        objects: count(conn, "SELECT COUNT(*) FROM nvlhd_objects")?,
        streams_checked: 0,
        complete: false,
    };
    let index_pages = count(conn, "PRAGMA page_count")?;
    let stream_pages = if depth == CheckDepth::Deep {
        count(
            conn,
            "SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_extents",
        )?
    } else {
        0
    };
    let mut reporter = Reporter::new(progress, Phase::CheckingIndex, index_pages + stream_pages);
    match check_into(core, conn, depth, &mut reporter, &mut report) {
        Ok(()) => report.complete = true,
        Err(Error::Cancelled) => {}
        Err(error) => return Err(error),
    }
    Ok(report)
}

fn check_into(
    core: &Core,
    conn: &Connection,
    depth: CheckDepth,
    reporter: &mut Reporter<'_>,
    report: &mut CheckReport,
) -> Result<()> {
    reporter.advance(0)?;
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    for row in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let message = row?;
        if message != "ok" {
            report.problems.push(Problem::Index { message });
        }
    }
    drop(stmt);
    let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        report.problems.push(Problem::DanglingReference { table });
    }
    drop(rows);
    drop(stmt);
    let index_pages = count(conn, "PRAGMA page_count")?;
    reporter.phase(Phase::CheckingLayout);
    reporter.advance(index_pages)?;

    check_layout(core, conn, report)?;

    if depth == CheckDepth::Deep {
        reporter.phase(Phase::ReadingStreams);
        reporter.advance(0)?;
        let mut stmt = conn.prepare(
            "SELECT o.id, s.name,
                    (SELECT COALESCE(SUM(e.page_count), 0) FROM nvlhd_extents e
                     WHERE e.sid = s.sid)
             FROM nvlhd_streams s JOIN nvlhd_objects o ON o.oid = s.oid",
        )?;
        let streams = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, ObjectIdBuf>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?.max(0) as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for (object, name, pages) in streams {
            report.streams_checked += 1;
            // Reads check the seal; the content digest is checked here.
            match crate::stream::read_stream_on(conn, core, &object, &name) {
                Err(error) => report.problems.push(Problem::Unreadable {
                    object,
                    name,
                    error: Arc::new(error),
                }),
                Ok(Some((encoded, info)))
                    if info.digest != crate::format::codec::content_digest(encoded.as_bytes()) =>
                {
                    report
                        .problems
                        .push(Problem::DigestMismatch { object, name });
                }
                Ok(_) => {}
            }
            reporter.advance(pages)?;
        }
    }
    Ok(())
}

/// Whether every page the index does not reference is on a free list in
/// this view: on the writer's connection outside a transaction, or on a
/// container nothing writes. A [`Reader`](crate::Reader) or a transaction
/// may not see pages another write has taken from the end of the arena or
/// freed but not yet listed, so leaks are not looked for there.
fn sees_whole_arena(core: &Core, conn: &Connection) -> Result<bool> {
    Ok(conn.is_autocommit() && (!core.writable || !conn.is_readonly(DatabaseName::Main)?))
}

fn check_layout(core: &Core, conn: &Connection, report: &mut CheckReport) -> Result<()> {
    let file_pages = core.file_len()?.div_ceil(PAGE_SIZE as u64);
    let mut ranges = used_ranges(core, conn)?;
    let mut stmt = conn.prepare("SELECT start_page, page_count FROM nvlhd_free")?;
    for row in stmt.query_map([], |row| {
        Ok(Used {
            start: row.get::<_, i64>(0)? as u64,
            count: row.get::<_, i64>(1)? as u64,
            owner: PageOwner::Free,
        })
    })? {
        ranges.push(row?);
    }
    drop(stmt);
    ranges.sort_by_key(|range| range.start);
    let mut previous: Option<&Used> = None;
    for range in &ranges {
        if range.count == 0 {
            report.problems.push(Problem::EmptyRange {
                owner: range.owner.clone(),
                start: range.start,
            });
        }
        if range.start < ARENA_START {
            report.problems.push(Problem::InHeader {
                owner: range.owner.clone(),
                start: range.start,
                count: range.count,
            });
        }
        // A segment's unused tail may lie past the end of the file.
        if !matches!(range.owner, PageOwner::Free | PageOwner::SmallSegment)
            && range.start + range.count > file_pages
        {
            report.problems.push(Problem::PastEnd {
                owner: range.owner.clone(),
                start: range.start,
                count: range.count,
                file_pages,
            });
        }
        if let Some(previous) = previous
            && previous.start + previous.count > range.start
        {
            report.problems.push(Problem::Overlap {
                owner: range.owner.clone(),
                start: range.start,
                count: range.count,
                other: previous.owner.clone(),
                other_start: previous.start,
                other_count: previous.count,
            });
        }
        if previous.is_none_or(|p| range.start + range.count >= p.start + p.count) {
            previous = Some(range);
        }
    }

    if sees_whole_arena(core, conn)? {
        let arena_end = core.arena_end()?;
        let mut cursor = ARENA_START;
        for range in ranges.iter().filter(|range| range.count > 0) {
            if range.start > cursor {
                report.problems.push(Problem::Leaked {
                    start: cursor,
                    count: range.start - cursor,
                });
            }
            cursor = cursor.max(range.start + range.count);
        }
        if arena_end > cursor {
            report.problems.push(Problem::Leaked {
                start: cursor,
                count: arena_end - cursor,
            });
        }
    }

    let (segments, strays) = small_slots_checked(conn)?;
    for Stray(slot) in strays {
        report.problems.push(Problem::OutsideSegment {
            owner: slot.owner,
            start: slot.start,
            count: slot.count,
        });
    }
    let mut stmt =
        conn.prepare("SELECT start_page, page_count FROM nvlhd_small_free ORDER BY start_page")?;
    let free = stmt
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (start, count, slots) in segments {
        let mut inside = slots
            .iter()
            .map(|slot| (slot.start, slot.count, slot.owner.clone()))
            .chain(
                free.iter()
                    .filter(|(s, _)| *s >= start && *s < start + count)
                    .map(|(s, c)| (*s, *c, PageOwner::SegmentFree)),
            )
            .collect::<Vec<_>>();
        inside.sort_by_key(|entry| entry.0);
        for pair in inside.windows(2) {
            if pair[0].0 + pair[0].1 > pair[1].0 {
                report.problems.push(Problem::SegmentOverlap {
                    owner: pair[1].2.clone(),
                    other: pair[0].2.clone(),
                    segment: start,
                });
            }
        }
    }
    Ok(())
}
