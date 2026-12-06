//! Objects, small metadata blobs, tags and collections.

use std::borrow::Cow;

use rusqlite::{Connection, OptionalExtension, params};

use crate::container::tx::Tx;
use crate::error::{Entity, Error, Result};
use crate::format::codec::{Codec, Encoded};
use crate::ids::{CollectionId, CollectionIdBuf, ObjectId, ObjectIdBuf, TagId, TagIdBuf};
use crate::stream::Placement;
use crate::time::{Clock, Timestamp};

/// How tag text is compared: trimmed and lowercased.
#[must_use]
pub fn normalize(text: &str) -> String {
    normalize_cow(text).into_owned()
}

/// [`normalize`] without allocating when `text` is already trimmed
/// lowercase ASCII.
pub(crate) fn normalize_cow(text: &str) -> Cow<'_, str> {
    let trimmed = text.trim();
    if trimmed
        .bytes()
        .all(|b| b.is_ascii() && !b.is_ascii_uppercase())
    {
        Cow::Borrowed(trimmed)
    } else {
        Cow::Owned(trimmed.to_lowercase())
    }
}

/// An object, as [`ReadOps::object`](crate::ReadOps::object) finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct ObjectInfo {
    /// Its id.
    pub id: ObjectIdBuf,
    /// The kind it was created with, e.g. a media type like `"image/png"`.
    pub kind: String,
    /// When it was created, or the time given with
    /// [`NewObject::created_at`].
    pub created_at: Timestamp,
}

/// A new object for [`Tx::create_object`]: its kind, and optionally the id
/// and creation time to give it. A `&str` is an object of that kind.
///
/// ```
/// # use nvlhd::{NewObject, ObjectId, Timestamp};
/// let fresh = NewObject::new("image/png");
/// let carried = NewObject::new("image/png")
///     .id(ObjectId::new("a1"))
///     .created_at(Timestamp::from_unix_secs(1_700_000_000));
/// ```
#[derive(Debug, Clone, Copy)]
#[must_use]
pub struct NewObject<'a> {
    kind: &'a str,
    id: Option<&'a ObjectId>,
    created_at: Option<Timestamp>,
}

impl<'a> NewObject<'a> {
    /// An object of `kind`, with a fresh time-ordered id, created now.
    pub fn new(kind: &'a str) -> Self {
        Self {
            kind,
            id: None,
            created_at: None,
        }
    }

    /// Keep this id (e.g. carried over from another store).
    pub fn id(mut self, id: &'a ObjectId) -> Self {
        self.id = Some(id);
        self
    }

    /// Created at this time (seconds since the Unix epoch) instead of now.
    pub fn created_at(mut self, created_at: impl Into<Timestamp>) -> Self {
        self.created_at = Some(created_at.into());
        self
    }
}

impl<'a> From<&'a str> for NewObject<'a> {
    fn from(kind: &'a str) -> Self {
        Self::new(kind)
    }
}

/// A tag, as [`ReadOps::tag`](crate::ReadOps::tag) and
/// [`ReadOps::find_tag`](crate::ReadOps::find_tag) find it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct TagInfo {
    /// Its id.
    pub id: TagIdBuf,
    /// Its namespace, e.g. `"subject"`.
    pub namespace: String,
    /// Its text as first created, before [`normalize`].
    pub text: String,
    /// When it was created, or the time given with [`NewTag::created_at`].
    pub created_at: Timestamp,
}

/// A tag for [`Tx::ensure_tag`]: `(namespace, text)`, and optionally the id
/// and creation time to give it if it does not exist yet. A
/// `(namespace, text)` pair converts into one.
#[derive(Debug, Clone, Copy)]
#[must_use]
pub struct NewTag<'a> {
    namespace: &'a str,
    text: &'a str,
    id: Option<&'a TagId>,
    created_at: Option<Timestamp>,
}

impl<'a> NewTag<'a> {
    /// The tag `(namespace, text)`, with a fresh id if it is created now.
    pub fn new(namespace: &'a str, text: &'a str) -> Self {
        Self {
            namespace,
            text,
            id: None,
            created_at: None,
        }
    }

    /// The id to create the tag with (e.g. carried over).
    pub fn id(mut self, id: &'a TagId) -> Self {
        self.id = Some(id);
        self
    }

    /// The creation time to create the tag with, instead of now.
    pub fn created_at(mut self, created_at: impl Into<Timestamp>) -> Self {
        self.created_at = Some(created_at.into());
        self
    }
}

impl<'a> From<(&'a str, &'a str)> for NewTag<'a> {
    fn from((namespace, text): (&'a str, &'a str)) -> Self {
        Self::new(namespace, text)
    }
}

/// One tag link of an object: the tag, and the qualifier it was linked
/// with, if any.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TagLink {
    /// The linked tag.
    pub tag: TagIdBuf,
    /// The qualifier from [`Tx::link_tag_qualified`], or `None` for a link
    /// made with [`Tx::link_tag`].
    pub qualifier: Option<i64>,
}

/// A collection, as [`ReadOps::collections`](crate::ReadOps::collections)
/// lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct CollectionInfo {
    /// Its id.
    pub id: CollectionIdBuf,
    /// Its current title.
    pub title: String,
    /// When it was created, or the time given with
    /// [`NewCollection::created_at`].
    pub created_at: Timestamp,
    /// How many objects it holds.
    pub objects: u64,
}

/// A new collection for [`Tx::create_collection`]: its title, and
/// optionally the id and creation time. A `&str` is a collection with that
/// title.
#[derive(Debug, Clone, Copy)]
#[must_use]
pub struct NewCollection<'a> {
    title: &'a str,
    id: Option<&'a CollectionId>,
    created_at: Option<Timestamp>,
}

impl<'a> NewCollection<'a> {
    /// A collection titled `title`, with a fresh id, created now.
    pub fn new(title: &'a str) -> Self {
        Self {
            title,
            id: None,
            created_at: None,
        }
    }

    /// Keep this id (e.g. carried over from another store).
    pub fn id(mut self, id: &'a CollectionId) -> Self {
        self.id = Some(id);
        self
    }

    /// Created at this time instead of now.
    pub fn created_at(mut self, created_at: impl Into<Timestamp>) -> Self {
        self.created_at = Some(created_at.into());
        self
    }
}

impl<'a> From<&'a str> for NewCollection<'a> {
    fn from(title: &'a str) -> Self {
        Self::new(title)
    }
}

impl Tx<'_> {
    // ---- keys ---------------------------------------------------------

    pub(crate) fn object_key(&self, id: &ObjectId) -> Result<Option<i64>> {
        Ok(self
            .conn()
            .prepare_cached("SELECT oid FROM nvlhd_objects WHERE id = ?1")?
            .query_row(params![id], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn require_object(&self, id: &ObjectId) -> Result<i64> {
        self.object_key(id)?.ok_or(Error::NotFound(Entity::Object))
    }

    fn require_tag(&self, id: &TagId) -> Result<i64> {
        self.conn()
            .prepare_cached("SELECT tid FROM nvlhd_tags WHERE id = ?1")?
            .query_row(params![id], |row| row.get(0))
            .optional()?
            .ok_or(Error::NotFound(Entity::Tag))
    }

    fn require_collection(&self, id: &CollectionId) -> Result<i64> {
        self.conn()
            .prepare_cached("SELECT cid FROM nvlhd_collections WHERE id = ?1")?
            .query_row(params![id], |row| row.get(0))
            .optional()?
            .ok_or(Error::NotFound(Entity::Collection))
    }

    /// The object ids `sql` selects (for change tracking).
    fn ids_where(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<ObjectIdBuf>> {
        let mut stmt = self.conn().prepare_cached(sql)?;
        let ids = stmt
            .query_map(params, |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ids)
    }

    /// The `tid`s an object links to.
    fn linked_tids(&self, oid: i64) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn()
            .prepare_cached("SELECT DISTINCT tid FROM nvlhd_object_tags WHERE oid = ?1")?;
        let tids = stmt
            .query_map(params![oid], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(tids)
    }

    // ---- objects ------------------------------------------------------

    /// Creates an object and returns its id.
    ///
    /// # Errors
    ///
    /// [`Error::AlreadyExists`]`(`[`Entity::Object`]`)` if an id given with
    /// [`NewObject::id`] is taken; index errors.
    pub fn create_object<'a>(&mut self, object: impl Into<NewObject<'a>>) -> Result<ObjectIdBuf> {
        let object = object.into();
        let id = object
            .id
            .map_or_else(|| ObjectIdBuf::new(self.c.ids.new_id(Entity::Object)), ObjectId::to_owned);
        self.conn()
            .prepare_cached("INSERT INTO nvlhd_objects (id, kind, created_at) VALUES (?1, ?2, ?3)")?
            .execute(params![
                id,
                object.kind,
                object.created_at.unwrap_or_else(|| self.c.clock.now())
            ])
            .map_err(|e| exists_as(e, Entity::Object))?;
        if let Some(changes) = self.changes() {
            changes.created(&id);
        }
        Ok(id)
    }

    /// Deletes an object with its streams (their pages are freed on
    /// commit), metadata and links. Returns whether it existed. Tags it
    /// leaves unlinked stay until [`Self::delete_orphaned_tags`].
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn delete_object(&mut self, id: &ObjectId) -> Result<bool> {
        let Some(oid) = self.object_key(id)? else {
            return Ok(false);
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
        let tids = self.linked_tids(oid)?;
        self.unlinked_tags.extend(tids);
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_objects WHERE oid = ?1")?
            .execute(params![oid])?;
        self.touched(id);
        if let Some(changes) = self.changes() {
            changes.deleted(id);
        }
        Ok(true)
    }

    // ---- metadata -----------------------------------------------------

    /// Stores a small named blob of an object in the index itself, encoded
    /// with `codec`.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`]`(`[`Entity::Object`]`)` if the object does not
    /// exist; [`Error::Compression`] if `codec` fails; [`Error::Invalid`]
    /// for a [`Codec::Custom`] not registered with
    /// [`Options::codec`](crate::Options::codec); index errors.
    pub fn put_meta(
        &mut self,
        object: &ObjectId,
        name: &str,
        plain: &[u8],
        codec: Codec,
    ) -> Result<()> {
        let encoded = match self.c.core.codecs.for_write(codec)? {
            Some(custom) => Encoded::encode_with(plain, &**custom)?,
            None => Encoded::encode(plain, codec)?,
        };
        self.put_meta_encoded(object, name, &encoded)
    }

    /// Stores already-encoded metadata.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`]`(`[`Entity::Object`]`)` if the object does not
    /// exist; [`Error::Invalid`] if it is in a [`Codec::Custom`] not
    /// registered with [`Options::codec`](crate::Options::codec); index
    /// errors.
    pub fn put_meta_encoded(
        &mut self,
        object: &ObjectId,
        name: &str,
        value: &Encoded,
    ) -> Result<()> {
        self.c.core.codecs.for_write(value.codec())?;
        let oid = self.require_object(object)?;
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
                value.codec().to_sql(),
                value.plain_size() as i64,
                value.as_bytes()
            ])?;
        if let Some(changes) = self.changes() {
            changes.meta(object);
        }
        Ok(())
    }

    /// Removes a metadata blob; returns whether it existed.
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn delete_meta(&mut self, object: &ObjectId, name: &str) -> Result<bool> {
        let deleted = self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_meta
                 WHERE oid = (SELECT oid FROM nvlhd_objects WHERE id = ?1) AND name = ?2",
            )?
            .execute(params![object, name])?
            > 0;
        if deleted && let Some(changes) = self.changes() {
            changes.meta(object);
        }
        Ok(deleted)
    }

    // ---- tags ---------------------------------------------------------

    /// The id of the tag `(namespace, text)`, creating it if it does not
    /// exist. Text compares trimmed and lowercased; a new tag keeps `text`
    /// as given.
    ///
    /// # Errors
    ///
    /// [`Error::AlreadyExists`]`(`[`Entity::Tag`]`)` if the tag is new and
    /// an id given with [`NewTag::id`] is taken; index errors.
    ///
    /// ```no_run
    /// # fn f(tx: &mut nvlhd::Tx<'_>) -> nvlhd::Result<()> {
    /// let tag = tx.ensure_tag(("subject", "Landscape"))?;
    /// # Ok(()) }
    /// ```
    pub fn ensure_tag<'a>(&mut self, tag: impl Into<NewTag<'a>>) -> Result<TagIdBuf> {
        let tag = tag.into();
        let norm = normalize_cow(tag.text);
        if let Some(id) = find_tag_norm_on(self.conn(), tag.namespace, &norm)? {
            return Ok(id);
        }
        let id = tag
            .id
            .map_or_else(|| TagIdBuf::new(self.c.ids.new_id(Entity::Tag)), TagId::to_owned);
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_tags (id, namespace, text, text_norm, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                id,
                tag.namespace,
                tag.text,
                norm,
                tag.created_at.unwrap_or_else(|| self.c.clock.now())
            ])
            .map_err(|e| exists_as(e, Entity::Tag))?;
        if let Some(changes) = self.changes() {
            changes.tags = true;
        }
        Ok(id)
    }

    /// Links a tag to an object; both must exist. Returns whether the link
    /// is new.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] with [`Entity::Object`] or [`Entity::Tag`] if
    /// either is missing; index errors.
    pub fn link_tag(&mut self, object: &ObjectId, tag: &TagId) -> Result<bool> {
        self.insert_link(object, tag, None)
    }

    /// Links a tag to an object with a qualifier (e.g. a weight or a
    /// position). The same tag can link with several qualifiers.
    ///
    /// # Errors
    ///
    /// As for [`Self::link_tag`].
    pub fn link_tag_qualified(
        &mut self,
        object: &ObjectId,
        tag: &TagId,
        qualifier: i64,
    ) -> Result<bool> {
        self.insert_link(object, tag, Some(qualifier))
    }

    fn insert_link(
        &mut self,
        object: &ObjectId,
        tag: &TagId,
        qualifier: Option<i64>,
    ) -> Result<bool> {
        let oid = self.require_object(object)?;
        let tid = self.require_tag(tag)?;
        let added = self
            .conn()
            .prepare_cached(
                "INSERT OR IGNORE INTO nvlhd_object_tags (oid, tid, has_qualifier, qualifier)
                 VALUES (?1, ?2, ?3, ?4)",
            )?
            .execute(params![
                oid,
                tid,
                i64::from(qualifier.is_some()),
                qualifier.unwrap_or(0)
            ])?
            > 0;
        if added {
            self.touched(object);
        }
        Ok(added)
    }

    /// Removes every link between an object and a tag (with any
    /// qualifier); returns how many there were (0 if either is missing).
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn unlink_tag(&mut self, object: &ObjectId, tag: &TagId) -> Result<usize> {
        let Some(oid) = self.object_key(object)? else {
            return Ok(0);
        };
        let tid = match self.require_tag(tag) {
            Ok(tid) => tid,
            Err(Error::NotFound(_)) => return Ok(0),
            Err(error) => return Err(error),
        };
        let removed = self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_object_tags WHERE oid = ?1 AND tid = ?2")?
            .execute(params![oid, tid])?;
        if removed > 0 {
            self.unlinked_tags.push(tid);
            self.touched(object);
        }
        Ok(removed)
    }

    /// Removes every tag link of an object; returns how many there were.
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn unlink_tags(&mut self, object: &ObjectId) -> Result<usize> {
        let Some(oid) = self.object_key(object)? else {
            return Ok(0);
        };
        let tids = self.linked_tids(oid)?;
        let removed = self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_object_tags WHERE oid = ?1")?
            .execute(params![oid])?;
        if removed > 0 {
            self.unlinked_tags.extend(tids);
            self.touched(object);
        }
        Ok(removed)
    }

    /// Deletes the tags that lost links in this transaction and now have
    /// none; returns how many.
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn delete_orphaned_tags(&mut self) -> Result<usize> {
        let mut tids = std::mem::take(&mut self.unlinked_tags);
        tids.sort_unstable();
        tids.dedup();
        let mut stmt = self.conn().prepare_cached(
            "DELETE FROM nvlhd_tags AS t WHERE t.tid = ?1
             AND NOT EXISTS (SELECT 1 FROM nvlhd_object_tags ot WHERE ot.tid = t.tid)",
        )?;
        let mut deleted = 0;
        for tid in tids {
            deleted += stmt.execute(params![tid])?;
        }
        if deleted > 0
            && let Some(changes) = self.changes()
        {
            changes.tags = true;
        }
        Ok(deleted)
    }

    /// Deletes every tag and link (a full re-index starts from here).
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn clear_tags(&mut self) -> Result<()> {
        if self.changes().is_some() {
            let linked = self.ids_where(
                "SELECT DISTINCT o.id FROM nvlhd_object_tags ot
                 JOIN nvlhd_objects o ON o.oid = ot.oid",
                params![],
            )?;
            if let Some(changes) = self.changes() {
                changes.tags = true;
                for id in &linked {
                    changes.links(id);
                }
            }
        }
        self.conn()
            .execute_batch("DELETE FROM nvlhd_object_tags; DELETE FROM nvlhd_tags;")?;
        self.unlinked_tags.clear();
        self.reload_cache();
        Ok(())
    }

    // ---- collections --------------------------------------------------

    /// Creates a collection and returns its id.
    ///
    /// # Errors
    ///
    /// [`Error::AlreadyExists`]`(`[`Entity::Collection`]`)` if an id given
    /// with [`NewCollection::id`] is taken; index errors.
    pub fn create_collection<'a>(
        &mut self,
        collection: impl Into<NewCollection<'a>>,
    ) -> Result<CollectionIdBuf> {
        let collection = collection.into();
        let id = collection
            .id
            .map_or_else(|| CollectionIdBuf::new(self.c.ids.new_id(Entity::Collection)), CollectionId::to_owned);
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_collections (id, title, created_at) VALUES (?1, ?2, ?3)",
            )?
            .execute(params![
                id,
                collection.title,
                collection.created_at.unwrap_or_else(|| self.c.clock.now())
            ])
            .map_err(|e| exists_as(e, Entity::Collection))?;
        if let Some(changes) = self.changes() {
            changes.collections = true;
        }
        Ok(id)
    }

    /// Renames a collection, which must exist
    /// ([`Error::NotFound`]`(`[`Entity::Collection`]`)`).
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`]`(`[`Entity::Collection`]`)` if it does not
    /// exist; index errors.
    pub fn rename_collection(&mut self, id: &CollectionId, title: &str) -> Result<()> {
        let changed = self
            .conn()
            .prepare_cached("UPDATE nvlhd_collections SET title = ?2 WHERE id = ?1")?
            .execute(params![id, title])?
            > 0;
        if !changed {
            return Err(Error::NotFound(Entity::Collection));
        }
        if let Some(changes) = self.changes() {
            changes.collections = true;
        }
        self.reload_cache();
        Ok(())
    }

    /// Deletes a collection and its memberships; its objects stay. Returns
    /// whether it existed.
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn delete_collection(&mut self, id: &CollectionId) -> Result<bool> {
        let members = if self.changes().is_some() {
            self.ids_where(
                "SELECT o.id FROM nvlhd_collections c
                 JOIN nvlhd_collection_objects co ON co.cid = c.cid
                 JOIN nvlhd_objects o ON o.oid = co.oid
                 WHERE c.id = ?1",
                params![id],
            )?
        } else {
            Vec::new()
        };
        let deleted = self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_collections WHERE id = ?1")?
            .execute(params![id])?
            > 0;
        if deleted {
            if let Some(changes) = self.changes() {
                changes.collections = true;
                for member in &members {
                    changes.links(member);
                }
            }
            self.reload_cache();
        }
        Ok(deleted)
    }

    /// Adds an object to a collection; both must exist. Returns whether it
    /// was not a member yet.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] with [`Entity::Object`] or [`Entity::Collection`]
    /// if either is missing; index errors.
    pub fn add_to_collection(
        &mut self,
        object: &ObjectId,
        collection: &CollectionId,
    ) -> Result<bool> {
        let oid = self.require_object(object)?;
        let cid = self.require_collection(collection)?;
        let added = self
            .conn()
            .prepare_cached(
                "INSERT OR IGNORE INTO nvlhd_collection_objects (cid, oid) VALUES (?1, ?2)",
            )?
            .execute(params![cid, oid])?
            > 0;
        if added {
            self.touched(object);
        }
        Ok(added)
    }

    /// Removes an object from a collection; returns whether it was a member.
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn remove_from_collection(
        &mut self,
        object: &ObjectId,
        collection: &CollectionId,
    ) -> Result<bool> {
        let removed = self
            .conn()
            .prepare_cached(
                "DELETE FROM nvlhd_collection_objects
                 WHERE cid = (SELECT cid FROM nvlhd_collections WHERE id = ?1)
                   AND oid = (SELECT oid FROM nvlhd_objects WHERE id = ?2)",
            )?
            .execute(params![collection, object])?
            > 0;
        if removed {
            self.touched(object);
        }
        Ok(removed)
    }
}

// ---- reads, shared by every handle -----------------------------------

/// A unique-constraint failure inserting `entity` means its id is taken.
fn exists_as(error: rusqlite::Error, entity: Entity) -> Error {
    if error.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) {
        Error::AlreadyExists(entity)
    } else {
        error.into()
    }
}

pub(crate) fn object_on(conn: &Connection, id: &ObjectId) -> Result<Option<ObjectInfo>> {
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

pub(crate) fn meta_encoded_on(
    conn: &Connection,
    object: &ObjectId,
    name: &str,
) -> Result<Option<Encoded>> {
    let row: Option<(String, i64, Vec<u8>)> = conn
        .prepare_cached(
            "SELECT m.codec, m.plain_size, m.value
             FROM nvlhd_objects o JOIN nvlhd_meta m ON m.oid = o.oid
             WHERE o.id = ?1 AND m.name = ?2",
        )?
        .query_row(params![object, name], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    row.map(|(codec, plain_size, value)| {
        Encoded::from_parts(Codec::from_sql(&codec)?, value, plain_size as u64, None)
    })
    .transpose()
}

pub(crate) fn find_tag_norm_on(
    conn: &Connection,
    namespace: &str,
    text_norm: &str,
) -> Result<Option<TagIdBuf>> {
    Ok(conn
        .prepare_cached("SELECT id FROM nvlhd_tags WHERE namespace = ?1 AND text_norm = ?2")?
        .query_row(params![namespace, text_norm], |row| row.get(0))
        .optional()?)
}

pub(crate) fn find_tag_info_on(
    conn: &Connection,
    namespace: &str,
    text_norm: &str,
) -> Result<Option<TagInfo>> {
    Ok(conn
        .prepare_cached(
            "SELECT id, namespace, text, created_at FROM nvlhd_tags
             WHERE namespace = ?1 AND text_norm = ?2",
        )?
        .query_row(params![namespace, text_norm], |row| {
            Ok(TagInfo {
                id: row.get(0)?,
                namespace: row.get(1)?,
                text: row.get(2)?,
                created_at: row.get(3)?,
            })
        })
        .optional()?)
}

pub(crate) fn tag_on(conn: &Connection, id: &TagId) -> Result<Option<TagInfo>> {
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

pub(crate) fn tag_links_on(conn: &Connection, object: &ObjectId) -> Result<Vec<TagLink>> {
    let mut stmt = conn.prepare_cached(
        "SELECT t.id, CASE WHEN ot.has_qualifier = 1 THEN ot.qualifier ELSE NULL END
         FROM nvlhd_objects o
         JOIN nvlhd_object_tags ot ON ot.oid = o.oid
         JOIN nvlhd_tags t ON t.tid = ot.tid
         WHERE o.id = ?1",
    )?;
    let rows = stmt
        .query_map(params![object], |row| {
            Ok(TagLink {
                tag: row.get(0)?,
                qualifier: row.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn collections_on(conn: &Connection) -> Result<Vec<CollectionInfo>> {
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
                objects: row.get::<_, i64>(3)?.max(0) as u64,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn collection_ids_on(
    conn: &Connection,
    object: &ObjectId,
) -> Result<Vec<CollectionIdBuf>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.id
         FROM nvlhd_objects o
         JOIN nvlhd_collection_objects co ON co.oid = o.oid
         JOIN nvlhd_collections c ON c.cid = co.cid
         WHERE o.id = ?1",
    )?;
    let rows = stmt
        .query_map(params![object], |row| row.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(crate) fn app_setting_on(conn: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    Ok(conn
        .prepare_cached("SELECT value FROM nvlhd_app_settings WHERE key = ?1")?
        .query_row(params![key], |row| row.get(0))
        .optional()?)
}
