//! [`ReadOps::check`](crate::ReadOps::check): read-only consistency checks
//! (`docs/architecture.md` §8).

use rusqlite::Connection;

use crate::error::Result;
use crate::ids::ObjectIdBuf;
use crate::pages::{ARENA_START, Core};
use crate::recover::{Used, small_slots, used_ranges};

/// How thoroughly [`ReadOps::check`](crate::ReadOps::check) looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckDepth {
    /// The index (SQLite's `integrity_check` and foreign keys) and the page
    /// layout: every range inside the file, none overlapping.
    #[default]
    Quick,
    /// Also reads every stream, authenticating each page and checking its
    /// seal and content digest.
    Deep,
}

/// One inconsistency [`ReadOps::check`](crate::ReadOps::check) found.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Problem {
    /// SQLite's `integrity_check` reported this line.
    #[error("index: {0}")]
    Index(String),
    #[error("dangling reference in {table}")]
    DanglingReference { table: String },
    /// A range of pages with no pages in it.
    #[error("{what} has no pages")]
    EmptyRange { what: String },
    #[error("{what} starts inside the superblock area")]
    InHeader { what: String },
    #[error("{what} runs past the end of the file ({start}+{count} > {file_pages})")]
    PastEnd {
        what: String,
        start: u64,
        count: u64,
        file_pages: u64,
    },
    /// Two page ranges overlap: `what` (from `start`) and `other`
    /// (`other_start + other_count`).
    #[error("{what} (page {start}) overlaps {other} (pages {other_start}+{other_count})")]
    Overlap {
        what: String,
        start: u64,
        other: String,
        other_start: u64,
        other_count: u64,
    },
    /// Two slots of the small-object segment at `segment` overlap.
    #[error("{what} overlaps {other} in the segment at {segment}")]
    SegmentOverlap {
        what: String,
        other: String,
        segment: u64,
    },
    /// The small-object segments could not be laid out.
    #[error("{0}")]
    Segments(String),
    /// A stream failed to read: a page failed to authenticate, or the pages
    /// are not the ones its last write committed.
    #[error("{object}/{name}: {error}")]
    Unreadable {
        object: ObjectIdBuf,
        name: String,
        error: String,
    },
    #[error("{object}/{name}: digest mismatch")]
    DigestMismatch { object: ObjectIdBuf, name: String },
}

/// What [`ReadOps::check`](crate::ReadOps::check) found.
#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    pub problems: Vec<Problem>,
    pub objects: u64,
    /// Streams read ([`CheckDepth::Deep`] only).
    pub streams_checked: u64,
}

impl CheckReport {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }
}

pub(crate) fn check_on(core: &Core, conn: &Connection, depth: CheckDepth) -> Result<CheckReport> {
    let objects: i64 =
        conn.query_row("SELECT COUNT(*) FROM nvlhd_objects", [], |row| row.get(0))?;
    let mut report = CheckReport {
        objects: objects.max(0) as u64,
        ..CheckReport::default()
    };
    let mut stmt = conn.prepare("PRAGMA integrity_check")?;
    for row in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let line = row?;
        if line != "ok" {
            report.problems.push(Problem::Index(line));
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

    let file_pages = core
        .file_len()?
        .div_ceil(crate::page_crypto::PAGE_SIZE as u64);
    let mut ranges = used_ranges(core, conn)?;
    for (table, label) in [("nvlhd_free", "free")] {
        let mut stmt = conn.prepare(&format!("SELECT start_page, page_count FROM {table}"))?;
        for row in stmt.query_map([], |row| {
            Ok(Used {
                start: row.get::<_, i64>(0)? as u64,
                count: row.get::<_, i64>(1)? as u64,
                what: label.to_owned(),
            })
        })? {
            ranges.push(row?);
        }
    }
    ranges.sort_by_key(|range| range.start);
    let mut previous: Option<&Used> = None;
    for range in &ranges {
        if range.count == 0 {
            report.problems.push(Problem::EmptyRange {
                what: range.what.clone(),
            });
        }
        if range.start < ARENA_START {
            report.problems.push(Problem::InHeader {
                what: range.what.clone(),
            });
        }
        // A segment's unused tail may lie past the end of the file.
        if range.what != "free"
            && range.what != "small-object segment"
            && range.start + range.count > file_pages
        {
            report.problems.push(Problem::PastEnd {
                what: range.what.clone(),
                start: range.start,
                count: range.count,
                file_pages,
            });
        }
        if let Some(previous) = previous
            && previous.start + previous.count > range.start
        {
            report.problems.push(Problem::Overlap {
                what: range.what.clone(),
                start: range.start,
                other: previous.what.clone(),
                other_start: previous.start,
                other_count: previous.count,
            });
        }
        if previous.is_none_or(|p| range.start + range.count >= p.start + p.count) {
            previous = Some(range);
        }
    }

    match small_slots(conn) {
        Ok(segments) => {
            let mut stmt = conn.prepare(
                "SELECT start_page, page_count FROM nvlhd_small_free ORDER BY start_page",
            )?;
            let free = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for (start, count, slots) in segments {
                let mut inside = slots
                    .iter()
                    .map(|slot| (slot.start, slot.count, slot.what.clone()))
                    .chain(
                        free.iter()
                            .filter(|(s, _)| *s >= start && *s < start + count)
                            .map(|(s, c)| (*s, *c, "segment free space".to_owned())),
                    )
                    .collect::<Vec<_>>();
                inside.sort_by_key(|entry| entry.0);
                for pair in inside.windows(2) {
                    if pair[0].0 + pair[0].1 > pair[1].0 {
                        report.problems.push(Problem::SegmentOverlap {
                            what: pair[1].2.clone(),
                            other: pair[0].2.clone(),
                            segment: start,
                        });
                    }
                }
            }
        }
        Err(error) => report.problems.push(Problem::Segments(error.to_string())),
    }

    if depth == CheckDepth::Deep {
        let mut stmt = conn.prepare(
            "SELECT o.id, s.name FROM nvlhd_streams s JOIN nvlhd_objects o ON o.oid = s.oid",
        )?;
        let streams = stmt
            .query_map([], |row| {
                Ok((row.get::<_, ObjectIdBuf>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        for (object, name) in streams {
            report.streams_checked += 1;
            // Reads check the seal; the content digest is checked here.
            match crate::stream::read_stream_on(conn, core, &object, &name) {
                Err(error) => report.problems.push(Problem::Unreadable {
                    object,
                    name,
                    error: error.to_string(),
                }),
                Ok(Some((encoded, info)))
                    if info.digest != crate::codec::content_digest(encoded.as_bytes()) =>
                {
                    report
                        .problems
                        .push(Problem::DigestMismatch { object, name });
                }
                Ok(_) => {}
            }
        }
    }
    Ok(report)
}
