//! The `nvlhd_*` tables of the embedded index (`docs/format.md` §5). Their layout is the
//! crate's own and may change between versions; `PRAGMA user_version`
//! carries it.

use rusqlite::Connection;

use crate::error::{Error, Result};

pub const TOC_SCHEMA_VERSION: i64 = 2;

/// Connection settings for the index. `temp_store=MEMORY` keeps every
/// temporary file off disk (the VFS refuses them); the index is megabytes.
pub(crate) fn configure(conn: &Connection, writable: bool) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16384)?;
    // The container is locked as a whole while open (`lock.rs`), so
    // SQLite may hold its locks for the connection's life. With that it
    // keeps the journal file between transactions, invalidating its header
    // at commit instead of creating and deleting a file (and syncing the
    // directory) every time, and skips re-reading the header per read.
    conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    if writable {
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        // FULL: the commit point (the synced header invalidation) is
        // durable before `commit` returns, so a committed free can never be
        // undone after its pages are reused.
        conn.pragma_update(None, "synchronous", "FULL")?;
        // A journal that a big transaction grew is cut back after it.
        conn.pragma_update(None, "journal_size_limit", 4 << 20)?;
    }
    conn.set_prepared_statement_cache_capacity(64);
    Ok(())
}

/// Lays out a brand-new index: 4 KiB pages with 32 reserved bytes (so each
/// SQLite page fills one sealed physical page) and the schema.
pub(crate) fn create(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "page_size", 4096)?;
    crate::toc_vfs::set_reserve_bytes(conn, crate::page_crypto::TRAILER_LEN as i32)?;
    conn.execute_batch(SCHEMA)?;
    conn.pragma_update(None, "user_version", TOC_SCHEMA_VERSION)?;
    if crate::toc_vfs::reserve_bytes(conn)? != crate::page_crypto::TRAILER_LEN as i32 {
        return Err(Error::corrupt("index reserved bytes"));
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
    codec      INTEGER NOT NULL,
    plain_size INTEGER NOT NULL,
    value      BLOB NOT NULL,
    PRIMARY KEY (oid, name)
);

CREATE TABLE nvlhd_streams (
    sid         INTEGER PRIMARY KEY,
    oid         INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    placement   INTEGER NOT NULL,
    codec       INTEGER NOT NULL,
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,
    seal        BLOB NOT NULL,
    UNIQUE (oid, name)
);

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
    oid       INTEGER NOT NULL REFERENCES nvlhd_objects(oid) ON DELETE CASCADE,
    tid       INTEGER NOT NULL REFERENCES nvlhd_tags(tid) ON DELETE CASCADE,
    qualifier INTEGER NULL
);
CREATE UNIQUE INDEX nvlhd_idx_object_tags ON nvlhd_object_tags(oid, tid, qualifier);
-- A unique index treats NULLs as distinct: this one makes a link without a
-- qualifier unique as well.
CREATE UNIQUE INDEX nvlhd_idx_object_tags_plain
    ON nvlhd_object_tags(oid, tid) WHERE qualifier IS NULL;
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tid, oid);
";
