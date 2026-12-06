//! The `nvlhd_*` tables of the embedded index (`docs/format.md` §5). Their layout is the
//! crate's own and may change between versions; `PRAGMA user_version`
//! carries it.

use rusqlite::Connection;

use crate::error::{Error, Result};

/// 2: stream and metadata codecs are stored by name (TEXT), not number.
pub const TOC_SCHEMA_VERSION: i64 = 2;

/// Index pages logged between checkpoints.
const LOG_PAGES: i64 = 4096;

/// Connection settings for the index. `temp_store=MEMORY` keeps every
/// temporary file off disk (the VFS refuses them); the index is megabytes.
/// `locking_mode = NORMAL` with the VFS's in-memory SHM lets concurrent
/// in-process [`crate::Reader`] connections read WAL snapshots while the
/// writer commits.
pub(crate) fn configure(conn: &Connection, writable: bool) -> Result<()> {
    conn.pragma_update(None, "locking_mode", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16384)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    if writable {
        // FULL: every commit syncs the log before `commit` returns, so a
        // committed free can never be undone after its pages are reused.
        conn.pragma_update(None, "synchronous", "FULL")?;
        // Checkpoint about every 16 MiB of log: a page that many commits
        // change is written home once per checkpoint, and each checkpoint
        // costs a sync of the container. The log is mirrored in memory
        // (`toc_vfs::Sidecar`), so this also bounds its memory.
        conn.pragma_update(None, "wal_autocheckpoint", LOG_PAGES)?;
        // After a checkpoint the log file is cut back to 4 MiB (measured to
        // write less than keeping all of it).
        conn.pragma_update(None, "journal_size_limit", 4 << 20)?;
        let pages: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        // A new index switches once its layout is fixed (`create`): the
        // switch writes page 1, which fixes the page size and reserve.
        if pages > 0 {
            use_wal(conn)?;
        }
    }
    conn.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// Configures a concurrent read-only connection attached to the same `Core`.
pub(crate) fn configure_reader(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "locking_mode", "NORMAL")?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -8192)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// Lays out a brand-new index: 4 KiB pages with 32 reserved bytes (so each
/// SQLite page fills one sealed physical page) and the schema.
pub(crate) fn create(conn: &Connection, core: &crate::pages::Core) -> Result<()> {
    conn.pragma_update(None, "page_size", 4096)?;
    crate::index::toc_vfs::set_reserve_bytes(conn, crate::crypto::page_crypto::TRAILER_LEN as i32)?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", TOC_SCHEMA_VERSION)?;
    // The header SQLite wrote, not the setting it was asked for: a page
    // laid out without the reserve would lose its last bytes to the
    // trailer.
    let mut header = [0_u8; 100];
    core.toc_read(0, &mut header)?;
    if header[20] != crate::crypto::page_crypto::TRAILER_LEN as u8 {
        return Err(Error::corrupt("index reserved bytes"));
    }
    use_wal(conn)
}

/// Commits append to a write-ahead log (`docs/format.md` §4.2) while the
/// container is open for writing; [`end_wal`] goes back before closing.
pub(crate) fn use_wal(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        return Err(Error::corrupt("index refused write-ahead logging"));
    }
    Ok(())
}

/// Copies every logged page into the index and empties the log.
pub(crate) fn checkpoint(conn: &Connection) -> Result<()> {
    let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if busy != 0 {
        return Err(Error::corrupt("index log checkpoint was blocked"));
    }
    Ok(())
}

/// Checkpoints the log into the index and deletes it, leaving an index
/// that read-only opens use without a log.
pub(crate) fn end_wal(conn: &Connection) -> Result<()> {
    let mode: String = conn.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    if mode != "delete" {
        return Err(Error::corrupt("index kept its write-ahead log"));
    }
    Ok(())
}

pub(crate) fn check_version(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != TOC_SCHEMA_VERSION {
        return Err(Error::Unsupported("index schema version"));
    }
    Ok(())
}

/// Rows refer to each other by small integer keys (`oid`, `sid`, `tid`,
/// `cid`); the text ids applications use are looked up once, through their
/// unique index. Integer keys keep every index small, and rows created
/// together sit together, so a transaction rewrites few index pages.
pub(crate) const SCHEMA: &str = "
CREATE TABLE nvlhd_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL) WITHOUT ROWID;
CREATE TABLE nvlhd_app_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL) WITHOUT ROWID;

CREATE TABLE nvlhd_objects (
    oid        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    kind       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_objects_created ON nvlhd_objects(created_at DESC, id DESC);

CREATE TABLE nvlhd_meta (
    oid        INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    codec      TEXT NOT NULL,
    plain_size INTEGER NOT NULL,
    value      BLOB NOT NULL,
    PRIMARY KEY (oid, name)
) WITHOUT ROWID;

CREATE TABLE nvlhd_streams (
    sid         INTEGER PRIMARY KEY,
    oid         INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    placement   INTEGER NOT NULL,
    codec       TEXT NOT NULL,
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,
    seal        BLOB NOT NULL,
    content_hash BLOB,
    content_type TEXT,
    written_at  INTEGER NOT NULL,
    UNIQUE (oid, name)
);
CREATE INDEX nvlhd_idx_streams_hash ON nvlhd_streams(content_hash)
    WHERE content_hash IS NOT NULL;

CREATE TABLE nvlhd_extents (
    sid          INTEGER NOT NULL REFERENCES nvlhd_streams(sid) ON DELETE CASCADE,
    logical_page INTEGER NOT NULL,
    start_page   INTEGER NOT NULL,
    page_count   INTEGER NOT NULL CHECK (page_count > 0),
    PRIMARY KEY (sid, logical_page)
) WITHOUT ROWID;
CREATE INDEX nvlhd_idx_extents_start ON nvlhd_extents(start_page);

CREATE TABLE nvlhd_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE INDEX nvlhd_idx_free_len ON nvlhd_free(page_count, start_page);

CREATE TABLE nvlhd_small_segments (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE TABLE nvlhd_small_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);

CREATE TABLE nvlhd_collections (
    cid        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    title      TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE nvlhd_collection_objects (
    cid INTEGER NOT NULL REFERENCES nvlhd_collections(cid) ON DELETE CASCADE,
    oid INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    PRIMARY KEY (cid, oid)
) WITHOUT ROWID;
CREATE INDEX nvlhd_idx_collection_objects_obj ON nvlhd_collection_objects(oid, cid);

CREATE TABLE nvlhd_tags (
    tid        INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    namespace  TEXT NOT NULL,
    text       TEXT NOT NULL,
    text_norm  TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (namespace, text_norm)
);
CREATE TABLE nvlhd_object_tags (
    oid           INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    tid           INTEGER NOT NULL REFERENCES nvlhd_tags(tid) ON DELETE CASCADE,
    has_qualifier INTEGER NOT NULL CHECK (has_qualifier IN (0, 1)),
    qualifier     INTEGER NOT NULL,
    PRIMARY KEY (oid, tid, has_qualifier, qualifier)
) WITHOUT ROWID;
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tid, oid);
";
