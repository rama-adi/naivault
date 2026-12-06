//! The write transaction: [`Tx`].

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::Ordering;

use rusqlite::{Connection, params};

use crate::container::Container;
use crate::container::notify::ChangeSet;
use crate::container::read::LINKS_GENERATION_KEY;
use crate::crypto::page_crypto::PageBuf;
use crate::error::{Error, Result};
use crate::ids::{ObjectId, ObjectIdBuf};
use crate::index::query::ReadCache;
use crate::index::settings::{Setting, SettingValue};
use crate::pages::PageSpan;

/// How durable a commit is when [`Tx::commit`] returns: see
/// [`Tx::durability`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Durability {
    /// The commit is on stable storage when `commit` returns: the index log
    /// is synced. The default.
    #[default]
    Immediate,
    /// The commit skips syncing the index log, so a crash or power loss may
    /// lose it, and other commits since the last sync, but never leaves the
    /// container inconsistent: stream pages still reach storage before the
    /// commit that references them, and pages the commit frees are not
    /// reused until its log is synced. The next immediate commit,
    /// [`Container::sync`] or a clean close makes it durable.
    ///
    /// For many small commits where losing the last few on a crash is
    /// acceptable (thumbnails, view counts, UI state): it saves one sync per
    /// commit.
    Deferred,
}

/// One write transaction, from [`Container::transaction`] or
/// [`Container::write`].
///
/// Reads through it ([`ReadOps`](crate::ReadOps)) see its own writes.
/// Nothing reaches other handles until [`Tx::commit`]; dropping it without
/// committing rolls everything back, including the pages it wrote.
#[must_use = "a transaction rolls back unless committed"]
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
    /// What it changed, for subscribers; `None` without any.
    changes: Option<Box<ChangeSet>>,
    /// A raw statement that may write application tables was prepared.
    app_tables: Cell<bool>,
    durability: Durability,
    finished: bool,
}

/// Where a savepoint started in the transaction's own bookkeeping.
pub(crate) struct Mark {
    freed: usize,
    small_freed: usize,
    arena_taken: usize,
    unlinked_tags: usize,
    changes: Option<Box<ChangeSet>>,
    app_tables: bool,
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

/// The index log's sync level inside a transaction: SQLite does not sync
/// on commit, [`Tx::commit`] syncs the log itself unless the transaction
/// is [`Durability::Deferred`]. (SQLite refuses to change the level inside
/// a transaction, where [`Tx::durability`] is chosen.) Outside
/// transactions the connection is back at `FULL`.
const SYNC_IN_TX: &str = "PRAGMA synchronous = NORMAL";
const SYNC_OUTSIDE_TX: &str = "PRAGMA synchronous = FULL";

/// Puts the writer connection back at its sync level outside transactions.
fn restore_sync(conn: &Connection) {
    let _ = conn
        .prepare_cached(SYNC_OUTSIDE_TX)
        .and_then(|mut stmt| stmt.execute([]));
}

impl<'c> Tx<'c> {
    pub(crate) fn begin(c: &'c Container) -> Result<Self> {
        let conn = c.conn();
        conn.prepare_cached(SYNC_IN_TX)?.execute([])?;
        if let Err(error) = conn
            .prepare_cached("BEGIN IMMEDIATE")
            .and_then(|mut s| s.execute([]))
        {
            restore_sync(conn);
            return Err(error.into());
        }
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
            changes: c.hub.has_subscribers().then(Box::default),
            app_tables: Cell::new(false),
            durability: Durability::Immediate,
            finished: false,
        })
    }

    pub(crate) fn conn(&self) -> &'c Connection {
        self.c.conn()
    }

    /// Commits every write of the transaction. On error it is rolled back,
    /// except for an error syncing the log after the commit landed: then
    /// the writes are committed and visible but may not be durable.
    ///
    /// Once it returns, every handle sees the writes, and subscribers
    /// ([`Container::subscribe`]) get a [`Commit`](crate::Commit) of them.
    /// It is on stable storage unless the transaction chose
    /// [`Durability::Deferred`].
    ///
    /// # Errors
    ///
    /// I/O and index errors writing the stream pages, the index or its
    /// log; [`Error::Unsupported`] if the index outgrows the extents the
    /// superblock can map.
    pub fn commit(mut self) -> Result<()> {
        // Pages this commit frees, to hold back from reuse while a reader
        // snapshot may still read them or the commit is not durable.
        let freed: Vec<PageSpan> = self
            .freed
            .iter()
            .chain(&self.small_freed)
            .copied()
            .collect();
        self.release_freed()?;
        let notice = match self.changes.take() {
            Some(changes) => Some(changes.finish(self.conn(), self.app_tables.get())?),
            None => None,
        };
        if self.links_changed {
            self.conn()
                .prepare_cached(
                    "INSERT INTO nvlhd_settings (key, value) VALUES (?1, 1)
                     ON CONFLICT(key) DO UPDATE SET value = nvlhd_settings.value + 1",
                )?
                .execute([LINKS_GENERATION_KEY])?;
        }
        // Stream pages must reach storage before the commit that references
        // them: the commit syncs only the log.
        self.c.reserve_index()?;
        self.c.core.order_data()?;
        self.conn().prepare_cached("COMMIT")?.execute([])?;
        self.finished = true;
        restore_sync(self.conn());
        let core = &self.c.core;
        let hub = &self.c.hub;
        hub.committed(core, &freed);
        let synced = match self.durability {
            Durability::Deferred => {
                hub.hold_unsynced(core, &freed);
                Ok(())
            }
            // The log sync makes every earlier deferred commit durable too.
            Durability::Immediate => {
                crate::index::toc_vfs::sync_wal(core).map(|()| hub.synced(core))
            }
        };
        if synced.is_err() {
            // Committed and visible, but maybe not durable: keep its pages
            // out of reach as for a deferred commit.
            hub.hold_unsynced(core, &freed);
        }
        let pending = self.pending.take();
        if let Ok(mut cache) = self.c.cache.try_borrow_mut() {
            pending.apply(&mut cache, self.conn());
        }
        if self.links_changed {
            core.links_generation.fetch_add(1, Ordering::AcqRel);
        }
        if let Some(notice) = notice.filter(|notice| !notice.is_empty()) {
            hub.publish(&notice);
        }
        synced
    }

    /// How durable [`Self::commit`] makes this transaction: see
    /// [`Durability`]. The default is [`Durability::Immediate`].
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # use nvlhd::Durability;
    /// # fn f(c: &mut Container, id: &ObjectId) -> nvlhd::Result<()> {
    /// c.write(|tx| {
    ///     tx.durability(Durability::Deferred); // a crash may lose this, never corrupts
    ///     tx.put_meta(id, "last_viewed", b"1700000000", Codec::None)
    /// })?;
    /// c.sync()?; // later: everything committed so far is durable
    /// # Ok(()) }
    /// ```
    pub fn durability(&mut self, durability: Durability) {
        self.durability = durability;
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
    ///
    /// # Errors
    ///
    /// Whatever `body` returns (after rolling back to the savepoint); an
    /// index error setting, releasing or rolling back the savepoint.
    pub fn savepoint<T>(&mut self, body: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.try_savepoint(body)
    }

    /// [`Self::savepoint`] for a body that returns its own error type `E`,
    /// like [`Container::try_write`](crate::Container::try_write).
    ///
    /// # Errors
    ///
    /// As for [`Self::savepoint`], converted into `E`.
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
            changes: self.changes.clone(),
            app_tables: self.app_tables.get(),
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
        self.changes = mark.changes;
        self.app_tables.set(mark.app_tables);
        // Pages taken from the arena end since are referenced by nothing:
        // free them on commit. They stay in `arena_taken`, which returns
        // them if the whole transaction rolls back instead.
        let taken = self.arena_taken[mark.arena_taken..].to_vec();
        self.freed.extend(taken);
        self.reload_cache();
        Ok(())
    }

    /// What the transaction changed so far, if anyone subscribes.
    pub(crate) fn changes(&mut self) -> Option<&mut ChangeSet> {
        self.changes.as_deref_mut()
    }

    /// Notes that a raw statement may write application tables.
    pub(crate) fn wrote_app_tables(&self) {
        self.app_tables.set(true);
    }

    /// Notes that an object's tag or collection links changed.
    pub(crate) fn touched(&mut self, object: &ObjectId) {
        if let Some(changes) = self.changes() {
            changes.links(object);
        }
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

    /// Sets an application setting to `value`, anything that converts into
    /// the setting's type (`&str` for a `String` setting): see [`Setting`].
    ///
    /// ```no_run
    /// # use nvlhd::Setting;
    /// const THEME: Setting<String> = Setting::new("ui.theme");
    /// # fn f(tx: &mut nvlhd::Tx<'_>) -> nvlhd::Result<()> {
    /// tx.set_setting(THEME, "dark")?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn set_setting<T: SettingValue>(
        &mut self,
        setting: Setting<'_, T>,
        value: impl Into<T>,
    ) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![setting.key(), value.into().to_setting()])?;
        if let Some(changes) = self.changes() {
            changes.settings = true;
        }
        Ok(())
    }

    /// Removes an application setting; returns whether it was set.
    ///
    /// # Errors
    ///
    /// Index errors.
    pub fn delete_setting<T>(&mut self, setting: Setting<'_, T>) -> Result<bool> {
        let deleted = self
            .conn()
            .prepare_cached("DELETE FROM nvlhd_app_settings WHERE key = ?1")?
            .execute(params![setting.key()])?
            > 0;
        if deleted && let Some(changes) = self.changes() {
            changes.settings = true;
        }
        Ok(deleted)
    }

    fn roll_back(&mut self) {
        let conn = self.conn();
        if !conn.is_autocommit() {
            let _ = conn
                .prepare_cached("ROLLBACK")
                .and_then(|mut stmt| stmt.execute([]));
        }
        restore_sync(conn);
        // Rows the transaction changed are gone; drop the cache rather than
        // trust it.
        if let Ok(mut cache) = self.c.cache.try_borrow_mut() {
            *cache = None;
        }
        self.c.return_arena_pages(&self.arena_taken);
    }
}

impl fmt::Debug for Tx<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tx")
            .field("storage", &self.c.core.storage)
            .field("durability", &self.durability)
            .field("savepoints", &self.savepoints)
            .field("tracking_changes", &self.changes.is_some())
            .finish_non_exhaustive()
    }
}

impl Container {
    /// Makes every commit so far durable, including those made with
    /// [`Durability::Deferred`]: syncs the index log and the file.
    ///
    /// # Errors
    ///
    /// [`Error::ReadOnly`] on a read-only container; an I/O error syncing.
    pub fn sync(&self) -> Result<()> {
        self.require_writable()?;
        crate::index::toc_vfs::sync_wal(&self.core)?;
        self.core.sync()?;
        self.hub.synced(&self.core);
        Ok(())
    }
}

impl Drop for Tx<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.roll_back();
        }
    }
}
