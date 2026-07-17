use rusqlite::{Connection, OptionalExtension, params};

use crate::error::StoreError;

pub const CURRENT_SCHEMA_VERSION: u32 = 2;
const CREATED_AT_BACKFILL_META_KEY: &str = "created_at_backfill_v1";

pub fn initialize_schema(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS vault_metadata (
            key TEXT PRIMARY KEY,
            value BLOB NOT NULL
        );

        CREATE TABLE IF NOT EXISTS images (
            id TEXT PRIMARY KEY,
            base_caption BLOB NOT NULL,
            charas_caption BLOB NOT NULL,
            type TEXT NOT NULL,
            image BLOB NOT NULL,
            thumbnail BLOB NOT NULL,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS captions (
            id TEXT PRIMARY KEY,
            text BLOB NOT NULL,
            type TEXT NOT NULL,
            parent_id TEXT NULL REFERENCES captions(id) ON DELETE SET NULL,
            lookup_hash BLOB NOT NULL UNIQUE,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS image_captions (
            image_id TEXT NOT NULL REFERENCES images(id) ON DELETE CASCADE,
            caption_id TEXT NOT NULL REFERENCES captions(id) ON DELETE CASCADE,
            chara_idx INTEGER NULL,
            PRIMARY KEY (image_id, caption_id, chara_idx)
        );

        CREATE TABLE IF NOT EXISTS categories (
            id TEXT PRIMARY KEY,
            title BLOB NOT NULL,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS category_images (
            image_id TEXT NOT NULL REFERENCES images(id) ON DELETE CASCADE,
            category_id TEXT NOT NULL REFERENCES categories(id) ON DELETE CASCADE,
            PRIMARY KEY (image_id, category_id)
        );

        CREATE TABLE IF NOT EXISTS v2_image_metadata (
            image_id TEXT PRIMARY KEY REFERENCES images(id) ON DELETE CASCADE,
            metadata_json BLOB NOT NULL
        );

        CREATE TABLE IF NOT EXISTS v2_captions (
            id TEXT PRIMARY KEY,
            text BLOB NOT NULL,
            type TEXT NOT NULL,
            parent_id TEXT NULL REFERENCES v2_captions(id) ON DELETE SET NULL,
            lookup_hash BLOB NOT NULL UNIQUE,
            created_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS v2_image_captions (
            image_id TEXT NOT NULL REFERENCES images(id) ON DELETE CASCADE,
            caption_id TEXT NOT NULL REFERENCES v2_captions(id) ON DELETE CASCADE,
            chara_idx INTEGER NULL,
            PRIMARY KEY (image_id, caption_id, chara_idx)
        );
        ",
    )?;

    migrate_add_created_at_columns(conn)?;
    migrate_add_compression_columns(conn)?;
    conn.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_images_created_at ON images(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_images_created_at_id ON images(created_at DESC, id DESC);
        CREATE INDEX IF NOT EXISTS idx_captions_created_at ON captions(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_categories_created_at ON categories(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_category_images_category_id_image_id ON category_images(category_id, image_id);
        CREATE INDEX IF NOT EXISTS idx_image_captions_caption_id_image_id ON image_captions(caption_id, image_id);
        CREATE INDEX IF NOT EXISTS idx_v2_captions_created_at ON v2_captions(created_at DESC);
        CREATE INDEX IF NOT EXISTS idx_v2_image_captions_image_id ON v2_image_captions(image_id);
        CREATE INDEX IF NOT EXISTS idx_v2_image_captions_caption_id_image_id ON v2_image_captions(caption_id, image_id);
        ",
    )?;
    Ok(())
}

fn migrate_add_compression_columns(conn: &Connection) -> Result<(), StoreError> {
    ensure_column(
        conn,
        "images",
        "image_codec",
        "ALTER TABLE images ADD COLUMN image_codec INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "images",
        "thumbnail_codec",
        "ALTER TABLE images ADD COLUMN thumbnail_codec INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "images",
        "image_original_size",
        "ALTER TABLE images ADD COLUMN image_original_size INTEGER NULL",
    )?;
    ensure_column(
        conn,
        "images",
        "thumbnail_original_size",
        "ALTER TABLE images ADD COLUMN thumbnail_original_size INTEGER NULL",
    )?;
    Ok(())
}

fn migrate_add_created_at_columns(conn: &Connection) -> Result<(), StoreError> {
    // These table scans are only needed once for vaults created before the
    // created_at columns existed.  New vaults and already-migrated vaults must
    // not pay for them on every open.
    if get_meta(conn, CREATED_AT_BACKFILL_META_KEY)?.is_some() {
        return Ok(());
    }

    ensure_column(
        conn,
        "images",
        "created_at",
        "ALTER TABLE images ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "captions",
        "created_at",
        "ALTER TABLE captions ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
    )?;
    ensure_column(
        conn,
        "categories",
        "created_at",
        "ALTER TABLE categories ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0",
    )?;

    conn.execute(
        "UPDATE images SET created_at = CAST(strftime('%s','now') AS INTEGER) WHERE created_at = 0",
        [],
    )?;
    conn.execute(
        "UPDATE captions SET created_at = CAST(strftime('%s','now') AS INTEGER) WHERE created_at = 0",
        [],
    )?;
    conn.execute(
        "UPDATE categories SET created_at = CAST(strftime('%s','now') AS INTEGER) WHERE created_at = 0",
        [],
    )?;
    set_meta(conn, CREATED_AT_BACKFILL_META_KEY, b"1")?;
    Ok(())
}

fn ensure_column(
    conn: &Connection,
    table_name: &str,
    column_name: &str,
    alter_sql: &str,
) -> Result<(), StoreError> {
    let pragma = format!("PRAGMA table_info({table_name})");
    let mut stmt = conn.prepare(&pragma)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column_name {
            return Ok(());
        }
    }
    conn.execute(alter_sql, [])?;
    Ok(())
}

pub fn set_meta(conn: &Connection, key: &str, value: &[u8]) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO vault_metadata (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
    let result = conn
        .query_row(
            "SELECT value FROM vault_metadata WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(result)
}

pub fn read_u32_meta(conn: &Connection, key: &str) -> Result<u32, StoreError> {
    let bytes = get_meta(conn, key)?.ok_or(StoreError::InvalidMetadata("kdf field missing"))?;
    if bytes.len() != 4 {
        return Err(StoreError::InvalidMetadata("kdf field length"));
    }
    let mut arr = [0_u8; 4];
    arr.copy_from_slice(&bytes);
    Ok(u32::from_le_bytes(arr))
}

pub fn read_fixed_meta<const LEN: usize>(
    conn: &Connection,
    key: &str,
) -> Result<[u8; LEN], StoreError> {
    let bytes = get_meta(conn, key)?.ok_or(StoreError::InvalidMetadata("field missing"))?;
    if bytes.len() != LEN {
        return Err(StoreError::InvalidMetadata("field length"));
    }
    let mut out = [0_u8; LEN];
    out.copy_from_slice(&bytes);
    Ok(out)
}

pub fn read_schema_version(conn: &Connection) -> Result<u32, StoreError> {
    let Some(bytes) = get_meta(conn, "schema_version")? else {
        return Ok(1);
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| StoreError::InvalidMetadata("schema_version utf8"))?;
    text.parse::<u32>()
        .map_err(|_| StoreError::InvalidMetadata("schema_version parse"))
}

pub fn write_current_schema_version(conn: &Connection) -> Result<(), StoreError> {
    set_meta(
        conn,
        "schema_version",
        CURRENT_SCHEMA_VERSION.to_string().as_bytes(),
    )
}

pub fn read_backcompat_target(conn: &Connection) -> Result<Option<u32>, StoreError> {
    let Some(bytes) = get_meta(conn, "backcompat_target")? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| StoreError::InvalidMetadata("backcompat_target utf8"))?;
    if text == "null" {
        return Ok(None);
    }
    text.parse::<u32>()
        .map(Some)
        .map_err(|_| StoreError::InvalidMetadata("backcompat_target parse"))
}

pub fn write_backcompat_target(
    conn: &Connection,
    backcompat_target: Option<u32>,
) -> Result<(), StoreError> {
    let value = backcompat_target
        .map(|target| target.to_string())
        .unwrap_or_else(|| "null".to_string());
    set_meta(conn, "backcompat_target", value.as_bytes())
}
