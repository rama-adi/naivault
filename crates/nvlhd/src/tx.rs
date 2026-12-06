//! The write transaction: [`Tx`].

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

use rusqlite::{Connection, params};

use crate::container::Container;
use crate::error::{Error, Result};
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
    /// Open savepoints, for naming the next one.
    savepoints: u32,
    finished: bool,
}

/// Where a savepoint started in the transaction's own bookkeeping.
pub(crate) struct Mark {
    freed: usize,
    small_freed: usize,
    arena_taken: usize,
    unlinked_tags: usize,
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
            savepoints: 0,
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

    /// Runs `body` as a nested transaction: if it fails, only what it did
    /// is rolled back and the transaction carries on. For importing a batch
    /// in one commit while skipping the items that fail:
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # fn f(c: &mut Container, files: &[(&str, Vec<u8>)]) -> nvlhd::Result<()> {
    /// let mut skipped = Vec::new();
    /// c.write(|tx| {
    ///     for (name, png) in files {
    ///         let imported = tx.savepoint(|tx| {
    ///             let id = tx.create_object("image/png")?;
    ///             tx.write_stream(&id, "image").bytes(png, Codec::None)?;
    ///             Ok(id)
    ///         });
    ///         if let Err(error) = imported {
    ///             skipped.push((name, error)); // the rest of the batch still commits
    ///         }
    ///     }
    ///     Ok(())
    /// })?;
    /// # Ok(()) }
    /// ```
    ///
    /// Savepoints nest. For a body with its own error type, see
    /// [`Self::try_savepoint`].
    pub fn savepoint<T>(&mut self, body: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.try_savepoint(body)
    }

    /// [`Self::savepoint`] for a body that returns its own error type `E`,
    /// like [`Container::try_write`](crate::Container::try_write).
    pub fn try_savepoint<T, E: From<Error>>(
        &mut self,
        body: impl FnOnce(&mut Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mark = self.begin_savepoint()?;
        match body(self) {
            Ok(value) => {
                self.release_savepoint()?;
                Ok(value)
            }
            Err(error) => {
                self.rollback_savepoint(mark)?;
                Err(error)
            }
        }
    }

    fn savepoint_name(&self) -> String {
        format!("nvlhd_sp{}", self.savepoints)
    }

    pub(crate) fn begin_savepoint(&mut self) -> Result<Mark> {
        self.savepoints += 1;
        let name = self.savepoint_name();
        if let Err(error) = self.conn().execute_batch(&format!("SAVEPOINT {name}")) {
            self.savepoints -= 1;
            return Err(error.into());
        }
        Ok(Mark {
            freed: self.freed.len(),
            small_freed: self.small_freed.len(),
            arena_taken: self.arena_taken.len(),
            unlinked_tags: self.unlinked_tags.len(),
        })
    }

    pub(crate) fn release_savepoint(&mut self) -> Result<()> {
        let name = self.savepoint_name();
        self.savepoints -= 1;
        self.conn().execute_batch(&format!("RELEASE {name}"))?;
        Ok(())
    }

    /// Undoes everything since `mark`: the index rows through SQLite, and
    /// this transaction's page bookkeeping by hand.
    pub(crate) fn rollback_savepoint(&mut self, mark: Mark) -> Result<()> {
        let name = self.savepoint_name();
        self.savepoints -= 1;
        self.conn()
            .execute_batch(&format!("ROLLBACK TO {name}; RELEASE {name}"))?;
        // Pages freed since are referenced again by the restored rows.
        self.freed.truncate(mark.freed);
        self.small_freed.truncate(mark.small_freed);
        self.unlinked_tags.truncate(mark.unlinked_tags);
        // Pages taken from the arena end since are referenced by nothing:
        // free them on commit. They stay in `arena_taken`, which returns
        // them if the whole transaction rolls back instead.
        let taken = self.arena_taken[mark.arena_taken..].to_vec();
        self.freed.extend(taken);
        self.reload_cache();
        Ok(())
    }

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
