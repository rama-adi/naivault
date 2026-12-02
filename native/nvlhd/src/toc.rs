//! The `nvlhd_*` tables of the embedded index (`docs/format.md` §5). Their layout is the
//! crate's own and may change between versions; `PRAGMA user_version`
//! carries it.

use rusqlite::Connection;

use crate::error::{Error, Result};

pub const TOC_SCHEMA_VERSION: i64 = 1;

/// `nvlhd_settings` key, set once no tag link is stored twice (see
/// [`crate::recover::dedupe_tag_links_once`]). New containers start with it.
pub(crate) const TAG_LINKS_UNIQUE_KEY: &str = "tag_links_unique";

pub(crate) fn mark_tag_links_unique(conn: &Connection) -> Result<()> {
    conn.prepare_cached(
        "INSERT INTO nvlhd_settings (key, value) VALUES (?1, X'01')
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )?
    .execute([TAG_LINKS_UNIQUE_KEY])?;
    Ok(())
}

/// Connection settings for the index. `temp_store=MEMORY` keeps every
/// temporary file off disk (the VFS refuses them); the index is megabytes.
pub(crate) fn configure(conn: &Connection, writable: bool) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -16384)?;
    if writable {
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        // EXTRA: the journal delete (the commit point) is made durable with a
        // directory sync, so a committed free can never be undone after its
        // pages were reused.
        conn.pragma_update(None, "synchronous", "EXTRA")?;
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
    mark_tag_links_unique(conn)?;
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

pub(crate) const SCHEMA: &str = "
CREATE TABLE nvlhd_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);
CREATE TABLE nvlhd_app_settings (key TEXT PRIMARY KEY, value BLOB NOT NULL);

CREATE TABLE nvlhd_objects (
    id         TEXT PRIMARY KEY,
    kind       TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_objects_created ON nvlhd_objects(created_at DESC, id DESC);

CREATE TABLE nvlhd_meta (
    object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    name      TEXT NOT NULL,
    codec     INTEGER NOT NULL,
    value     BLOB NOT NULL,
    PRIMARY KEY (object_id, name)
);

CREATE TABLE nvlhd_streams (
    object_id   TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    placement   INTEGER NOT NULL,
    codec       INTEGER NOT NULL,
    plain_size  INTEGER NOT NULL,
    stored_size INTEGER NOT NULL,
    digest      BLOB NOT NULL,
    PRIMARY KEY (object_id, name)
);

CREATE TABLE nvlhd_extents (
    object_id    TEXT NOT NULL,
    stream       TEXT NOT NULL,
    logical_page INTEGER NOT NULL,
    start_page   INTEGER NOT NULL,
    page_count   INTEGER NOT NULL CHECK (page_count > 0),
    PRIMARY KEY (object_id, stream, logical_page),
    FOREIGN KEY (object_id, stream) REFERENCES nvlhd_streams(object_id, name) ON DELETE CASCADE
);
CREATE INDEX nvlhd_idx_extents_start ON nvlhd_extents(start_page);

CREATE TABLE nvlhd_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE INDEX nvlhd_idx_free_len ON nvlhd_free(page_count, start_page);

CREATE TABLE nvlhd_small_segments (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);
CREATE TABLE nvlhd_small_free (start_page INTEGER PRIMARY KEY, page_count INTEGER NOT NULL);

CREATE TABLE nvlhd_collections (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    title_norm TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX nvlhd_idx_collections_title ON nvlhd_collections(title_norm);
CREATE TABLE nvlhd_collection_objects (
    collection_id TEXT NOT NULL REFERENCES nvlhd_collections(id) ON DELETE CASCADE,
    object_id     TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    PRIMARY KEY (collection_id, object_id)
);
CREATE INDEX nvlhd_idx_collection_objects_obj
    ON nvlhd_collection_objects(object_id, collection_id);

CREATE TABLE nvlhd_tags (
    rowid      INTEGER PRIMARY KEY,
    id         TEXT NOT NULL UNIQUE,
    namespace  TEXT NOT NULL,
    text       TEXT NOT NULL,
    text_norm  TEXT NOT NULL,
    parent_id  TEXT NULL REFERENCES nvlhd_tags(id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    UNIQUE (namespace, text_norm)
);
CREATE TABLE nvlhd_object_tags (
    object_id TEXT NOT NULL REFERENCES nvlhd_objects(id) ON DELETE CASCADE,
    tag_id    TEXT NOT NULL REFERENCES nvlhd_tags(id) ON DELETE CASCADE,
    qualifier INTEGER NULL,
    PRIMARY KEY (object_id, tag_id, qualifier)
);
CREATE INDEX nvlhd_idx_object_tags_tag ON nvlhd_object_tags(tag_id, object_id);
";
