//! Objects, small metadata blobs, tags and collections.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{OptionalExtension, params};

use crate::codec::{Codec, Encoded};
use crate::container::{Container, Tx};
use crate::error::{Error, Result};

pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// How tag text is compared: trimmed and lowercased.
pub fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    pub id: String,
    pub kind: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewObject<'a> {
    /// Keep an existing id (e.g. carried over); a random UUID otherwise.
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
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        self.conn()
            .prepare_cached("INSERT INTO nvlhd_objects (id, kind, created_at) VALUES (?1, ?2, ?3)")?
            .execute(params![id, spec.kind, spec.created_at])?;
        self.touched.insert(id.clone());
        Ok(id)
    }

    /// Deletes an object, its streams (pages freed on commit), metadata and
    /// links. Returns the ids of the tags it was linked to, so the caller
    /// can drop the ones nothing uses any more; `None` if it did not exist.
    pub fn delete_object(&mut self, id: &str) -> Result<Option<Vec<String>>> {
        if self.c.object(id)?.is_none() {
            return Ok(None);
        }
        let streams = {
            let mut stmt = self
                .conn()
                .prepare_cached("SELECT name FROM nvlhd_streams WHERE object_id = ?1")?;
            stmt.query_map(params![id], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?
        };
        for name in streams {
            self.delete_stream(id, &name)?;
        }
        let tags = self.c.object_tag_ids(id)?;
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_objects WHERE id = ?1")?
            .execute(params![id])?;
        self.forgotten.insert(id.to_owned());
        let mut ids = tags.into_iter().map(|(tag, _)| tag).collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        Ok(Some(ids))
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
        // The plain size rides along so decoding can size its buffer.
        let mut stored = Vec::with_capacity(8 + value.bytes.len());
        stored.extend_from_slice(&value.plain_size.to_le_bytes());
        stored.extend_from_slice(&value.bytes);
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_meta (object_id, name, codec, value) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(object_id, name) DO UPDATE SET
                    codec = excluded.codec, value = excluded.value",
            )?
            .execute(params![object_id, name, value.codec.code(), stored])?;
        Ok(())
    }

    pub fn delete_meta(&mut self, object_id: &str, name: &str) -> Result<bool> {
        Ok(self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_meta WHERE object_id = ?1 AND name = ?2")?
            .execute(params![object_id, name])?
            > 0)
    }

    /// The id of the tag `(namespace, text)`, created if missing.
    pub fn tag(&mut self, namespace: &str, text: &str) -> Result<String> {
        if let Some(id) = self.c.find_tag(namespace, text)? {
            return Ok(id);
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.insert_tag_row(&id, namespace, text, unix_now())?;
        Ok(id)
    }

    /// Inserts a tag with a given id unless `(namespace, text)` exists;
    /// returns the id in use.
    pub fn insert_tag(&mut self, tag: NewTag<'_>) -> Result<String> {
        if let Some(id) = self.c.find_tag(tag.namespace, tag.text)? {
            return Ok(id);
        }
        self.insert_tag_row(tag.id, tag.namespace, tag.text, tag.created_at)?;
        Ok(tag.id.to_owned())
    }

    fn insert_tag_row(
        &mut self,
        id: &str,
        namespace: &str,
        text: &str,
        created_at: i64,
    ) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_tags (id, namespace, text, text_norm, parent_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            )?
            .execute(params![id, namespace, text, normalize(text), created_at])?;
        Ok(())
    }

    /// Links a tag to an object. Linking the same `(object, tag, qualifier)`
    /// again is a no-op, including with `qualifier: None`.
    pub fn link_tag(
        &mut self,
        object_id: &str,
        tag_id: &str,
        qualifier: Option<i64>,
    ) -> Result<()> {
        // Not `INSERT OR IGNORE`: SQLite treats NULLs as distinct in the
        // primary key, so a `None` qualifier would be stored again. `IS`
        // compares NULL as equal.
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_object_tags (object_id, tag_id, qualifier)
                 SELECT ?1, ?2, ?3 WHERE NOT EXISTS (
                     SELECT 1 FROM nvlhd_object_tags
                     WHERE object_id = ?1 AND tag_id = ?2 AND qualifier IS ?3)",
            )?
            .execute(params![object_id, tag_id, qualifier])?;
        self.touched.insert(object_id.to_owned());
        Ok(())
    }

    /// Removes every tag link of an object; returns the tag ids it had.
    pub fn unlink_tags(&mut self, object_id: &str) -> Result<Vec<String>> {
        let mut ids = self
            .c
            .object_tag_ids(object_id)?
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_object_tags WHERE object_id = ?1")?
            .execute(params![object_id])?;
        self.touched.insert(object_id.to_owned());
        Ok(ids)
    }

    /// Deletes a tag that no object links to any more.
    pub fn delete_tag_if_unlinked(&mut self, tag_id: &str) -> Result<bool> {
        Ok(self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_tags WHERE id = ?1
                 AND NOT EXISTS (SELECT 1 FROM nvlhd_object_tags WHERE tag_id = ?1)",
            )?
            .execute(params![tag_id])?
            > 0)
    }

    /// Deletes every tag and link (a full re-index starts from here).
    pub fn clear_tags(&mut self) -> Result<()> {
        self.conn()
            .execute_batch("DELETE FROM nvlhd_object_tags; DELETE FROM nvlhd_tags;")?;
        self.cache_stale = true;
        Ok(())
    }

    pub fn create_collection(&mut self, title: &str) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        self.insert_collection(&id, title, unix_now())?;
        Ok(id)
    }

    pub fn insert_collection(&mut self, id: &str, title: &str, created_at: i64) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_collections (id, title, title_norm, created_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![id, title, normalize(title), created_at])?;
        Ok(())
    }

    pub fn rename_collection(&mut self, id: &str, title: &str) -> Result<bool> {
        let changed = self
            .conn()
            .prepare_cached(
                "UPDATE nvlhd_collections SET title = ?2, title_norm = ?3 WHERE id = ?1",
            )?
            .execute(params![id, title, normalize(title)])?
            > 0;
        self.collections_changed |= changed;
        Ok(changed)
    }

    /// Deletes a collection and its memberships; objects stay.
    pub fn delete_collection(&mut self, id: &str) -> Result<bool> {
        let deleted = self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_collections WHERE id = ?1")?
            .execute(params![id])?
            > 0;
        self.collections_changed |= deleted;
        Ok(deleted)
    }

    /// Adds an object to a collection; both must exist. Returns whether
    /// it was not a member yet.
    pub fn add_to_collection(&mut self, object_id: &str, collection_id: &str) -> Result<bool> {
        let added = self
            .conn()
            .prepare_cached(
                "INSERT OR IGNORE INTO nvlhd_collection_objects (collection_id, object_id)
                 VALUES (?1, ?2)",
            )?
            .execute(params![collection_id, object_id])?
            > 0;
        self.touched.insert(object_id.to_owned());
        Ok(added)
    }

    pub fn remove_from_collection(&mut self, object_id: &str, collection_id: &str) -> Result<bool> {
        let removed = self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_collection_objects WHERE collection_id = ?1 AND object_id = ?2",
            )?
            .execute(params![collection_id, object_id])?
            > 0;
        self.touched.insert(object_id.to_owned());
        Ok(removed)
    }
}

impl Container {
    pub fn object(&self, id: &str) -> Result<Option<ObjectInfo>> {
        Ok(self
            .conn()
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

    pub fn object_count(&self) -> Result<u64> {
        let count: i64 = self
            .conn()
            .prepare_cached("SELECT COUNT(*) FROM nvlhd_objects")?
            .query_row([], |row| row.get(0))?;
        Ok(count as u64)
    }

    /// Every object id, oldest first.
    pub fn object_ids(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT id FROM nvlhd_objects ORDER BY created_at, id")?;
        let ids = stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    pub fn meta_encoded(&self, object_id: &str, name: &str) -> Result<Option<Encoded>> {
        let row: Option<(i64, Vec<u8>)> = self
            .conn()
            .prepare_cached(
                "SELECT codec, value FROM nvlhd_meta WHERE object_id = ?1 AND name = ?2",
            )?
            .query_row(params![object_id, name], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        row.map(|(codec, stored)| {
            if stored.len() < 8 {
                return Err(Error::corrupt("metadata row"));
            }
            let plain_size = u64::from_le_bytes(stored[..8].try_into().unwrap());
            Ok(Encoded::stored(
                stored[8..].to_vec(),
                Codec::from_code(codec)?,
                plain_size,
            ))
        })
        .transpose()
    }

    pub fn meta(&self, object_id: &str, name: &str) -> Result<Option<Vec<u8>>> {
        self.meta_encoded(object_id, name)?
            .map(Encoded::decode)
            .transpose()
    }

    pub fn find_tag(&self, namespace: &str, text: &str) -> Result<Option<String>> {
        Ok(self
            .conn()
            .prepare_cached("SELECT id FROM nvlhd_tags WHERE namespace = ?1 AND text_norm = ?2")?
            .query_row(params![namespace, normalize(text)], |row| row.get(0))
            .optional()?)
    }

    pub fn tag_info(&self, id: &str) -> Result<Option<TagInfo>> {
        Ok(self
            .conn()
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

    /// `(tag id, qualifier)` links of one object.
    pub fn object_tag_ids(&self, object_id: &str) -> Result<Vec<(String, Option<i64>)>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT tag_id, qualifier FROM nvlhd_object_tags WHERE object_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![object_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Every collection with its member count, newest first.
    pub fn collections(&self) -> Result<Vec<CollectionInfo>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT c.id, c.title, c.created_at,
                    (SELECT COUNT(*) FROM nvlhd_collection_objects co WHERE co.collection_id = c.id)
             FROM nvlhd_collections c
             ORDER BY c.created_at DESC, c.rowid DESC",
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

    /// Collection ids an object belongs to.
    pub fn object_collection_ids(&self, object_id: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn().prepare_cached(
            "SELECT collection_id FROM nvlhd_collection_objects WHERE object_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![object_id], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
