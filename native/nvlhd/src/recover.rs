//! Free-space bookkeeping on open and close (`docs/architecture.md` §8).
//!
//! The arena end is never stored. After a clean close it is the end of the
//! last allocated or free range. After an unclean close, pages written by
//! transactions that never committed are referenced by nothing, so both
//! free lists are rebuilt as the complement of what the index references.

use rusqlite::{Connection, params};

use crate::container::Container;
use crate::error::{Error, Result};
use crate::pages::{ARENA_START, Core};

/// A used range and what holds it, for overlap reports.
#[derive(Debug, Clone)]
pub(crate) struct Used {
    pub start: u64,
    pub count: u64,
    pub what: String,
}

/// Every range the index references: index extents, extent-placed
/// streams and small-object segments.
pub(crate) fn used_ranges(core: &Core, conn: &Connection) -> Result<Vec<Used>> {
    let mut used = Vec::new();
    for (start, count) in core.state()?.sb.toc_map.iter() {
        used.push(Used {
            start: *start,
            count: u64::from(*count),
            what: "index".to_owned(),
        });
    }
    let mut stmt = conn.prepare(
        "SELECT e.start_page, e.page_count, e.object_id || '/' || e.stream
         FROM nvlhd_extents e JOIN nvlhd_streams s
           ON s.object_id = e.object_id AND s.name = e.stream
         WHERE s.placement = 0",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Used {
            start: row.get::<_, i64>(0)? as u64,
            count: row.get::<_, i64>(1)? as u64,
            what: row.get(2)?,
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
            what: "small-object segment".to_owned(),
        })
    })?;
    for row in rows {
        used.push(row?);
    }
    used.sort_by_key(|range| range.start);
    Ok(used)
}

/// Small-object slots by segment: `(segment start, count, slots)`.
pub(crate) fn small_slots(conn: &Connection) -> Result<Vec<(u64, u64, Vec<Used>)>> {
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
        "SELECT e.start_page, e.page_count, e.object_id || '/' || e.stream
         FROM nvlhd_extents e JOIN nvlhd_streams s
           ON s.object_id = e.object_id AND s.name = e.stream
         WHERE s.placement = 1 ORDER BY e.start_page",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(Used {
            start: row.get::<_, i64>(0)? as u64,
            count: row.get::<_, i64>(1)? as u64,
            what: row.get(2)?,
        })
    })?;
    for row in rows {
        let slot = row?;
        let segment = segments
            .iter_mut()
            .rev()
            .find(|(start, _, _)| *start <= slot.start)
            .filter(|(start, count, _)| slot.start + slot.count <= start + count)
            .ok_or_else(|| Error::corrupt(format!("{} lies outside every segment", slot.what)))?;
        segment.2.push(slot);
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
    for (start, count) in c.core.state()?.sb.toc_map.iter() {
        end = end.max(start + u64::from(*count));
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
    if c.core.file_len()? > end * crate::page_crypto::PAGE_SIZE as u64 {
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
    c.invalidate_cache();
    Ok(())
}

/// Rows of `nvlhd_object_tags` that repeat an earlier `(object, tag, NULL)`
/// link. Only NULL qualifiers can repeat: the primary key rejects repeats
/// of any other value.
const DUPLICATE_TAG_LINKS: &str = "FROM nvlhd_object_tags
     WHERE qualifier IS NULL AND rowid NOT IN (
         SELECT MIN(rowid) FROM nvlhd_object_tags
         WHERE qualifier IS NULL GROUP BY object_id, tag_id)";

/// How many tag links are stored more than once.
pub(crate) fn count_duplicate_tag_links(conn: &Connection) -> Result<u64> {
    let count: i64 = conn.query_row(
        &format!("SELECT COUNT(*) {DUPLICATE_TAG_LINKS}"),
        [],
        |row| row.get(0),
    )?;
    Ok(count as u64)
}

/// Deletes tag links stored more than once, keeping the first of each.
/// Returns how many rows went.
pub(crate) fn dedupe_tag_links(conn: &Connection) -> Result<usize> {
    Ok(conn.execute(&format!("DELETE {DUPLICATE_TAG_LINKS}"), [])?)
}

/// Before `link_tag` compared NULL qualifiers, linking the same tag twice
/// with no qualifier stored the link twice. On the first writable open of
/// such a container, remove the repeats and record that in
/// `nvlhd_settings` so later opens skip the scan.
pub(crate) fn dedupe_tag_links_once(c: &Container) -> Result<()> {
    if c.setting("nvlhd_settings", crate::toc::TAG_LINKS_UNIQUE_KEY)?
        .is_some()
    {
        return Ok(());
    }
    c.write(|tx| {
        dedupe_tag_links(tx.conn())?;
        crate::toc::mark_tag_links_unique(tx.conn())
    })?;
    c.invalidate_cache();
    Ok(())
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
        if core.file_len()? > end * crate::page_crypto::PAGE_SIZE as u64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_removes_only_repeated_null_links() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::toc::SCHEMA).unwrap();
        // What older `link_tag` (`INSERT OR IGNORE`) could leave behind.
        conn.execute_batch(
            "INSERT INTO nvlhd_objects (id, kind, created_at) VALUES ('a', 'k', 0), ('b', 'k', 0);
             INSERT INTO nvlhd_tags (id, namespace, text, text_norm, created_at)
                 VALUES ('t1', 'n', 'x', 'x', 0), ('t2', 'n', 'y', 'y', 0);
             INSERT INTO nvlhd_object_tags (object_id, tag_id, qualifier) VALUES
                 ('a', 't1', NULL), ('a', 't1', NULL), ('a', 't1', NULL),
                 ('a', 't1', 0), ('a', 't2', NULL), ('b', 't1', NULL), ('b', 't1', NULL);",
        )
        .unwrap();
        assert_eq!(count_duplicate_tag_links(&conn).unwrap(), 3);
        assert_eq!(dedupe_tag_links(&conn).unwrap(), 3);
        assert_eq!(count_duplicate_tag_links(&conn).unwrap(), 0);
        let mut links = conn
            .prepare("SELECT object_id, tag_id, qualifier FROM nvlhd_object_tags")
            .unwrap()
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        links.sort();
        assert_eq!(
            links,
            [
                ("a".into(), "t1".into(), None),
                ("a".into(), "t1".into(), Some(0)),
                ("a".into(), "t2".into(), None),
                ("b".into(), "t1".into(), None),
            ]
        );
    }
}
