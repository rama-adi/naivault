//! [`ReadOps`]: every read, the same on a [`Container`], a [`Reader`] and a
//! [`Tx`] (which sees its own writes).

use std::cell::{Ref, RefCell};
use std::ops::Deref;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::types::Value;
use rusqlite::{Connection, Params, Row, params_from_iter};
use zeroize::Zeroizing;

use crate::check::{Check, CheckDepth, CheckReport};
use crate::codec::{Codec, Encoded};
use crate::container::{Container, ContainerStats, Reader, header_of, schema_version_on, stats_on};
use crate::error::{Error, Result};
use crate::ids::{CollectionIdBuf, ObjectId, ObjectIdBuf, TagId, TagIdBuf};
use crate::model::{self, CollectionInfo, ObjectInfo, TagInfo, TagLink, normalize_cow};
use crate::options::Header;
use crate::page_crypto::KEY_LEN;
use crate::pages::Core;
use crate::query::{Query, ReadCache};
use crate::raw_sql::RawQuery;
use crate::reader::StreamReader;
use crate::stream::{self, StreamInfo};
use crate::tx::Tx;

mod sealed {
    use super::*;

    /// What a read needs: the connection to read the index through, and the
    /// page layer.
    #[derive(Clone, Copy)]
    pub struct Parts<'a> {
        pub(crate) conn: &'a Connection,
        pub(crate) core: &'a Arc<Core>,
    }

    /// Implemented by the crate's handles only.
    pub trait Source {
        fn parts(&self) -> Parts<'_>;

        /// The handle's read cache, loaded or brought up to date first.
        fn cache_guard(&self) -> Result<CacheGuard<'_>>;
    }
}

pub(crate) use sealed::{Parts, Source};

/// The read cache of a handle, borrowed: see [`ReadOps::cache`].
pub struct CacheGuard<'a>(Ref<'a, ReadCache>);

impl Deref for CacheGuard<'_> {
    type Target = ReadCache;

    fn deref(&self) -> &ReadCache {
        &self.0
    }
}

fn cache_busy() -> Error {
    Error::Invalid("the read cache is borrowed")
}

/// The container's cache, loaded on first use.
fn container_cache<'a>(
    cell: &'a RefCell<Option<ReadCache>>,
    conn: &Connection,
) -> Result<CacheGuard<'a>> {
    let loaded = cell.try_borrow().map_err(|_| cache_busy())?.is_some();
    if !loaded {
        let cache = ReadCache::load(conn)?;
        *cell.try_borrow_mut().map_err(|_| cache_busy())? = Some(cache);
    }
    Ref::filter_map(cell.try_borrow().map_err(|_| cache_busy())?, Option::as_ref)
        .map(CacheGuard)
        .map_err(|_| cache_busy())
}

impl Source for Container {
    fn parts(&self) -> Parts<'_> {
        Parts {
            conn: self.conn(),
            core: &self.core,
        }
    }

    fn cache_guard(&self) -> Result<CacheGuard<'_>> {
        container_cache(&self.cache, self.conn())
    }
}

impl Source for Reader {
    fn parts(&self) -> Parts<'_> {
        Parts {
            conn: self.conn(),
            core: &self.core,
        }
    }

    /// Reloaded when a commit changed links since it was loaded; kept as it
    /// is while an earlier guard is still out.
    fn cache_guard(&self) -> Result<CacheGuard<'_>> {
        let generation = self.core.links_generation.load(Ordering::Acquire);
        let fresh = self
            .cache
            .try_borrow()
            .is_ok_and(|slot| slot.as_ref().is_some_and(|(at, _)| *at == generation));
        if !fresh && let Ok(mut slot) = self.cache.try_borrow_mut() {
            *slot = Some((generation, ReadCache::load(self.conn())?));
        }
        Ref::filter_map(self.cache.try_borrow().map_err(|_| cache_busy())?, |slot| {
            slot.as_ref().map(|(_, cache)| cache)
        })
        .map(CacheGuard)
        .map_err(|_| cache_busy())
    }
}

impl Source for Tx<'_> {
    fn parts(&self) -> Parts<'_> {
        Parts {
            conn: self.conn(),
            core: &self.c.core,
        }
    }

    fn cache_guard(&self) -> Result<CacheGuard<'_>> {
        self.sync_cache();
        container_cache(&self.c.cache, self.conn())
    }
}

impl ReadOps for Container {}
impl ReadOps for Reader {}
impl ReadOps for Tx<'_> {}

/// Every read of a container, on [`Container`], [`Reader`] and [`Tx`]
/// alike. Bring it into scope with `use nvlhd::prelude::*`.
pub trait ReadOps: Source + Sized {
    // ---- the container ------------------------------------------------

    /// The container file's path.
    fn path(&self) -> &Path {
        &self.parts().core.path
    }

    /// The plaintext superblock as it is now: app id, key slots, flags.
    fn header(&self) -> Header {
        header_of(&self.parts().core.state_unpoisoned().sb)
    }

    /// SHA-256 of `prefix` and the container's key: a stable, non-secret
    /// identifier (e.g. of a vault), the same for every copy of the
    /// container and unchanged by [`Container::set_key`].
    fn key_fingerprint(&self, prefix: &[u8]) -> [u8; 32] {
        let mut bytes = Zeroizing::new(Vec::with_capacity(prefix.len() + KEY_LEN));
        bytes.extend_from_slice(prefix);
        bytes.extend_from_slice(self.parts().core.codec.vault_key());
        crate::codec::sha256(&bytes)
    }

    /// Size of the container file in bytes.
    fn file_size(&self) -> Result<u64> {
        self.parts().core.file_len()
    }

    /// Space use: where the pages go, and how much of the file compaction
    /// and trimming would give back. See [`ContainerStats`].
    ///
    /// # Errors
    ///
    /// I/O and index errors.
    fn stats(&self) -> Result<ContainerStats> {
        let parts = self.parts();
        stats_on(parts.core, parts.conn)
    }

    /// Checks the container's consistency without changing it: see
    /// [`CheckDepth`] for how far it looks, and [`CheckReport`] for what it
    /// found. For a progress callback, use [`Self::check_with`].
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # use nvlhd::CheckDepth;
    /// # fn main() -> nvlhd::Result<()> {
    /// # let mut c = Container::options().open("photos.nvlhd")?;
    /// let report = c.check(CheckDepth::Deep)?;
    /// if report.needs_repair() {
    ///     c.repair()?;
    /// }
    /// for (object, stream) in report.damaged_streams() {
    ///     eprintln!("damaged: {object}/{stream}");
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Only when the check cannot run (I/O or index errors). Problems it
    /// finds are in the report.
    fn check(&self, depth: CheckDepth) -> Result<CheckReport> {
        self.check_with(depth).run()
    }

    /// [`Self::check`] with a progress callback that can stop it: see
    /// [`Check`].
    fn check_with(&self, depth: CheckDepth) -> Check<'_> {
        let parts = self.parts();
        Check::new(parts.conn, parts.core, depth)
    }

    // ---- objects ------------------------------------------------------

    fn object(&self, id: &ObjectId) -> Result<Option<ObjectInfo>> {
        model::object_on(self.parts().conn, id)
    }

    /// The objects with these ids that exist, in the order given.
    fn objects<I>(&self, ids: impl IntoIterator<Item = I>) -> Result<Vec<ObjectInfo>>
    where
        I: AsRef<ObjectId>,
    {
        let conn = self.parts().conn;
        let mut found = Vec::new();
        for id in ids {
            if let Some(info) = model::object_on(conn, id.as_ref())? {
                found.push(info);
            }
        }
        Ok(found)
    }

    /// A metadata blob of an object, decoded.
    fn meta(&self, object: &ObjectId, name: &str) -> Result<Option<Vec<u8>>> {
        self.meta_encoded(object, name)?
            .map(Encoded::decode)
            .transpose()
    }

    /// A metadata blob of an object, as stored.
    fn meta_encoded(&self, object: &ObjectId, name: &str) -> Result<Option<Encoded>> {
        model::meta_encoded_on(self.parts().conn, object, name)
    }

    // ---- streams ------------------------------------------------------

    /// One stream of an object, to read or open.
    fn stream<'a>(&'a self, object: &'a ObjectId, name: &'a str) -> StreamRef<'a> {
        StreamRef {
            parts: self.parts(),
            object,
            name,
        }
    }

    /// A listing of streams across objects.
    fn streams(&self) -> StreamQuery<'_> {
        StreamQuery {
            parts: self.parts(),
            object: None,
            names: Vec::new(),
            codec: None,
            not_codec: None,
            order: StreamOrder::Object,
            limit: None,
        }
    }

    // ---- tags and collections -----------------------------------------

    /// The tag `(namespace, text)`, comparing text trimmed and lowercased.
    fn find_tag(&self, namespace: &str, text: &str) -> Result<Option<TagIdBuf>> {
        model::find_tag_norm_on(self.parts().conn, namespace, &normalize_cow(text))
    }

    fn tag(&self, id: &TagId) -> Result<Option<TagInfo>> {
        model::tag_on(self.parts().conn, id)
    }

    /// An object's tag links.
    fn tag_links(&self, object: &ObjectId) -> Result<Vec<TagLink>> {
        model::tag_links_on(self.parts().conn, object)
    }

    /// Every collection with its member count, newest first.
    fn collections(&self) -> Result<Vec<CollectionInfo>> {
        model::collections_on(self.parts().conn)
    }

    /// The collections an object belongs to.
    fn collection_ids(&self, object: &ObjectId) -> Result<Vec<CollectionIdBuf>> {
        model::collection_ids_on(self.parts().conn, object)
    }

    /// A filtered, sorted listing of objects.
    fn query(&self) -> Query<'_> {
        Query::new(self)
    }

    /// The read cache of tag and collection links: each object's tags and
    /// collections without a query, and the tag counts of a gallery.
    ///
    /// It is loaded on first use. A container's and a transaction's cache
    /// follow their own writes; a [`Reader`]'s reloads after a commit
    /// changed links.
    fn cache(&self) -> Result<CacheGuard<'_>> {
        self.cache_guard()
    }

    // ---- settings -----------------------------------------------------

    /// An application setting.
    fn app_setting(&self, key: &str) -> Result<Option<Vec<u8>>> {
        model::app_setting_on(self.parts().conn, key)
    }

    /// An application setting that holds text.
    fn app_setting_str(&self, key: &str) -> Result<Option<String>> {
        self.app_setting(key)?
            .map(|value| {
                String::from_utf8(value).map_err(|_| Error::corrupt("setting is not UTF-8"))
            })
            .transpose()
    }

    /// The application's schema version: how many [`Container::migrate`]
    /// steps have run.
    fn app_schema_version(&self) -> Result<u32> {
        schema_version_on(self.parts().conn)
    }

    // ---- raw SQL ------------------------------------------------------

    /// Runs a read-only query on the application's own tables; `map` turns
    /// each row into a value. The container's tables are not readable this
    /// way.
    fn raw_query<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        self.prepare_raw_query(sql)?.query(params, map)
    }

    /// The first row of [`Self::raw_query`], if any.
    fn raw_query_first<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        self.prepare_raw_query(sql)?.query_first(params, map)
    }

    /// Prepares a read-only query once, to run many times.
    fn prepare_raw_query(&self, sql: &str) -> Result<RawQuery<'_>> {
        crate::raw_sql::prepare_read(self.parts().conn, sql)
    }
}

/// One stream of an object, from [`ReadOps::stream`]. Missing streams read
/// as `None`.
///
/// Whole reads check every page and the stream's seal: the pages are
/// exactly the ones its last write committed.
#[derive(Clone, Copy)]
pub struct StreamRef<'a> {
    parts: Parts<'a>,
    object: &'a ObjectId,
    name: &'a str,
}

impl StreamRef<'_> {
    pub fn info(&self) -> Result<Option<StreamInfo>> {
        stream::stream_info_on(self.parts.conn, self.object, self.name)
    }

    pub fn exists(&self) -> Result<bool> {
        Ok(self.info()?.is_some())
    }

    /// The plain (decoded) bytes.
    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        self.read_encoded()?.map(Encoded::decode).transpose()
    }

    /// The plain bytes into `out`, reusing its allocation (no other
    /// allocation for [`Codec::None`]). Returns whether the stream exists;
    /// `out` is left empty if not.
    pub fn read_into(&self, out: &mut Vec<u8>) -> Result<bool> {
        stream::read_stream_into_on(
            self.parts.conn,
            self.parts.core,
            self.object,
            self.name,
            out,
        )
    }

    /// The bytes as stored, still encoded.
    pub fn read_encoded(&self) -> Result<Option<Encoded>> {
        Ok(
            stream::read_stream_on(self.parts.conn, self.parts.core, self.object, self.name)?
                .map(|(encoded, _)| encoded),
        )
    }

    /// A `Read + Seek` reader over the plain bytes that holds no borrow of
    /// the container: see [`StreamReader`].
    pub fn open(&self) -> Result<Option<StreamReader>> {
        stream::stream_layout_on(self.parts.conn, self.object, self.name)?
            .map(|layout| StreamReader::open(self.parts.core.clone(), layout))
            .transpose()
    }
}

/// The order of a [`StreamQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamOrder {
    /// By object, oldest object first, then by name.
    #[default]
    Object,
    /// By where the stream's first page is, front of the file first (empty
    /// streams last).
    Position,
}

/// A stream an object has, from [`StreamQuery::fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEntry {
    pub object: ObjectIdBuf,
    pub name: String,
    pub info: StreamInfo,
}

/// Sums over the streams a [`StreamQuery`] matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamTotals {
    pub streams: u64,
    /// Objects with at least one matching stream.
    pub objects: u64,
    pub plain_bytes: u64,
    pub stored_bytes: u64,
}

/// A listing of streams, from [`ReadOps::streams`]. Filters combine.
#[must_use]
pub struct StreamQuery<'a> {
    parts: Parts<'a>,
    object: Option<ObjectIdBuf>,
    names: Vec<String>,
    codec: Option<Codec>,
    not_codec: Option<Codec>,
    order: StreamOrder,
    limit: Option<usize>,
}

impl StreamQuery<'_> {
    /// Only this object's streams.
    pub fn object(mut self, id: &ObjectId) -> Self {
        self.object = Some(id.to_owned());
        self
    }

    /// Only streams with this name; called again, with any of the names.
    pub fn named(mut self, name: &str) -> Self {
        self.names.push(name.to_owned());
        self
    }

    /// Only streams stored with this codec.
    pub fn codec(mut self, codec: Codec) -> Self {
        self.codec = Some(codec);
        self
    }

    /// Only streams stored with another codec.
    pub fn not_codec(mut self, codec: Codec) -> Self {
        self.not_codec = Some(codec);
        self
    }

    pub fn order(mut self, order: StreamOrder) -> Self {
        self.order = order;
        self
    }

    /// At most `limit` streams.
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    fn filter(&self) -> (String, Vec<Value>) {
        let mut clauses = vec!["1".to_owned()];
        let mut values = Vec::new();
        if let Some(object) = &self.object {
            clauses.push("o.id = ?".to_owned());
            values.push(Value::Text(object.as_str().to_owned()));
        }
        if !self.names.is_empty() {
            clauses.push(format!(
                "s.name IN ({})",
                crate::query::marks(self.names.len())
            ));
            values.extend(self.names.iter().cloned().map(Value::Text));
        }
        if let Some(codec) = self.codec {
            clauses.push("s.codec = ?".to_owned());
            values.push(Value::Integer(codec.code()));
        }
        if let Some(codec) = self.not_codec {
            clauses.push("s.codec != ?".to_owned());
            values.push(Value::Integer(codec.code()));
        }
        (clauses.join(" AND "), values)
    }

    /// The matching streams.
    pub fn fetch(&self) -> Result<Vec<StreamEntry>> {
        let (clause, mut values) = self.filter();
        let order = match self.order {
            StreamOrder::Object => "o.oid, s.name",
            StreamOrder::Position => "e.start_page IS NULL, e.start_page, o.oid, s.name",
        };
        values.push(Value::Integer(
            self.limit
                .map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX)),
        ));
        let sql = format!(
            "SELECT o.id, s.name, s.placement, s.codec, s.plain_size, s.stored_size, s.digest
             FROM nvlhd_streams s
             JOIN nvlhd_objects o ON o.oid = s.oid
             LEFT JOIN nvlhd_extents e ON e.sid = s.sid AND e.logical_page = 0
             WHERE {clause} ORDER BY {order} LIMIT ?"
        );
        let mut stmt = self.parts.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(values.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(StreamEntry {
                object: row.get(0)?,
                name: row.get(1)?,
                info: stream::info_from_row(row, 2)?,
            });
        }
        Ok(out)
    }

    /// Counts and sizes over every matching stream (the limit does not
    /// apply).
    pub fn totals(&self) -> Result<StreamTotals> {
        let (clause, values) = self.filter();
        let sql = format!(
            "SELECT COUNT(*), COUNT(DISTINCT s.oid),
                    COALESCE(SUM(s.plain_size), 0), COALESCE(SUM(s.stored_size), 0)
             FROM nvlhd_streams s JOIN nvlhd_objects o ON o.oid = s.oid
             WHERE {clause}"
        );
        let mut stmt = self.parts.conn.prepare_cached(&sql)?;
        Ok(stmt.query_row(params_from_iter(values.iter()), |row| {
            let get = |i| row.get::<_, i64>(i).map(|n| n.max(0) as u64);
            Ok(StreamTotals {
                streams: get(0)?,
                objects: get(1)?,
                plain_bytes: get(2)?,
                stored_bytes: get(3)?,
            })
        })?)
    }
}
