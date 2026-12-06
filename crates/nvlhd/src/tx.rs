//! The write transaction: [`Tx`].

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

use rusqlite::{Connection, params};

use crate::container::Container;
use crate::error::Result;
use crate::ids::{ObjectId, ObjectIdBuf};
use crate::page_crypto::PageBuf;
use crate::pages::PageSpan;
use crate::query::ReadCache;

/// One write transaction, from [`Container::transaction`] or
/// [`Container::write`].
///
/// Reads through it ([`ReadOps`](crate::ReadOps)) see its own writes.
/// Nothing reaches other handles until [`Tx::commit`]; dropping it without
/// committing rolls everything back, including the pages it wrote.
pub struct Tx<'c> {
    pub(crate) c: &'c Container,
    /// Pages freed by this transaction, released to `nvlhd_free` only when
    /// it is about to commit, so it never reuses them itself.
    pub(crate) freed: Vec<PageSpan>,
    pub(crate) small_freed: Vec<PageSpan>,
    /// Pages taken from the arena end, returned if the transaction fails.
    pub(crate) arena_taken: Vec<PageSpan>,
    /// Reusable page staging buffer for stream writes and page moves.
    pub(crate) scratch: Vec<PageBuf>,
    /// What the container's read cache has not caught up with yet.
    pending: RefCell<CachePatch>,
    /// Tag or collection links changed: readers' caches are stale on
    /// commit.
    links_changed: bool,
    /// Tags that lost a link in this transaction (`tid`s), for
    /// [`Tx::delete_orphaned_tags`].
    pub(crate) unlinked_tags: Vec<i64>,
    finished: bool,
}

/// How the read cache catches up with a transaction's writes.
pub(crate) enum CachePatch {
    /// Re-read the links of these objects (a deleted one drops out).
    Objects(HashSet<ObjectIdBuf>),
    /// Too much changed (a collection renamed, every tag cleared): reload.
    Reload,
}

impl Default for CachePatch {
    fn default() -> Self {
        Self::Objects(HashSet::new())
    }
}

impl CachePatch {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Objects(ids) if ids.is_empty())
    }

    /// Brings `cache` up to date with the index as `conn` sees it.
    pub(crate) fn apply(self, cache: &mut Option<ReadCache>, conn: &Connection) {
        let Some(loaded) = cache.as_mut() else {
            return;
        };
        let Self::Objects(ids) = self else {
            *cache = None;
            return;
        };
        for id in &ids {
            if loaded.refresh_object(conn, id).is_err() {
                *cache = None;
                return;
            }
        }
    }
}

impl<'c> Tx<'c> {
    pub(crate) fn begin(c: &'c Container) -> Result<Self> {
        c.conn().prepare_cached("BEGIN IMMEDIATE")?.execute([])?;
        Ok(Self {
            c,
            freed: Vec::new(),
            small_freed: Vec::new(),
            arena_taken: Vec::new(),
            scratch: Vec::new(),
            pending: RefCell::new(CachePatch::default()),
            links_changed: false,
            unlinked_tags: Vec::new(),
            finished: false,
        })
    }

    pub(crate) fn conn(&self) -> &'c Connection {
        self.c.conn()
    }

    /// Commits every write of the transaction. On error it is rolled back.
    pub fn commit(mut self) -> Result<()> {
        self.release_freed()?;
        // Stream pages must reach storage before the commit that references
        // them: the commit syncs only the log.
        self.c.reserve_index()?;
        self.c.core.order_data()?;
        self.conn().prepare_cached("COMMIT")?.execute([])?;
        self.finished = true;
        let pending = self.pending.take();
        if let Ok(mut cache) = self.c.cache.try_borrow_mut() {
            pending.apply(&mut cache, self.conn());
        }
        if self.links_changed {
            self.c.core.links_generation.fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }

    /// Rolls the transaction back, the same as dropping it.
    pub fn rollback(self) {}

    /// Notes that an object's tag or collection links changed.
    pub(crate) fn touched(&mut self, object: &ObjectId) {
        self.links_changed = true;
        if let CachePatch::Objects(ids) = self.pending.get_mut()
            && !ids.contains(object)
        {
            ids.insert(object.to_owned());
        }
    }

    /// Notes a change the read cache cannot patch in place.
    pub(crate) fn reload_cache(&mut self) {
        self.links_changed = true;
        *self.pending.get_mut() = CachePatch::Reload;
    }

    /// Brings the container's read cache up to this transaction's writes,
    /// so cached reads through it see them.
    pub(crate) fn sync_cache(&self) {
        if self.pending.borrow().is_empty() {
            return;
        }
        if let Ok(mut cache) = self.c.cache.try_borrow_mut() {
            self.pending.take().apply(&mut cache, self.conn());
        }
    }

    // ---- application settings -----------------------------------------

    /// Sets an application setting: a small key-value pair for the
    /// application's own use.
    pub fn set_app_setting(&mut self, key: &str, value: impl AsRef<[u8]>) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![key, value.as_ref()])?;
        Ok(())
    }

    /// Removes an application setting; returns whether it existed.
    pub fn delete_app_setting(&mut self, key: &str) -> Result<bool> {
        Ok(self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_app_settings WHERE key = ?1")?
            .execute(params![key])?
            > 0)
    }

    fn roll_back(&mut self) {
        let conn = self.conn();
        if !conn.is_autocommit() {
            let _ = conn
                .prepare_cached("ROLLBACK")
                .and_then(|mut stmt| stmt.execute([]));
        }
        // Rows the transaction changed are gone; drop the cache rather than
        // trust it.
        if let Ok(mut cache) = self.c.cache.try_borrow_mut() {
            *cache = None;
        }
        self.c.return_arena_pages(&self.arena_taken);
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.roll_back();
        }
    }
}
