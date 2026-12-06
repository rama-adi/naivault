//! [`ReadOps`]: every read, the same on a [`Container`], a [`Reader`] and a
//! [`Tx`] (which sees its own writes).

use std::cell::{Ref, RefCell};
use std::fmt;
use std::io;
use std::ops::{Bound, ControlFlow, Deref, RangeBounds};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Params, Row, params_from_iter};
use zeroize::Zeroizing;

use crate::container::options::Header;
use crate::container::shared::{Hub, Reader, ReaderCache};
use crate::container::tx::Tx;
use crate::container::{Container, ContainerStats, header_of, schema_version_on, stats_on};
use crate::crypto::page_crypto::KEY_LEN;
use crate::error::{Entity, Error, Result};
use crate::format::codec::{Codec, Encoded};
use crate::ids::{CollectionIdBuf, ObjectId, ObjectIdBuf, TagId};
use crate::index::model::{self, CollectionInfo, ObjectInfo, TagInfo, TagLink, normalize_cow};
use crate::index::query::{Query, ReadCache};
use crate::index::raw_sql::RawQuery;
use crate::index::settings::{Setting, SettingValue};
use crate::maintenance::check::{Check, CheckDepth, CheckReport};
use crate::pages::Core;
use crate::stream::reader::StreamReader;
use crate::stream::{self, INFO_COLUMNS, StreamInfo};

mod sealed {
    use super::*;

    /// What a read needs: the connection to read the index through, and the
    /// page layer.
    #[derive(Clone, Copy)]
    pub struct Parts<'a> {
        pub(crate) conn: &'a Connection,
        pub(crate) core: &'a Arc<Core>,
        /// A [`Reader`]'s hub: its reads race the writer, so reads of more
        /// than one statement run in a snapshot.
        pub(crate) hub: Option<&'a Hub>,
    }

    impl std::fmt::Debug for Parts<'_> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Parts").finish_non_exhaustive()
        }
    }

    /// Implemented by the crate's handles only.
    pub trait Source {
        fn parts(&self) -> Parts<'_>;

        /// The handle's read cache, loaded or brought up to date first.
        fn cache_guard(&self) -> Result<CacheGuard<'_>>;
    }
}

pub(crate) use sealed::{Parts, Source};

impl<'a> Parts<'a> {
    /// Opens a snapshot for reads that must agree with each other (several
    /// statements, or an index lookup and the pages it names), on a
    /// [`Reader`] in autocommit; a no-op otherwise. The container and a
    /// transaction never race a writer, and a snapshot already open just
    /// continues.
    pub(crate) fn read_scope(&self) -> Result<ReadScope<'a>> {
        let Some(hub) = self.hub else {
            return Ok(ReadScope(None));
        };
        if !self.conn.is_autocommit() {
            return Ok(ReadScope(None));
        }
        // Registered before the snapshot begins, so pages any later commit
        // frees stay pinned until it ends (see `Hub::committed`).
        let scope = ReadScope(Some(OpenScope {
            conn: self.conn,
            core: self.core,
            hub,
            at: hub.begin_snapshot(),
        }));
        self.conn.prepare_cached("BEGIN DEFERRED")?.execute([])?;
        Ok(scope)
    }
}

/// An open snapshot on a reader's connection; ends on drop.
pub(crate) struct ReadScope<'a>(Option<OpenScope<'a>>);

impl ReadScope<'_> {
    /// Fixes the snapshot now rather than at the first read in it (SQLite
    /// takes a deferred transaction's snapshot at its first read).
    pub(crate) fn start_now(&self) -> Result<()> {
        if let Some(open) = &self.0 {
            open.conn
                .prepare_cached("PRAGMA schema_version")?
                .query_row([], |_| Ok(()))?;
        }
        Ok(())
    }
}

struct OpenScope<'a> {
    conn: &'a Connection,
    core: &'a Core,
    hub: &'a Hub,
    at: u64,
}

impl Drop for ReadScope<'_> {
    fn drop(&mut self) {
        let Some(open) = self.0.take() else {
            return;
        };
        if !open.conn.is_autocommit() {
            // A read transaction: COMMIT and ROLLBACK are the same.
            let ended = open
                .conn
                .prepare_cached("COMMIT")
                .and_then(|mut stmt| stmt.execute([]));
            if ended.is_err() {
                let _ = open.conn.execute_batch("ROLLBACK");
            }
        }
        open.hub.end_snapshot(open.core, open.at);
    }
}

/// The read cache of a handle, borrowed: see [`ReadOps::cache`].
pub struct CacheGuard<'a>(Ref<'a, ReadCache>);

impl Deref for CacheGuard<'_> {
    type Target = ReadCache;

    fn deref(&self) -> &ReadCache {
        &self.0
    }
}

impl fmt::Debug for CacheGuard<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CacheGuard").field(&*self.0).finish()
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

/// Where the index counts commits that changed tag or collection links.
pub(crate) const LINKS_GENERATION_KEY: &str = "links_generation";

/// The links generation as `conn` sees it: a reader's cache is current
/// when it was loaded at the generation its snapshot sees.
fn links_generation_on(conn: &Connection) -> Result<i64> {
    Ok(conn
        .prepare_cached("SELECT value FROM nvlhd_settings WHERE key = ?1")?
        .query_row([LINKS_GENERATION_KEY], |row| row.get::<_, i64>(0))
        .optional()?
        .unwrap_or(0))
}

impl Source for Container {
    fn parts(&self) -> Parts<'_> {
        Parts {
            conn: self.conn(),
            core: &self.core,
            hub: None,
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
            core: self.core(),
            hub: Some(&self.factory.hub),
        }
    }

    /// Reloaded when a commit changed links since it was loaded; kept as it
    /// is while an earlier guard is still out. In a snapshot it matches the
    /// snapshot exactly.
    fn cache_guard(&self) -> Result<CacheGuard<'_>> {
        // Commits bump this after they land: unchanged since the last
        // check means no commit changed links since (outside a snapshot,
        // where only the latest state counts).
        let checked = self.core().links_generation.load(Ordering::Acquire);
        let in_snapshot = self.in_snapshot();
        let fast = !in_snapshot
            && self
                .cache
                .try_borrow()
                .is_ok_and(|slot| slot.as_ref().is_some_and(|slot| slot.checked == checked));
        if !fast && let Ok(mut slot) = self.cache.try_borrow_mut() {
            let parts = self.parts();
            let _scope = parts.read_scope()?;
            let generation = links_generation_on(parts.conn)?;
            // A snapshot may be older than `checked`: check again after it.
            let checked = if in_snapshot { u64::MAX } else { checked };
            match slot.as_mut() {
                Some(current) if current.generation == generation => current.checked = checked,
                _ => {
                    *slot = Some(ReaderCache {
                        checked,
                        generation,
                        cache: ReadCache::load(parts.conn)?,
                    });
                }
            }
        }
        Ref::filter_map(self.cache.try_borrow().map_err(|_| cache_busy())?, |slot| {
            slot.as_ref().map(|slot| &slot.cache)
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
            hub: None,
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
///
/// This trait is sealed: only the crate's handles implement it, so methods
/// can be added without breaking anyone.
///
/// Each method is consistent on its own. On a [`Reader`], which reads while
/// the container writes, wrap reads that must agree with each other in
/// [`Reader::read`]; reads of more than one statement ([`Query::page`],
/// [`Self::objects`], whole stream reads) take a snapshot by themselves.
/// The container's and a transaction's reads never race a write.
pub trait ReadOps: Source + Sized {
    // ---- the container ------------------------------------------------

    /// The container file's path, or `None` for a container that does not
    /// live in a file of its own ([`Storage::path`](crate::Storage::path)).
    fn path(&self) -> Option<&Path> {
        self.parts().core.path()
    }

    /// The plaintext superblock as it is now: app id, key slots, flags.
    fn header(&self) -> Header {
        header_of(&self.parts().core.state_unpoisoned().sb)
    }

    /// 32 bytes derived from the container's key for `context` (HKDF):
    /// the same for every copy of the container and through key slot
    /// changes, different for every context, and revealing nothing about
    /// the key. Use it as a stable id ("which vault is this?") or as key
    /// material for your own encryption, with one context per purpose.
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # fn f(c: &Container) {
    /// let vault_id = c.derive_key("my-app vault id v1");
    /// # }
    /// ```
    fn derive_key(&self, context: &str) -> Zeroizing<[u8; KEY_LEN]> {
        let mut out = Zeroizing::new([0_u8; KEY_LEN]);
        let mut info = Vec::with_capacity(context.len() + 16);
        info.extend_from_slice(b"nvlhd-app-key:");
        info.extend_from_slice(context.as_bytes());
        crate::crypto::page_crypto::hkdf(self.parts().core.codec.vault_key(), &info, out.as_mut())
            .expect("32-byte HKDF output");
        out
    }

    /// Size of the container file in bytes.
    ///
    /// # Errors
    ///
    /// An I/O error reading the file's metadata.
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
        Check::new(parts, depth)
    }

    // ---- objects ------------------------------------------------------

    /// An object's kind and creation time; `None` if it does not exist.
    ///
    /// # Errors
    ///
    /// An index error.
    fn object(&self, id: &ObjectId) -> Result<Option<ObjectInfo>> {
        model::object_on(self.parts().conn, id)
    }

    /// The objects with these ids that exist, in the order given, from one
    /// snapshot.
    ///
    /// # Errors
    ///
    /// An index error.
    fn objects<I>(&self, ids: impl IntoIterator<Item = I>) -> Result<Vec<ObjectInfo>>
    where
        I: AsRef<ObjectId>,
    {
        let parts = self.parts();
        let _scope = parts.read_scope()?;
        let conn = parts.conn;
        let mut found = Vec::new();
        for id in ids {
            if let Some(info) = model::object_on(conn, id.as_ref())? {
                found.push(info);
            }
        }
        Ok(found)
    }

    /// A metadata blob of an object, decoded.
    ///
    /// # Errors
    ///
    /// An index error; [`Error::Corrupt`] if the stored bytes fail to
    /// decode; [`Error::CodecUnavailable`] if they are in a custom codec
    /// the container was not opened with.
    fn meta(&self, object: &ObjectId, name: &str) -> Result<Option<Vec<u8>>> {
        let codecs = &self.parts().core.codecs;
        self.meta_encoded(object, name)?
            .map(|encoded| encoded.decode_in(codecs))
            .transpose()
    }

    /// A metadata blob of an object, as stored.
    ///
    /// # Errors
    ///
    /// An index error.
    fn meta_encoded(&self, object: &ObjectId, name: &str) -> Result<Option<Encoded>> {
        model::meta_encoded_on(self.parts().conn, object, name)
    }

    // ---- streams ------------------------------------------------------

    /// One stream of an object, to read, open or verify.
    fn stream<'a>(&'a self, object: &'a ObjectId, name: &'a str) -> StreamRef<'a> {
        StreamRef {
            parts: self.parts(),
            object,
            name,
        }
    }

    /// A listing of streams across objects: by name, codec or content
    /// hash, paged or visited one at a time.
    fn streams(&self) -> StreamQuery<'_> {
        StreamQuery::new(self.parts())
    }

    // ---- tags and collections -----------------------------------------

    /// The tag `(namespace, text)`, comparing text trimmed and lowercased.
    ///
    /// # Errors
    ///
    /// An index error.
    fn find_tag(&self, namespace: &str, text: &str) -> Result<Option<TagInfo>> {
        model::find_tag_info_on(self.parts().conn, namespace, &normalize_cow(text))
    }

    /// A tag by id.
    ///
    /// # Errors
    ///
    /// An index error.
    fn tag(&self, id: &TagId) -> Result<Option<TagInfo>> {
        model::tag_on(self.parts().conn, id)
    }

    /// An object's tag links.
    ///
    /// # Errors
    ///
    /// An index error.
    fn tag_links(&self, object: &ObjectId) -> Result<Vec<TagLink>> {
        model::tag_links_on(self.parts().conn, object)
    }

    /// Every collection with its member count, newest first.
    ///
    /// # Errors
    ///
    /// An index error.
    fn collections(&self) -> Result<Vec<CollectionInfo>> {
        model::collections_on(self.parts().conn)
    }

    /// The collections an object belongs to.
    ///
    /// # Errors
    ///
    /// An index error.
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
    ///
    /// # Errors
    ///
    /// An index error loading it.
    fn cache(&self) -> Result<CacheGuard<'_>> {
        self.cache_guard()
    }

    // ---- settings -----------------------------------------------------

    /// An application setting, decoded as its [`Setting`] type; `None` if
    /// it is not set. A stored value that does not decode is
    /// [`Error::InvalidSetting`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidSetting`] as above; an index error.
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # use nvlhd::Setting;
    /// const THEME: Setting<String> = Setting::new("ui.theme");
    /// # fn f(c: &Container) -> nvlhd::Result<()> {
    /// let theme = c.setting(THEME)?.unwrap_or_else(|| "light".into());
    /// # Ok(()) }
    /// ```
    fn setting<T: SettingValue>(&self, setting: Setting<'_, T>) -> Result<Option<T>> {
        let Some(bytes) = model::app_setting_on(self.parts().conn, setting.key())? else {
            return Ok(None);
        };
        T::from_setting(bytes)
            .map(Some)
            .map_err(|source| Error::InvalidSetting {
                key: setting.key().to_owned(),
                expected: std::any::type_name::<T>(),
                source,
            })
    }

    /// The application's schema version: how many [`Container::migrate`]
    /// steps have run.
    ///
    /// # Errors
    ///
    /// An index error; [`Error::Corrupt`] if the stored version is not a
    /// number.
    fn app_schema_version(&self) -> Result<u32> {
        schema_version_on(self.parts().conn)
    }

    // ---- raw SQL ------------------------------------------------------

    /// Runs a read-only query on the application's own tables; `map` turns
    /// each row into a value. The container's tables are not readable this
    /// way.
    ///
    /// # Errors
    ///
    /// As for [`Self::prepare_raw_query`] and [`RawQuery::query`].
    fn raw_query<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        self.prepare_raw_query(sql)?.query(params, map)
    }

    /// The first row of [`Self::raw_query`], if any.
    ///
    /// # Errors
    ///
    /// As for [`Self::raw_query`].
    fn raw_query_first<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        self.prepare_raw_query(sql)?.query_first(params, map)
    }

    /// Runs a read-only query like [`Self::raw_query`], handing each row to
    /// `each` as it is read, without collecting them; `each` returns
    /// [`ControlFlow::Break`] to stop early.
    ///
    /// # Errors
    ///
    /// As for [`Self::prepare_raw_query`] and [`RawQuery::each`].
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # use std::ops::ControlFlow;
    /// # fn f(c: &Container) -> nvlhd::Result<()> {
    /// let mut chars = 0;
    /// c.raw_query_each("SELECT note FROM app_bookmarks", [], |row| {
    ///     chars += row.get::<_, String>(0)?.len();
    ///     Ok(if chars > 1 << 20 { ControlFlow::Break(()) } else { ControlFlow::Continue(()) })
    /// })?;
    /// # Ok(()) }
    /// ```
    fn raw_query_each(
        &self,
        sql: &str,
        params: impl Params,
        each: impl FnMut(&Row<'_>) -> Result<ControlFlow<()>>,
    ) -> Result<()> {
        self.prepare_raw_query(sql)?.each(params, each)
    }

    /// Prepares a read-only query once, to run many times.
    ///
    /// # Errors
    ///
    /// [`Error::Denied`] if `sql` is not a read-only query of application
    /// tables; an index error if it does not prepare.
    fn prepare_raw_query(&self, sql: &str) -> Result<RawQuery<'_>> {
        crate::index::raw_sql::prepare_read(self.parts().conn, sql)
    }
}

/// One stream of an object, from [`ReadOps::stream`]. Missing streams read
/// as `None`.
///
/// Whole reads ([`Self::read`], [`Self::read_into`],
/// [`Self::read_encoded`]) and [`Self::verify`] check every page and the
/// stream's seal: the pages are exactly the ones its last write
/// committed. [`Self::read_range`] authenticates the pages it reads.
#[derive(Clone, Copy)]
pub struct StreamRef<'a> {
    parts: Parts<'a>,
    object: &'a ObjectId,
    name: &'a str,
}

impl fmt::Debug for StreamRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRef")
            .field("object", &self.object)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// An I/O error from a [`StreamReader`] as an [`Error`], unwrapping the
/// [`Error`] it carries.
fn from_io(error: io::Error) -> Error {
    match error.downcast::<Error>() {
        Ok(error) => error,
        Err(error) => Error::Io(error),
    }
}

impl StreamRef<'_> {
    /// The stream's codec, sizes, hashes and attributes; `None` if it does
    /// not exist.
    ///
    /// # Errors
    ///
    /// An index error.
    pub fn info(&self) -> Result<Option<StreamInfo>> {
        stream::stream_info_on(self.parts.conn, self.object, self.name)
    }

    /// Whether the stream exists.
    ///
    /// # Errors
    ///
    /// An index error.
    pub fn exists(&self) -> Result<bool> {
        Ok(self.info()?.is_some())
    }

    /// The plain (decoded) bytes.
    ///
    /// # Errors
    ///
    /// [`Error::Corrupt`] if a page fails to authenticate, the pages do not
    /// match the seal or the bytes fail to decode;
    /// [`Error::CodecUnavailable`] if the stream is in a custom codec the
    /// container was not opened with.
    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        let codecs = &self.parts.core.codecs;
        self.read_encoded()?
            .map(|encoded| encoded.decode_in(codecs))
            .transpose()
    }

    /// The plain bytes into `out`, reusing its allocation (no other
    /// allocation for [`Codec::None`]). Returns whether the stream exists;
    /// `out` is left empty if not.
    ///
    /// # Errors
    ///
    /// As for [`Self::read`].
    pub fn read_into(&self, out: &mut Vec<u8>) -> Result<bool> {
        let _scope = self.parts.read_scope()?;
        stream::read_stream_into_on(
            self.parts.conn,
            self.parts.core,
            self.object,
            self.name,
            out,
        )
    }

    /// The bytes as stored, still encoded. Needs no codec: a stream in a
    /// custom codec the container was not opened with reads too.
    ///
    /// # Errors
    ///
    /// [`Error::Corrupt`] if a page fails to authenticate or the pages do
    /// not match the seal.
    pub fn read_encoded(&self) -> Result<Option<Encoded>> {
        let _scope = self.parts.read_scope()?;
        Ok(
            stream::read_stream_on(self.parts.conn, self.parts.core, self.object, self.name)?
                .map(|(encoded, _)| encoded),
        )
    }

    /// The plain bytes in `range`, clamped to the stream: an HTTP `Range`
    /// request's body. A range starting at or past the end is empty.
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # fn f(c: &Container, id: &ObjectId) -> nvlhd::Result<()> {
    /// let head = c.stream(id, "video").read_range(..1024)?;
    /// let tail = c.stream(id, "video").read_range(1_000_000..)?;
    /// # Ok(()) }
    /// ```
    ///
    /// The pages read are authenticated; the seal is not checked (see
    /// [`Self::verify`]). Cost per codec as for [`StreamReader::read_at`]:
    /// for [`Codec::Zstd`] everything before the range is decompressed.
    ///
    /// # Errors
    ///
    /// [`Error::Corrupt`] if a page fails to authenticate or the bytes
    /// fail to decode.
    pub fn read_range(&self, range: impl RangeBounds<u64>) -> Result<Option<Vec<u8>>> {
        let Some(reader) = self.open()? else {
            return Ok(None);
        };
        let len = reader.len();
        let start = match range.start_bound() {
            Bound::Included(&start) => start,
            Bound::Excluded(&start) => start.saturating_add(1),
            Bound::Unbounded => 0,
        }
        .min(len);
        let end = match range.end_bound() {
            Bound::Included(&end) => end.saturating_add(1),
            Bound::Excluded(&end) => end,
            Bound::Unbounded => len,
        }
        .clamp(start, len);
        let size = usize::try_from(end - start).map_err(|_| Error::Invalid("range too large"))?;
        let mut out = vec![0_u8; size];
        reader.read_exact_at(&mut out, start).map_err(from_io)?;
        Ok(Some(out))
    }

    /// Reads the whole stream in constant memory and checks it against its
    /// seal and content digest: that every page authenticates, that the
    /// pages are the ones its last write committed, and that the stored
    /// bytes are the ones written.
    ///
    /// # Errors
    ///
    /// [`Error::NotFound`] (`Entity::Stream`) if the stream does not
    /// exist, [`Error::Corrupt`] if it does not check out.
    pub fn verify(&self) -> Result<()> {
        if stream::verify_stream_on(self.parts.conn, self.parts.core, self.object, self.name)? {
            Ok(())
        } else {
            Err(Error::NotFound(Entity::Stream))
        }
    }

    /// A `Read + BufRead + Seek` reader over the plain bytes that holds no
    /// borrow of the container, and checks the whole stream when read in
    /// order: see [`StreamReader`].
    ///
    /// # Errors
    ///
    /// An index error, [`Error::Corrupt`] if a seekable stream's seek
    /// table is damaged, or [`Error::CodecUnavailable`] if the stream is in
    /// a custom codec the container was not opened with.
    pub fn open(&self) -> Result<Option<StreamReader>> {
        let _scope = self.parts.read_scope()?;
        stream::stream_layout_on(self.parts.conn, self.object, self.name)?
            .map(|layout| StreamReader::open(self.parts.core.clone(), layout))
            .transpose()
    }
}

/// The order of a [`StreamQuery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum StreamOrder {
    /// By object, oldest object first, then by name.
    #[default]
    Object,
    /// By where the stream's first page is, front of the file first (empty
    /// streams last).
    Position,
}

/// A stream an object has, from a [`StreamQuery`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamEntry {
    /// The object the stream belongs to.
    pub object: ObjectIdBuf,
    /// The stream's name.
    pub name: String,
    /// What it holds and how it is stored.
    pub info: StreamInfo,
}

/// Sums over the streams a [`StreamQuery`] matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamTotals {
    /// Matching streams.
    pub streams: u64,
    /// Objects with at least one matching stream.
    pub objects: u64,
    /// Their plain sizes, summed.
    pub plain_bytes: u64,
    /// Their stored sizes, summed.
    pub stored_bytes: u64,
}

/// Where a [`StreamPage`] ended: pass it to [`StreamQuery::after`] for the
/// next page. Only valid for a listing in the same [`StreamOrder`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamCursor {
    order: StreamOrder,
    first_page: Option<u64>,
    oid: i64,
    name: String,
}

/// One page of a listing, from [`StreamQuery::page`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamPage {
    /// The streams on this page.
    pub entries: Vec<StreamEntry>,
    /// Where to continue, or `None` on the last page.
    pub next: Option<StreamCursor>,
}

/// Streams a [`StreamQuery::page`] holds when no [`StreamQuery::limit`] is
/// set.
pub const STREAM_PAGE_SIZE: usize = 1000;

/// A listing of streams, from [`ReadOps::streams`]. Filters combine; run
/// it with [`Self::fetch`], [`Self::first`], [`Self::page`],
/// [`Self::for_each`] or [`Self::totals`].
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # use std::ops::ControlFlow;
/// # fn f(c: &Container) -> nvlhd::Result<()> {
/// // Page through every thumbnail, 500 at a time.
/// let mut query = c.streams().name_prefix("thumb").limit(500);
/// loop {
///     let page = query.page()?;
///     for entry in &page.entries { /* ... */ }
///     let Some(next) = page.next else { break };
///     query = query.after(&next);
/// }
/// // Or visit millions of streams without collecting them.
/// let mut stored = 0;
/// c.streams().for_each(|entry| {
///     stored += entry.info.stored_size;
///     ControlFlow::Continue(())
/// })?;
/// # Ok(()) }
/// ```
#[must_use]
pub struct StreamQuery<'a> {
    parts: Parts<'a>,
    object: Option<ObjectIdBuf>,
    names: Vec<String>,
    name_prefix: Option<String>,
    codec: Option<Codec>,
    not_codec: Option<Codec>,
    content_hash: Option<[u8; 32]>,
    content_type: Option<String>,
    order: StreamOrder,
    after: Option<StreamCursor>,
    limit: Option<usize>,
}

impl fmt::Debug for StreamQuery<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamQuery")
            .field("object", &self.object)
            .field("names", &self.names)
            .field("name_prefix", &self.name_prefix)
            .field("codec", &self.codec)
            .field("not_codec", &self.not_codec)
            .field("content_hash", &self.content_hash)
            .field("content_type", &self.content_type)
            .field("order", &self.order)
            .field("after", &self.after)
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

/// A matching row: the entry, and its keys for a cursor.
struct Found {
    entry: StreamEntry,
    oid: i64,
    first_page: Option<u64>,
}

impl<'a> StreamQuery<'a> {
    pub(crate) fn new(parts: Parts<'a>) -> Self {
        Self {
            parts,
            object: None,
            names: Vec::new(),
            name_prefix: None,
            codec: None,
            not_codec: None,
            content_hash: None,
            content_type: None,
            order: StreamOrder::Object,
            after: None,
            limit: None,
        }
    }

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

    /// Only streams whose name starts with `prefix` (e.g. `"thumb/"`).
    pub fn name_prefix(mut self, prefix: &str) -> Self {
        self.name_prefix = Some(prefix.to_owned());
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

    /// Only streams whose plain bytes have this
    /// [content hash](StreamInfo::content_hash), through an index: has
    /// this content been imported already?
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # fn f(c: &Container, upload: &[u8]) -> nvlhd::Result<()> {
    /// let hash = nvlhd::content_digest(upload);
    /// if let Some(existing) = c.streams().content_hash(&hash).first()? {
    ///     println!("already have it as {}/{}", existing.object, existing.name);
    /// }
    /// # Ok(()) }
    /// ```
    pub fn content_hash(mut self, hash: &[u8; 32]) -> Self {
        self.content_hash = Some(*hash);
        self
    }

    /// Only streams written with this
    /// [content type](StreamInfo::content_type).
    pub fn content_type(mut self, content_type: &str) -> Self {
        self.content_type = Some(content_type.to_owned());
        self
    }

    /// The order to list in (default [`StreamOrder::Object`]).
    pub fn order(mut self, order: StreamOrder) -> Self {
        self.order = order;
        self
    }

    /// Only streams after `cursor`, from [`StreamPage::next`]. Set the
    /// same filters and order as the listing it came from.
    pub fn after(mut self, cursor: &StreamCursor) -> Self {
        self.after = Some(cursor.clone());
        self
    }

    /// At most `limit` streams; the size of each [`Self::page`].
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// The `WHERE` clause and its values; with the cursor's condition if
    /// `paged`.
    fn filter(&self, paged: bool) -> Result<(String, Vec<Value>)> {
        let mut clauses = vec!["1".to_owned()];
        let mut values = Vec::new();
        if let Some(object) = &self.object {
            clauses.push("o.id = ?".to_owned());
            values.push(Value::Text(object.as_str().to_owned()));
        }
        if !self.names.is_empty() {
            clauses.push(format!(
                "s.name IN ({})",
                crate::index::query::marks(self.names.len())
            ));
            values.extend(self.names.iter().cloned().map(Value::Text));
        }
        if let Some(prefix) = &self.name_prefix {
            clauses.push("substr(s.name, 1, ?) = ?".to_owned());
            values.push(Value::Integer(prefix.chars().count() as i64));
            values.push(Value::Text(prefix.clone()));
        }
        if let Some(codec) = self.codec {
            clauses.push("s.codec = ?".to_owned());
            values.push(Value::Text(codec.to_sql()));
        }
        if let Some(codec) = self.not_codec {
            clauses.push("s.codec != ?".to_owned());
            values.push(Value::Text(codec.to_sql()));
        }
        if let Some(hash) = &self.content_hash {
            clauses.push("s.content_hash = ?".to_owned());
            values.push(Value::Blob(hash.to_vec()));
        }
        if let Some(content_type) = &self.content_type {
            clauses.push("s.content_type = ?".to_owned());
            values.push(Value::Text(content_type.clone()));
        }
        if let Some(cursor) = self.after.as_ref().filter(|_| paged) {
            if cursor.order != self.order {
                return Err(Error::Invalid(
                    "stream cursor from a listing in another order",
                ));
            }
            let key = [Value::Integer(cursor.oid), Value::Text(cursor.name.clone())];
            match (self.order, cursor.first_page) {
                (StreamOrder::Object, _) => clauses.push("(s.oid, s.name) > (?, ?)".to_owned()),
                (StreamOrder::Position, Some(page)) => {
                    clauses.push(
                        "(e.start_page IS NULL OR e.start_page > ?
                          OR (e.start_page = ? AND (s.oid, s.name) > (?, ?)))"
                            .to_owned(),
                    );
                    values.push(Value::Integer(page as i64));
                    values.push(Value::Integer(page as i64));
                }
                (StreamOrder::Position, None) => {
                    clauses.push("(e.start_page IS NULL AND (s.oid, s.name) > (?, ?))".to_owned());
                }
            }
            values.extend(key);
        }
        Ok((clauses.join(" AND "), values))
    }

    /// Runs the listing, handing each row to `visit` until it breaks.
    fn run(
        &self,
        limit: Option<usize>,
        mut visit: impl FnMut(Found) -> ControlFlow<()>,
    ) -> Result<()> {
        let (clause, mut values) = self.filter(true)?;
        let order = match self.order {
            StreamOrder::Object => "s.oid, s.name",
            StreamOrder::Position => "e.start_page IS NULL, e.start_page, s.oid, s.name",
        };
        values.push(Value::Integer(
            limit.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX)),
        ));
        let sql = format!(
            "SELECT o.id, s.name, s.oid, e.start_page, {INFO_COLUMNS}
             FROM nvlhd_streams s
             JOIN nvlhd_objects o ON o.oid = s.oid
             LEFT JOIN nvlhd_extents e ON e.sid = s.sid AND e.logical_page = 0
             WHERE {clause} ORDER BY {order} LIMIT ?"
        );
        let mut stmt = self.parts.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(values.iter()))?;
        while let Some(row) = rows.next()? {
            let found = Found {
                entry: StreamEntry {
                    object: row.get(0)?,
                    name: row.get(1)?,
                    info: stream::info_from_row(row, 4)?,
                },
                oid: row.get(2)?,
                first_page: row.get::<_, Option<i64>>(3)?.map(|page| page as u64),
            };
            if visit(found).is_break() {
                break;
            }
        }
        Ok(())
    }

    /// The matching streams, up to the limit.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a cursor from a listing in another order, or
    /// an index error.
    pub fn fetch(&self) -> Result<Vec<StreamEntry>> {
        let mut out = Vec::new();
        self.run(self.limit, |row| {
            out.push(row.entry);
            ControlFlow::Continue(())
        })?;
        Ok(out)
    }

    /// The first matching stream.
    ///
    /// # Errors
    ///
    /// As for [`Self::fetch`].
    pub fn first(&self) -> Result<Option<StreamEntry>> {
        let mut first = None;
        self.run(Some(1), |row| {
            first = Some(row.entry);
            ControlFlow::Break(())
        })?;
        Ok(first)
    }

    /// One page of [`Self::limit`] streams ([`STREAM_PAGE_SIZE`] if none is
    /// set, at least 1), and the cursor to the next page if there is one.
    ///
    /// # Errors
    ///
    /// As for [`Self::fetch`].
    pub fn page(&self) -> Result<StreamPage> {
        let size = self.limit.unwrap_or(STREAM_PAGE_SIZE).max(1);
        let mut entries = Vec::new();
        let mut last = None;
        let mut more = false;
        self.run(Some(size + 1), |row| {
            if entries.len() == size {
                more = true;
                return ControlFlow::Break(());
            }
            last = Some((row.oid, row.first_page));
            entries.push(row.entry);
            ControlFlow::Continue(())
        })?;
        let next = match (more, last, entries.last()) {
            (true, Some((oid, first_page)), Some(entry)) => Some(StreamCursor {
                order: self.order,
                first_page,
                oid,
                name: entry.name.clone(),
            }),
            _ => None,
        };
        Ok(StreamPage { entries, next })
    }

    /// Hands each matching stream (up to the limit) to `visit`, one row at
    /// a time, until it returns [`ControlFlow::Break`]: for listings too
    /// large to collect.
    ///
    /// # Errors
    ///
    /// As for [`Self::fetch`].
    pub fn for_each(&self, mut visit: impl FnMut(StreamEntry) -> ControlFlow<()>) -> Result<()> {
        self.run(self.limit, |row| visit(row.entry))
    }

    /// Counts and sizes over every matching stream (the limit and cursor
    /// do not apply).
    ///
    /// # Errors
    ///
    /// An index error.
    pub fn totals(&self) -> Result<StreamTotals> {
        let (clause, values) = self.filter(false)?;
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
