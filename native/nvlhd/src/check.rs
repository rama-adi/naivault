//! [`Container::check`] (read-only consistency checks) and
//! [`Container::repair`] (`docs/architecture.md` §8).

use crate::container::Container;
use crate::error::Result;
use crate::pages::ARENA_START;
use crate::recover::{Used, small_slots, used_ranges};

#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    pub problems: Vec<String>,
    pub objects: u64,
    pub streams_checked: u64,
}

impl CheckReport {
    pub fn is_clean(&self) -> bool {
        self.problems.is_empty()
    }
}

impl Container {
    /// Rebuilds both free lists from what the index references, and trims
    /// the file after the last used page: the recovery an unclean open
    /// runs. It repairs lost or doubly free space, not overlapping data.
    pub fn repair(&self) -> Result<()> {
        self.require_writable()?;
        crate::recover::reconcile(self)
    }

    /// Checks the index (`integrity_check`), that every extent lies inside
    /// the file, and that index, data, segment and free ranges never
    /// overlap. `deep` also reads every stream, authenticating its pages and
    /// checking its digest.
    pub fn check(&self, deep: bool) -> Result<CheckReport> {
        let conn = self.conn();
        let mut report = CheckReport {
            objects: self.object_count()?,
            ..CheckReport::default()
        };
        let mut stmt = conn.prepare("PRAGMA integrity_check")?;
        for row in stmt.query_map([], |row| row.get::<_, String>(0))? {
            let line = row?;
            if line != "ok" {
                report.problems.push(format!("index: {line}"));
            }
        }
        drop(stmt);
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let table: String = row.get(0)?;
            report
                .problems
                .push(format!("dangling reference in {table}"));
        }
        drop(rows);
        drop(stmt);

        let file_pages = self
            .core
            .file_len()?
            .div_ceil(crate::page_crypto::PAGE_SIZE as u64);
        let mut ranges = used_ranges(&self.core, conn)?;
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
                report.problems.push(format!("{} has no pages", range.what));
            }
            if range.start < ARENA_START {
                report
                    .problems
                    .push(format!("{} starts inside the superblock area", range.what));
            }
            // A segment's unused tail may lie past the end of the file.
            if range.what != "free"
                && range.what != "small-object segment"
                && range.start + range.count > file_pages
            {
                report.problems.push(format!(
                    "{} runs past the end of the file ({}+{} > {file_pages})",
                    range.what, range.start, range.count
                ));
            }
            if let Some(previous) = previous
                && previous.start + previous.count > range.start
            {
                report.problems.push(format!(
                    "{} (page {}) overlaps {} (pages {}+{})",
                    range.what, range.start, previous.what, previous.start, previous.count
                ));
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
                            report.problems.push(format!(
                                "{} overlaps {} in the segment at {start}",
                                pair[1].2, pair[0].2
                            ));
                        }
                    }
                }
            }
            Err(error) => report.problems.push(error.to_string()),
        }

        if deep {
            let mut stmt = conn.prepare(
                "SELECT o.id, s.name FROM nvlhd_streams s JOIN nvlhd_objects o ON o.oid = s.oid",
            )?;
            let streams = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);
            for (object, name) in streams {
                report.streams_checked += 1;
                // Reads check the seal; the content digest is checked here.
                match self.read_stream_encoded(&object, &name) {
                    Err(error) => report.problems.push(format!("{object}/{name}: {error}")),
                    Ok(encoded) => {
                        let recorded = self.stream_info(&object, &name)?.map(|info| info.digest);
                        if recorded != Some(crate::codec::content_digest(encoded.bytes())) {
                            report
                                .problems
                                .push(format!("{object}/{name}: digest mismatch"));
                        }
                    }
                }
            }
        }
        Ok(report)
    }
}
