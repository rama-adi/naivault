//! Objects, small metadata blobs, tags and collections.

use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{OptionalExtension, params};

use crate::codec::{Codec, Encoded};
use crate::container::{Container, Tx};
use crate::error::{Error, Result};
use crate::stream::Placement;

/// Tables with a unique text `id` mapped to an integer primary key.
#[derive(Clone, Copy)]
pub(crate) enum KeyTable {
    Object,
    Tag,
    Collection,
}

impl KeyTable {
    fn sql(self) -> &'static str {
        match self {
            Self::Object => "SELECT oid FROM nvlhd_objects WHERE id = ?1",
            Self::Tag => "SELECT tid FROM nvlhd_tags WHERE id = ?1",
            Self::Collection => "SELECT cid FROM nvlhd_collections WHERE id = ?1",
        }
    }

    fn what(self) -> &'static str {
        match self {
            Self::Object => "object",
            Self::Tag => "tag",
            Self::Collection => "collection",
        }
    }
}

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// How tag text is compared: trimmed and lowercased.
pub fn normalize(text: &str) -> String {
    normalize_cow(text).into_owned()
}

/// Zero-allocation fast path when `text` is already trimmed lowercase ASCII.
pub(crate) fn normalize_cow(text: &str) -> Cow<'_, str> {
    let trimmed = text.trim();
    if trimmed.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(trimmed)
    } else {
        Cow::Owned(trimmed.to_lowercase())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    pub id: String,
    pub kind: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewObject<'a> {
    /// Keep an existing id (e.g. carried over); otherwise a time-ordered
    /// UUID v7, so new ids append to the index instead of landing at random.
    pub id: Option<&'a str>,
    pub kind: &'a str,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagInfo {
    pub id: String,
    pub namespace: String,
    pub text: String,
    pub created_at: i64,
}

/// A tag with a known id and creation time, e.g. carried over.
#[derive(Debug, Clone)]
pub struct NewTag<'a> {
    pub id: &'a str,
    pub namespace: &'a str,
    pub text: &'a str,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionInfo {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub object_count: u64,
}

impl Tx<'_> {
    pub fn create_object(&mut self, spec: NewObject<'_>) -> Result<String> {
        let id = spec
            .id
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        self.conn()
            .prepare_cached("INSERT INTO nvlhd_objects (id, kind, created_at) VALUES (?1, ?2, ?3)")?
            .execute(params![id, spec.kind, spec.created_at])?;
        Ok(id)
    }

    /// Deletes an object, its streams (pages freed on commit), metadata and
    /// links. Returns the ids of the tags it was linked to, so the caller
    /// can drop the ones nothing uses any more; `None` if it did not exist.
    pub fn delete_object(&mut self, id: &str) -> Result<Option<Vec<String>>> {
        let Some(oid) = self.c.object_key(id)? else {
            return Ok(None);
        };
        let extents = {
            let mut stmt = self.conn().prepare_cached(
                "SELECT s.placement, e.start_page, e.page_count
                 FROM nvlhd_streams s JOIN nvlhd_extents e ON e.sid = s.sid
                 WHERE s.oid = ?1",
            )?;
            stmt.query_map(params![oid], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        for (placement, start, count) in extents {
            self.free_stream_pages(Placement::from_code(placement)?, start as u64, count as u64);
        }
        let tags = self.c.linked_tag_ids(oid)?;
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_objects WHERE oid = ?1")?
            .execute(params![oid])?;
        self.touched(id);
        Ok(Some(tags))
    }

    /// Stores a small named blob in the index itself, encoding it.
    pub fn put_meta(
        &mut self,
        object_id: &str,
        name: &str,
        plain: &[u8],
        codec: Codec,
    ) -> Result<()> {
        self.put_meta_encoded(object_id, name, &Encoded::encode(plain, codec)?)
    }

    pub fn put_meta_encoded(&mut self, object_id: &str, name: &str, value: &Encoded) -> Result<()> {
        let oid = self.c.require_object(object_id)?;
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_meta (oid, name, codec, plain_size, value)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(oid, name) DO UPDATE SET
                    codec = excluded.codec,
                    plain_size = excluded.plain_size,
                    value = excluded.value",
            )?
            .execute(params![
                oid,
                name,
                value.codec().code(),
                value.plain_size() as i64,
                value.bytes()
            ])?;
        Ok(())
    }

    pub fn delete_meta(&mut self, object_id: &str, name: &str) -> Result<bool> {
        Ok(self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_meta
                 WHERE oid = (SELECT oid FROM nvlhd_objects WHERE id = ?1) AND name = ?2",
            )?
            .execute(params![object_id, name])?
            > 0)
    }

    /// The id of the tag `(namespace, text)`, created if missing.
    pub fn tag(&mut self, namespace: &str, text: &str) -> Result<String> {
        let norm = normalize_cow(text);
        if let Some(id) = self.c.find_tag_norm(namespace, &norm)? {
            return Ok(id);
        }
        let id = uuid::Uuid::now_v7().to_string();
        self.insert_tag_row(&id, namespace, text, &norm, unix_now())?;
        Ok(id)
    }

    /// Inserts a tag with a given id unless `(namespace, text)` exists;
    /// returns the id in use.
    pub fn insert_tag(&mut self, tag: NewTag<'_>) -> Result<String> {
        let norm = normalize_cow(tag.text);
        if let Some(id) = self.c.find_tag_norm(tag.namespace, &norm)? {
            return Ok(id);
        }
        self.insert_tag_row(tag.id, tag.namespace, tag.text, &norm, tag.created_at)?;
        Ok(tag.id.to_owned())
    }

    fn insert_tag_row(
        &mut self,
        id: &str,
        namespace: &str,
        text: &str,
        text_norm: &str,
        created_at: i64,
    ) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_tags (id, namespace, text, text_norm, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![id, namespace, text, text_norm, created_at])?;
        Ok(())
    }

    /// Links a tag to an object; both must exist. Linking the same
    /// `(object, tag, qualifier)` again is a no-op, including with
    /// `qualifier: None`.
    pub fn link_tag(
        &mut self,
        object_id: &str,
        tag_id: &str,
        qualifier: Option<i64>,
    ) -> Result<()> {
        let oid = self.c.require_object(object_id)?;
        let tid = self.c.require_key(KeyTable::Tag, tag_id)?;
        let (has_qualifier, qualifier) = match qualifier {
            Some(q) => (1_i64, q),
            None => (0_i64, 0_i64),
        };
        let added = self
            .conn()
            .prepare_cached(
                "INSERT OR IGNORE INTO nvlhd_object_tags (oid, tid, has_qualifier, qualifier)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![oid, tid, has_qualifier, qualifier])?;
        if added > 0 {
            self.touched(object_id);
        }
        Ok(())
    }

    /// Removes every tag link of an object; returns the tag ids it had.
    pub fn unlink_tags(&mut self, object_id: &str) -> Result<Vec<String>> {
        let Some(oid) = self.c.object_key(object_id)? else {
            return Ok(Vec::new());
        };
        let ids = self.c.linked_tag_ids(oid)?;
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_object_tags WHERE oid = ?1")?
            .execute(params![oid])?;
        self.touched(object_id);
        Ok(ids)
    }

    /// Deletes a tag that no object links to any more.
    pub fn delete_tag_if_unlinked(&mut self, tag_id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_tags AS t WHERE t.id = ?1
                 AND NOT EXISTS (SELECT 1 FROM nvlhd_object_tags ot WHERE ot.tid = t.tid)",
            )?
            .execute(params![tag_id])?
            > 0)
    }

    /// Deletes every tag and link (a full re-index starts from here).
    pub fn clear_tags(&mut self) -> Result<()> {
        self.conn()
            .execute_batch("DELETE FROM nvlhd_object_tags; DELETE FROM nvlhd_tags;")?;
        self.cache_patch.reload();
        Ok(())
    }

    pub fn create_collection(&mut self, title: &str) -> Result<String> {
        let id = uuid::Uuid::now_v7().to_string();
        self.insert_collection(&id, title, unix_now())?;
        Ok(id)
    }

    pub fn insert_collection(&mut self, id: &str, title: &str, created_at: i64) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_collections (id, title, created_at) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![id, title, created_at])?;
        Ok(())
    }

    pub fn rename_collection(&mut self, id: &str, title: &str) -> Result<bool> {
        let changed = self
            .conn()
            .prepare_cached("UPDATE nvlhd_collections SET title = ?2 WHERE id = ?1")?
            .execute(params![id, title])?
            > 0;
        if changed {
            self.cache_patch.reload();
        }
        Ok(changed)
    }

    /// Deletes a collection and its memberships; objects stay.
    pub fn delete_collection(&mut self, id: &str) -> Result<bool> {
        let deleted = self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_collections WHERE id = ?1")?
            .execute(params![id])?
            > 0;
        if deleted {
            self.cache_patch.reload();
        }
        Ok(deleted)
    }

    /// Adds an object to a collection; both must exist. Returns whether
    /// it was not a member yet.
    pub fn add_to_collection(&mut self, object_id: &str, collection_id: &str) -> Result<bool> {
        let oid = self.c.require_object(object_id)?;
        let cid = self.c.require_key(KeyTable::Collection, collection_id)?;
        let added = self
            .conn()
            .prepare_cached(
                "INSERT OR IGNORE INTO nvlhd_collection_objects (cid, oid) VALUES (?1, ?2)",
            )?
            .execute(params![cid, oid])?
            > 0;
        if added {
            self.touched(object_id);
        }
        Ok(added)
    }

    pub fn remove_from_collection(&mut self, object_id: &str, collection_id: &str) -> Result<bool> {
        let removed = self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_collection_objects
                 WHERE cid = (SELECT cid FROM nvlhd_collections WHERE id = ?1)
                   AND oid = (SELECT oid FROM nvlhd_objects WHERE id = ?2)",
            )?
            .execute(params![collection_id, object_id])?
            > 0;
        if removed {
            self.touched(object_id);
        }
        Ok(removed)
    }
}

impl Container {
    /// The integer key of the row whose text `id` is `id`.
    fn key(&self, table: KeyTable, id: &str) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .prepare_cached(table.sql())?
            .query_row(params![id], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn require_key(&self, table: KeyTable, id: &str) -> Result<i64> {
        self.key(table, id)?.ok_or(Error::NotFound(table.what()))
    }

    pub(crate) fn object_key(&self, id: &str) -> Result<Option<i64>> {
        self.key(KeyTable::Object, id)
    }

    pub(crate) fn require_object(&self, id: &str) -> Result<i64> {
        self.require_key(KeyTable::Object, id)
    }

    /// Distinct ids of the tags an object links to, sorted.
    fn linked_tag_ids(&self, oid: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT DISTINCT t.id FROM nvlhd_object_tags ot JOIN nvlhd_tags t ON t.tid = ot.tid
             WHERE ot.oid = ?1 ORDER BY t.id",
        )?;
        let ids = stmt
            .query_map(params![oid], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    pub fn object(&self, id: &str) -> Result<Option<ObjectInfo>> {
        object_on(self.conn(), id)
    }

    pub fn object_count(&self) -> Result<u64> {
        object_count_on(self.conn())
    }

    /// Every object id, oldest first.
    pub fn object_ids(&self) -> Result<Vec<String>> {
        object_ids_on(self.conn())
    }

    pub fn meta_encoded(&self, object_id: &str, name: &str) -> Result<Option<Encoded>> {
        meta_encoded_on(self.conn(), object_id, name)
    }

    pub fn meta(&self, object_id: &str, name: &str) -> Result<Option<Vec<u8>>> {
        self.meta_encoded(object_id, name)?
            .map(Encoded::decode)
            .transpose()
    }

    fn find_tag_norm(&self, namespace: &str, text_norm: &str) -> Result<Option<String>> {
        find_tag_norm_on(self.conn(), namespace, text_norm)
    }

    pub fn find_tag(&self, namespace: &str, text: &str) -> Result<Option<String>> {
        let norm = normalize_cow(text);
        self.find_tag_norm(namespace, &norm)
    }

    pub fn tag_info(&self, id: &str) -> Result<Option<TagInfo>> {
        tag_info_on(self.conn(), id)
    }

    /// `(tag id, qualifier)` links of one object.
    pub fn object_tag_ids(&self, object_id: &str) -> Result<Vec<(String, Option<i64>)>> {
        object_tag_ids_on(self.conn(), object_id)
    }

    /// Every collection with its member count, newest first.
    pub fn collections(&self) -> Result<Vec<CollectionInfo>> {
        collections_on(self.conn())
    }

    /// Collection ids an object belongs to.
    pub fn object_collection_ids(&self, object_id: &str) -> Result<Vec<String>> {
        object_collection_ids_on(self.conn(), object_id)
    }
}

pub(crate) fn object_on(conn: &rusqlite::Connection, id: &str) -> Result<Option<ObjectInfo>> {
    Ok(conn
        .prepare_cached("SELECT id, kind, created_at FROM nvlhd_objects WHERE id = ?1")?
        .query_row(params![id], |row| {
            Ok(ObjectInfo {
                id: row.get(0)?,
                kind: row.get(1)?,
                created_at: row.get(2)?,
            })
        })
        .optional()?)
}

pub(crate) fn object_count_on(conn: &rusqlite::Connection) -> Result<u64> {
    let count: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM nvlhd_objects")?
        .query_row([], |row| row.get(0))?;
    Ok(count as u64)
}

pub(crate) fn object_ids_on(conn: &rusqlite::Connection) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare_cached("SELECT id FROM nvlhd_objects ORDER BY created_at, id")?;
    let ids = stmt
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ids)
}

pub(crate) fn meta_encoded_on(
    conn: &rusqlite::Connection,
    object_id: &str,
    name: &str,
) -> Result<Option<Encoded>> {
    let row: Option<(i64, i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT m.codec, m.plain_size, m.value
             FROM nvlhd_objects o JOIN nvlhd_meta m ON m.oid = o.oid
             WHERE o.id = ?1 AND m.name = ?2",
        )?
        .query_row(params![object_id, name], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    row.map(|(codec, plain_size, value)| {
        Encoded::stored(value, Codec::from_code(codec)?, plain_size as u64)
    })
    .transpose()
}

pub(crate) fn find_tag_norm_on(
    conn: &rusqlite::Connection,
    namespace: &str,
    text_norm: &str,
) -> Result<Option<String>> {
    Ok(conn
        .prepare_cached("SELECT id FROM nvlhd_tags WHERE namespace = ?1 AND text_norm = ?2")?
        .query_row(params![namespace, text_norm], |row| row.get(0))
        .optional()?)
}

pub(crate) fn tag_info_on(conn: &rusqlite::Connection, id: &str) -> Result<Option<TagInfo>> {
    Ok(conn
        .prepare_cached("SELECT id, namespace, text, created_at FROM nvlhd_tags WHERE id = ?1")?
        .query_row(params![id], |row| {
            Ok(TagInfo {
                id: row.get(0)?,
                namespace: row.get(1)?,
                text: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .optional()?)
}

pub(crate) fn object_tag_ids_on(
    conn: &rusqlite::Connection,
    object_id: &str,
) -> Result<Vec<(String, Option<i64>)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.id, CASE WHEN ot.has_qualifier = 1 THEN ot.qualifier ELSE NULL END
         FROM nvlhd_objects o
         JOIN nvlhd_object_tags ot ON ot.oid = o.oid
         JOIN nvlhd_tags t ON t.tid = ot.tid
         WHERE o.id = ?1",
    )?;
    let rows = stmt
        .query_map(params![object_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn collections_on(conn: &rusqlite::Connection) -> Result<Vec<CollectionInfo>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.id, c.title, c.created_at,
                (SELECT COUNT(*) FROM nvlhd_collection_objects co WHERE co.cid = c.cid)
         FROM nvlhd_collections c
         ORDER BY c.created_at DESC, c.cid DESC",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok(CollectionInfo {
                id: row.get(0)?,
                title: row.get(1)?,
                created_at: row.get(2)?,
                object_count: row.get::<_, i64>(3)? as u64,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn object_collection_ids_on(
    conn: &rusqlite::Connection,
    object_id: &str,
) -> Result<Vec<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.id
         FROM nvlhd_objects o
         JOIN nvlhd_collection_objects co ON co.oid = o.oid
         JOIN nvlhd_collections c ON c.cid = co.cid
         WHERE o.id = ?1",
    )?;
    let rows = stmt
        .query_map(params![object_id], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}
