//! Opening, creating and closing a container; key slots, backups, schema
//! migrations and concurrent in-process [`Reader`] handles.

use std::cell::{Cell, RefCell};
use std::fs::{File, OpenOptions as FsOpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::ids::AppId;
use crate::lock::{self, LockStrategy, LockToken};
use crate::keys::Enroller;
use crate::options::{Header, InitialKeys, Options};
use crate::page_crypto::{KEY_LEN, PAGE_SIZE, PageBuf, PageCodec};
use crate::pages::{ARENA_START, Core, PageSpan, Slot};
use crate::query::ReadCache;
use crate::read::ReadOps;
use crate::superblock::{
    FEATURE_INCOMPLETE, KdfParams, KeySlot, KeySlots, KeySpec, SlotData, SlotId, SlotKind,
    Superblock, TocMap,
};
use crate::sys::sync_dir;
use crate::tx::Tx;
use crate::{recover, toc, toc_vfs};

/// One step of an application's schema, with a name that stays the same
/// once it ships: see [`Container::migrate`] and
/// [`Options::migrations`](crate::Options::migrations).
///
/// ```
/// use nvlhd::Migration;
/// const MIGRATIONS: &[Migration] = &[
///     Migration::new("albums table", |tx| {
///         tx.raw_execute_batch("CREATE TABLE albums (id TEXT PRIMARY KEY, title TEXT)")
///     }),
///     Migration::new("album covers", |tx| {
///         tx.raw_execute_batch("ALTER TABLE albums ADD COLUMN cover TEXT")
///     }),
/// ];
/// ```
#[derive(Clone, Copy)]
pub struct Migration {
    name: &'static str,
    run: fn(&mut Tx<'_>) -> Result<()>,
}

impl Migration {
    /// A step called `name`. The container records the names it ran, and
    /// refuses to open ([`Error::MigrationMismatch`]) if a step it already
    /// ran was later renamed, reordered or removed.
    pub const fn new(name: &'static str, run: fn(&mut Tx<'_>) -> Result<()>) -> Self {
        Self { name, run }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

impl std::fmt::Debug for Migration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Migration").field(&self.name).finish()
    }
}

/// Where the application's schema version is kept.
const SCHEMA_VERSION_KEY: &str = "app_schema_version";
/// Where the names of the migrations that ran are kept, one per line.
const SCHEMA_NAMES_KEY: &str = "app_schema_migrations";

/// Space use and fragmentation, from [`ReadOps::stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContainerStats {
    pub file_size: u64,
    pub arena_pages: u64,
    pub index_mapped_pages: u64,
    pub index_used_pages: u64,
    pub stream_pages: u64,
    pub small_segment_pages: u64,
    pub small_free_pages: u64,
    pub free_pages: u64,
    pub objects: u64,
    pub streams: u64,
    pub wal_bytes: u64,
}

impl ContainerStats {
    /// The share of the arena that is free (`0.0..=1.0`): a hint for when
    /// to [`Container::compact`].
    pub fn fragmentation(&self) -> f64 {
        if self.arena_pages == 0 {
            return 0.0;
        }
        (self.free_pages + self.small_free_pages) as f64 / self.arena_pages as f64
    }
}

/// Makes a container's [`Core`] openable by SQLite under a unique name for
/// as long as any connection to it may exist: the container's own and
/// every [`Reader`]'s. The last one to go unregisters it.
pub(crate) struct VfsName(String);

impl VfsName {
    fn register(core: Arc<Core>) -> Result<Arc<Self>> {
        Ok(Arc::new(Self(toc_vfs::register(core)?)))
    }

    fn connect(&self, writable: bool) -> Result<Connection> {
        let flags = if writable {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
        };
        Ok(Connection::open_with_flags_and_vfs(
            &self.0,
            flags,
            toc_vfs::VFS_NAME,
        )?)
    }
}

impl Drop for VfsName {
    fn drop(&mut self) {
        toc_vfs::unregister(&self.0);
    }
}

/// An open container: the only handle that writes.
///
/// Every write and maintenance method takes `&mut self`, so the borrow
/// checker rules out a write starting while another is open. Reads come
/// from [`ReadOps`], which [`Reader`] and [`Tx`] implement too.
pub struct Container {
    conn: Option<Connection>,
    pub(crate) core: Arc<Core>,
    vfs: Arc<VfsName>,
    lock: Arc<LockToken>,
    pub(crate) cache: RefCell<Option<ReadCache>>,
    /// A rolled-back write left pages this session could not return to the
    /// free list; the container then closes unclean so the next open
    /// rebuilds the free lists.
    pub(crate) leaked_pages: Cell<bool>,
    /// The key slot this session's credentials unlocked.
    unlocked_slot: Option<SlotId>,
    /// Created in this session rather than opened.
    created: bool,
}

/// A concurrent, read-only, `Send` handle on an open container, from
/// [`Container::reader`]. It shares the container's page layer and log, so
/// it sees each commit as it lands, while the container keeps writing on
/// another thread. Reads come from [`ReadOps`].
pub struct Reader {
    conn: Option<Connection>,
    pub(crate) core: Arc<Core>,
    _vfs: Arc<VfsName>,
    _lock: Arc<LockToken>,
    /// The read cache and the links generation it was loaded at.
    pub(crate) cache: RefCell<Option<(u64, ReadCache)>>,
}

const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<Container>();
    assert_send::<Reader>();
    assert_send::<crate::StreamReader>();
};

/// The newer valid superblock of the two slots.
pub(crate) fn read_superblocks(file: &File) -> Result<(Superblock, Slot, Vec<u8>)> {
    let mut best: Option<(Superblock, Slot, Vec<u8>)> = None;
    let mut corrupt = None;
    for slot in Slot::BOTH {
        // A short read leaves zeros, which fail to decode.
        let read = crate::superblock::read_slot(slot.index(), |buf, at| {
            crate::sys::pread(file, buf, at).map(drop)
        });
        match read {
            Ok((sb, raw)) => {
                if best
                    .as_ref()
                    .is_none_or(|(current, _, _)| sb.generation > current.generation)
                {
                    best = Some((sb, slot, raw));
                }
            }
            Err(Error::NotContainer) => {}
            Err(error) => corrupt = Some(error),
        }
    }
    match (best, corrupt) {
        (Some(best), _) => Ok(best),
        (None, Some(error)) => Err(error),
        (None, None) => Err(Error::NotContainer),
    }
}

pub(crate) fn header_of(sb: &Superblock) -> Header {
    Header {
        app_id: AppId::from_bytes(sb.app_id),
        slots: sb.key_slots.infos(),
        incomplete: sb.required_features & FEATURE_INCOMPLETE != 0,
        clean: sb.clean,
    }
}

pub(crate) fn stats_on(core: &Core, conn: &Connection) -> Result<ContainerStats> {
    let file_size = core.file_len()?;
    let (arena_end, index_mapped_pages) = {
        let state = core.state()?;
        (state.arena_end, state.sb.toc_map.capacity_pages())
    };
    let count = |sql: &str| -> Result<u64> {
        let value: i64 = conn.prepare_cached(sql)?.query_row([], |row| row.get(0))?;
        Ok(value.max(0) as u64)
    };
    let wal_bytes = core
        .shared_wal
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|w| w.read().ok().map(|s| s.len() as u64))
        })
        .unwrap_or(0);
    Ok(ContainerStats {
        file_size,
        arena_pages: arena_end.saturating_sub(ARENA_START),
        index_mapped_pages,
        index_used_pages: count("PRAGMA page_count")?,
        stream_pages: count(
            "SELECT COALESCE(SUM(e.page_count), 0)
             FROM nvlhd_extents e JOIN nvlhd_streams s ON s.sid = e.sid
             WHERE s.placement = 0",
        )?,
        small_segment_pages: count(
            "SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_small_segments",
        )?,
        small_free_pages: count("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_small_free")?,
        free_pages: count("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_free")?,
        objects: count("SELECT COUNT(*) FROM nvlhd_objects")?,
        streams: count("SELECT COUNT(*) FROM nvlhd_streams")?,
        wal_bytes,
    })
}

/// The application schema version: 0 before the first migration.
pub(crate) fn schema_version_on(conn: &Connection) -> Result<u32> {
    let stored: Option<Vec<u8>> = conn
        .prepare_cached("SELECT value FROM nvlhd_settings WHERE key = ?1")?
        .query_row(params![SCHEMA_VERSION_KEY], |row| row.get(0))
        .optional()?;
    // Containers written before the version moved out of the application's
    // own settings.
    let stored = match stored {
        Some(value) => Some(value),
        None => crate::model::app_setting_on(conn, SCHEMA_VERSION_KEY)?,
    };
    let Some(value) = stored else {
        return Ok(0);
    };
    std::str::from_utf8(&value)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| Error::corrupt("application schema version"))
}

/// The names of the migrations that ran, in order (empty for containers
/// from before names were kept).
fn schema_names_on(conn: &Connection) -> Result<Vec<String>> {
    let stored: Option<Vec<u8>> = conn
        .prepare_cached("SELECT value FROM nvlhd_settings WHERE key = ?1")?
        .query_row(params![SCHEMA_NAMES_KEY], |row| row.get(0))
        .optional()?;
    let Some(stored) = stored else {
        return Ok(Vec::new());
    };
    let text = String::from_utf8(stored).map_err(|_| Error::corrupt("migration names"))?;
    Ok(text.lines().map(str::to_owned).collect())
}

fn set_schema_version_on(conn: &Connection, version: u32, ran: &[Migration]) -> Result<()> {
    let names: Vec<&str> = ran.iter().map(|step| step.name).collect();
    let mut upsert = conn.prepare_cached(
        "INSERT INTO nvlhd_settings (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
    )?;
    upsert.execute(params![SCHEMA_VERSION_KEY, version.to_string().as_bytes()])?;
    upsert.execute(params![SCHEMA_NAMES_KEY, names.join("\n").as_bytes()])?;
    conn.prepare_cached("DELETE FROM nvlhd_app_settings WHERE key = ?1")?
        .execute(params![SCHEMA_VERSION_KEY])?;
    Ok(())
}

impl Container {
    /// How to create or open a container: see [`Options`].
    pub fn options<'a>() -> Options<'a> {
        Options::new()
    }

    /// An unprotected container in a fresh temporary folder, for tests
    /// (the `test-util` feature). See [`TempContainer`](crate::testing::TempContainer).
    ///
    /// # Errors
    /// Whatever creating the folder or container returns.
    #[cfg(feature = "test-util")]
    pub fn temp() -> Result<crate::testing::TempContainer> {
        crate::testing::TempContainer::new()
    }

    /// The plaintext superblock of the container at `path`: its app id, key
    /// slots and flags, readable without a key.
    pub fn peek(path: impl AsRef<Path>) -> Result<Header> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|e| Error::io_at(path, e))?;
        let (sb, _, _) = read_superblocks(&file)?;
        Ok(header_of(&sb))
    }

    /// Whether `path` is an NVLHD container (`false` if it does not exist).
    /// A container this build cannot read, or a damaged one, still is one.
    pub fn is_container(path: impl AsRef<Path>) -> Result<bool> {
        let path = path.as_ref();
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(Error::io_at(path, error)),
        };
        match read_superblocks(&file) {
            Ok(_) | Err(Error::Corrupt(_) | Error::Unsupported(_)) => Ok(true),
            Err(Error::NotContainer) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Deletes the container at `path` and the files it keeps next to
    /// itself (its write-ahead log and journal). Missing files are fine, so
    /// this also cleans up after an interrupted create.
    ///
    /// # Errors
    ///
    /// [`Error::Locked`] while a handle, in this or another process, has
    /// the container open; [`Error::Io`] if a file cannot be removed.
    pub fn remove(path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        match File::open(path) {
            Ok(file) => {
                if crate::lock::lockfile_path(path).exists() {
                    return Err(Error::Locked);
                }
                // Only to check that nobody has it open; released before
                // deleting, which Windows refuses on an open file.
                drop(crate::lock::acquire(&file, path, true, LockStrategy::OsLock)?);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io_at(path, error)),
        }
        let sidecars = ["-wal", "-journal"].map(|suffix| crate::pages::sidecar_path(path, suffix));
        for file in sidecars.iter().map(PathBuf::as_path).chain([path]) {
            match std::fs::remove_file(file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(Error::io_at(file, error));
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(crate) fn create_with(path: &Path, options: &Options<'_>) -> Result<Self> {
        let keys = options.initial_keys()?;
        let (vault_key, key_slots) = match &keys {
            InitialKeys::Unprotected => {
                let key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
                let slots = KeySlots::from_single(KeySlot::unprotected(&key));
                (key, slots)
            }
            InitialKeys::Existing(vault_key, slot) => {
                if let SlotData::Open { vault_key: stored } = &slot.0
                    && **stored != **vault_key
                {
                    return Err(Error::Invalid("the unprotected key slot holds another key"));
                }
                (vault_key.clone(), KeySlots::from_single(slot.clone()))
            }
            InitialKeys::Protected(..) => {
                let key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
                let slots = keys.specs(|specs| KeySlots::from_specs(&key, specs))?;
                (key, slots)
            }
        };
        let file = FsOpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| Error::io_at(path, e))?;
        let lock = match lock::acquire_waiting(
            &file,
            path,
            true,
            options.lock_strategy(),
            options.lock_timeout,
        ) {
            Ok(lock) => lock,
            Err(error) => {
                let _ = std::fs::remove_file(path);
                return Err(error);
            }
        };
        let sb = Superblock {
            required_features: if options.incomplete {
                FEATURE_INCOMPLETE
            } else {
                0
            },
            compat_features: 0,
            container_uuid: *uuid::Uuid::new_v4().as_bytes(),
            app_id: options.app_id.unwrap_or(AppId::GENERIC).to_bytes(),
            generation: 1,
            key_epoch: 1,
            clean: false,
            key_slots,
            wal_extent: None,
            toc_map: TocMap::default(),
        };
        let wal_location = options.wal_location(false);
        let created = (|| {
            file.set_len(ARENA_START * PAGE_SIZE as u64)?;
            let encoded = sb.encode(&vault_key)?;
            crate::superblock::write_slot(Slot::First.index(), &encoded, |bytes, at| {
                crate::sys::pwrite(&file, bytes, at)
            })?;
            crate::sys::sync_file(&file, options.sync)?;
            sync_dir(path, options.sync)?;
            let codec = PageCodec::new(sb.container_uuid, &vault_key, sb.key_epoch)?;
            let core = Arc::new(Core::new(
                file,
                path.to_path_buf(),
                codec,
                true,
                options.sync,
                options.io,
                wal_location,
                sb,
                Slot::First,
                ARENA_START,
                ARENA_START,
            ));
            let mut container = Self::attach(core, lock, true)?;
            container.created = true;
            toc::create(container.conn(), &container.core)?;
            Ok(container)
        })();
        if created.is_err() {
            let _ = Self::remove(path);
        }
        created
    }

    pub(crate) fn open_with(path: &Path, options: &Options<'_>, writable: bool) -> Result<Self> {
        let file = FsOpenOptions::new()
            .read(true)
            .write(writable)
            .open(path)
            .map_err(|e| Error::io_at(path, e))?;
        let (sb, slot, raw) = read_superblocks(&file)?;
        if let Some(expected) = options.app_id {
            let found = AppId::from_bytes(sb.app_id);
            if found != expected {
                return Err(Error::AppIdMismatch { expected, found });
            }
        }
        if sb.required_features & FEATURE_INCOMPLETE != 0 && !options.incomplete {
            return Err(Error::Incomplete);
        }
        let unlocked = sb.key_slots.unlock(&options.unlock_request())?;
        let vault_key = &unlocked.vault_key;
        Superblock::verify(&raw, vault_key)?;
        let lock = lock::acquire_waiting(
            &file,
            path,
            writable,
            options.lock_strategy(),
            options.lock_timeout,
        )?;
        let was_clean = sb.clean;
        let file_pages = file.metadata()?.len().div_ceil(PAGE_SIZE as u64);
        let toc_end = sb.toc_map.end_page();
        let wal_end = sb.wal_extent.map_or(0, PageSpan::end);
        let write_epoch = if writable {
            sb.key_epoch
                .checked_add(1)
                .ok_or(Error::Unsupported("key epoch"))?
        } else {
            sb.key_epoch
        };
        let wal_location = options.wal_location(sb.wal_extent.is_some());
        let codec = PageCodec::new(sb.container_uuid, vault_key, write_epoch)?;
        let core = Arc::new(Core::new(
            file,
            path.to_path_buf(),
            codec,
            writable,
            options.sync,
            options.io,
            wal_location,
            sb.clone(),
            slot,
            file_pages.max(toc_end).max(wal_end).max(ARENA_START),
            file_pages,
        ));
        if writable {
            let mut state = core.state()?;
            let mut next = state.sb.clone();
            next.key_epoch = write_epoch;
            next.clean = false;
            core.commit_superblock(&mut state, next)?;
        }
        let mut container = Self::attach(core, lock, writable)?;
        container.unlocked_slot = unlocked.slot;
        toc::check_version(container.conn())?;
        if writable {
            if was_clean {
                recover::settle_arena_end(&container)?;
            } else {
                recover::reconcile(&container)?;
            }
        }
        if let (Some(target), Some(password), Some(id), true) =
            (options.upgrade_kdf, unlocked.password, unlocked.slot, writable)
        {
            container.upgrade_password_slot(id, password, target)?;
        }
        Ok(container)
    }

    fn attach(core: Arc<Core>, lock: Arc<LockToken>, writable: bool) -> Result<Self> {
        let vfs = VfsName::register(core.clone())?;
        let conn = vfs.connect(writable)?;
        let container = Self {
            conn: Some(conn),
            core,
            vfs,
            lock,
            cache: RefCell::new(None),
            leaked_pages: Cell::new(false),
            unlocked_slot: None,
            created: false,
        };
        toc::configure(container.conn(), writable)?;
        Ok(container)
    }

    /// A concurrent read-only handle that can move to another thread. See
    /// [`Reader`].
    pub fn reader(&self) -> Result<Reader> {
        let conn = self.vfs.connect(false)?;
        toc::configure_reader(&conn)?;
        self.core.active_readers.fetch_add(1, Ordering::AcqRel);
        Ok(Reader {
            conn: Some(conn),
            core: self.core.clone(),
            _vfs: self.vfs.clone(),
            _lock: self.lock.clone(),
            cache: RefCell::new(None),
        })
    }

    pub(crate) fn conn(&self) -> &Connection {
        self.conn
            .as_ref()
            .expect("container connection is open until drop")
    }

    /// Whether the container was opened for writing.
    pub fn is_writable(&self) -> bool {
        self.core.writable
    }

    pub(crate) fn require_writable(&self) -> Result<()> {
        if self.core.writable {
            Ok(())
        } else {
            Err(Error::ReadOnly)
        }
    }

    // ---- transactions -------------------------------------------------

    /// Starts a write transaction. Nothing it writes is visible to other
    /// handles until [`Tx::commit`]; dropping it uncommitted rolls back.
    pub fn transaction(&mut self) -> Result<Tx<'_>> {
        self.require_writable()?;
        Tx::begin(self)
    }

    /// Runs `body` in one transaction and commits it if `body` succeeds:
    /// every stream, index row and freed page commits together or not at
    /// all. An error (or a panic) rolls everything back.
    ///
    /// For a body that returns your own error type, see [`Self::try_write`].
    pub fn write<T>(&mut self, body: impl FnOnce(&mut Tx<'_>) -> Result<T>) -> Result<T> {
        self.try_write(body)
    }

    /// [`Self::write`] for a body that returns its own error type `E`; nvlhd
    /// errors convert into it, so `?` works on both inside the body.
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// #[derive(Debug)]
    /// enum AppError { Nvlhd(nvlhd::Error), TooBig }
    /// impl From<nvlhd::Error> for AppError {
    ///     fn from(e: nvlhd::Error) -> Self { Self::Nvlhd(e) }
    /// }
    ///
    /// fn import(c: &mut Container, png: &[u8]) -> Result<nvlhd::ObjectIdBuf, AppError> {
    ///     c.try_write(|tx| {
    ///         if png.len() > 64 << 20 {
    ///             return Err(AppError::TooBig); // rolls back
    ///         }
    ///         let id = tx.create_object("image/png")?;
    ///         tx.write_stream(&id, "image").bytes(png, Codec::None)?;
    ///         Ok(id)
    ///     })
    /// }
    /// ```
    pub fn try_write<T, E: From<Error>>(
        &mut self,
        body: impl FnOnce(&mut Tx<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let mut tx = self.transaction()?;
        let value = body(&mut tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Maps index space for the pages the open transaction will commit.
    pub(crate) fn reserve_index(&self) -> Result<()> {
        let pages: i64 = self
            .conn()
            .prepare_cached("PRAGMA page_count")?
            .query_row([], |row| row.get(0))?;
        self.core.reserve_toc(pages as u64)
    }

    /// After a rollback: pages a transaction took from the arena end are
    /// referenced by nothing. Give them back to the free list.
    pub(crate) fn return_arena_pages(&self, ranges: &[PageSpan]) {
        if ranges.is_empty() {
            return;
        }
        let returned = (|| -> Result<()> {
            self.conn().prepare_cached("BEGIN IMMEDIATE")?.execute([])?;
            for &span in ranges {
                crate::allocator::insert_free(self.conn(), span)?;
            }
            self.conn().prepare_cached("COMMIT")?.execute([])?;
            Ok(())
        })();
        if returned.is_err() {
            if !self.conn().is_autocommit() {
                let _ = self
                    .conn()
                    .prepare_cached("ROLLBACK")
                    .and_then(|mut s| s.execute([]));
            }
            self.leaked_pages.set(true);
        }
    }

    /// Runs the application's schema migrations: `steps[n]` takes the
    /// schema from version `n` to `n + 1`, each in its own transaction that
    /// also records the new version and the step's name. Returns how many
    /// ran. [`Options::migrations`](crate::Options::migrations) runs them
    /// on every open instead.
    ///
    /// # Errors
    /// - [`Error::SchemaTooNew`]: the container ran more steps than `steps`
    ///   has (an older build opening a newer container).
    /// - [`Error::SchemaTooOld`]: steps are due but the container is open
    ///   read-only.
    /// - [`Error::MigrationMismatch`]: a step the container already ran has
    ///   another name here.
    /// - [`Error::Invalid`]: two steps share a name.
    /// - Whatever a step returns; earlier steps stay applied, so fixing the
    ///   step and opening again resumes there.
    pub fn migrate(&mut self, steps: &[Migration]) -> Result<u32> {
        let target =
            u32::try_from(steps.len()).map_err(|_| Error::Invalid("too many migrations"))?;
        if steps.is_empty() {
            return Ok(0);
        }
        let mut seen = std::collections::HashSet::new();
        if !steps.iter().all(|step| seen.insert(step.name)) {
            return Err(Error::Invalid("two migrations share a name"));
        }
        let from = self.app_schema_version()?;
        if from > target {
            return Err(Error::SchemaTooNew {
                found: from,
                supported: target,
            });
        }
        let ran = schema_names_on(self.conn())?;
        for (version, (step, name)) in (0..).zip(steps.iter().zip(&ran)) {
            if step.name != name {
                return Err(Error::MigrationMismatch {
                    version,
                    expected: step.name.to_owned(),
                    found: name.clone(),
                });
            }
        }
        if from == target {
            return Ok(0);
        }
        if !self.is_writable() {
            return Err(Error::SchemaTooOld {
                found: from,
                required: target,
            });
        }
        for (version, step) in (from..).zip(&steps[from as usize..]) {
            self.write(|tx| {
                (step.run)(tx)?;
                set_schema_version_on(tx.conn(), version + 1, &steps[..=version as usize])
            })?;
        }
        Ok(target - from)
    }

    // ---- superblock ---------------------------------------------------

    fn update_superblock<T>(
        &mut self,
        change: impl FnOnce(&mut Superblock) -> Result<T>,
    ) -> Result<T> {
        self.require_writable()?;
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        let value = change(&mut sb)?;
        self.core.commit_superblock(&mut state, sb)?;
        Ok(value)
    }

    /// Marks the container complete: a conversion created with
    /// [`Options::incomplete`] has finished.
    pub fn mark_complete(&mut self) -> Result<()> {
        self.update_superblock(|sb| {
            sb.required_features &= !FEATURE_INCOMPLETE;
            Ok(())
        })
    }

    /// Marks the container incomplete: it then opens only with
    /// [`Options::incomplete`].
    pub fn mark_incomplete(&mut self) -> Result<()> {
        self.update_superblock(|sb| {
            sb.required_features |= FEATURE_INCOMPLETE;
            Ok(())
        })
    }

    /// Adds a key slot to a protected container: another password, a
    /// recovery or raw key, a custom slot. They all unlock the same key.
    /// Returns its id.
    ///
    /// # Errors
    /// [`Error::Invalid`] when the container is unprotected (use
    /// [`Self::set_keys`]) or all 16 slots are in use.
    pub fn add_key_slot(&mut self, spec: KeySpec<'_>) -> Result<SlotId> {
        let vault_key = Zeroizing::new(*self.core.codec.vault_key());
        self.update_superblock(|sb| sb.key_slots.add(&vault_key, &spec))
    }

    /// Makes a custom key slot with `enroller` (a security key, Touch ID)
    /// and adds it. Returns its id.
    ///
    /// # Errors
    /// [`Error::Unlocker`] if enrolling fails; see [`Self::add_key_slot`].
    pub fn enroll(&mut self, enroller: &dyn Enroller) -> Result<SlotId> {
        let tag = enroller.tag();
        let slot = self
            .core
            .state()?
            .sb
            .key_slots
            .next_id()
            .ok_or(Error::Invalid(
                "an unprotected container has no key slots to add to; use set_keys",
            ))?;
        let (kek, metadata) = enroller
            .enroll()
            .map_err(|source| Error::Unlocker { slot, tag, source })?;
        self.add_key_slot(KeySpec::custom(&kek, tag, &metadata))
    }

    /// Replaces key slot `id` with one for `spec`, keeping its id, in one
    /// superblock write: how to change a password without touching the
    /// recovery key or security keys.
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # fn f(c: &mut Container) -> nvlhd::Result<()> {
    /// let slot = c.unlocked_slot().expect("opened with a password");
    /// c.replace_key_slot(slot, KeySpec::password("new password"))?;
    /// # Ok(()) }
    /// ```
    pub fn replace_key_slot(&mut self, id: SlotId, spec: KeySpec<'_>) -> Result<()> {
        let vault_key = Zeroizing::new(*self.core.codec.vault_key());
        self.update_superblock(|sb| sb.key_slots.replace(id, &vault_key, &spec))
    }

    /// Removes a key slot. The last one cannot go: use
    /// [`Self::remove_protection`] for that.
    ///
    /// Removing a slot stops it unlocking this file from now on. It does
    /// not revoke anyone who already unlocked the container (and so knows
    /// its key) or who has an older copy of the file: for that, rekey into
    /// a copy with [`Self::rekey`].
    pub fn remove_key_slot(&mut self, id: SlotId) -> Result<()> {
        self.update_superblock(|sb| sb.key_slots.remove(id))
    }

    /// Replaces every key slot with these: protects an unprotected
    /// container, or starts over on a protected one. The container's key
    /// does not change, so no page is rewritten. To change just one
    /// credential, see [`Self::replace_key_slot`].
    ///
    /// # Errors
    /// [`Error::Invalid`] for an empty `specs` or more than 16.
    pub fn set_keys(&mut self, specs: &[KeySpec<'_>]) -> Result<()> {
        if specs.len() > crate::superblock::MAX_KEY_SLOTS {
            return Err(Error::Invalid("at most 16 key slots"));
        }
        let vault_key = Zeroizing::new(*self.core.codec.vault_key());
        let slots = KeySlots::from_specs(&vault_key, specs)?;
        self.unlocked_slot = None;
        self.update_superblock(|sb| {
            sb.key_slots = slots;
            Ok(())
        })
    }

    /// Replaces every key slot with an unprotected one: the container then
    /// opens without credentials.
    pub fn remove_protection(&mut self) -> Result<()> {
        let slot = KeySlot::unprotected(self.core.codec.vault_key());
        self.unlocked_slot = None;
        self.update_superblock(|sb| {
            sb.key_slots = KeySlots::from_single(slot);
            Ok(())
        })
    }

    /// The key slot this session's credentials unlocked, e.g. to tell that
    /// the user came in with the recovery key and should set a new
    /// password. `None` if the container was created in this session, is
    /// unprotected, or its slots were replaced since.
    pub fn unlocked_slot(&self) -> Option<SlotId> {
        self.unlocked_slot
    }

    /// Whether this session created the container (rather than opening
    /// it), e.g. after [`Options::open_or_create`].
    pub fn is_new(&self) -> bool {
        self.created
    }

    /// Rewraps password slot `id` with `target` if its parameters are
    /// weaker.
    fn upgrade_password_slot(&mut self, id: SlotId, password: &str, target: KdfParams) -> Result<()> {
        let weaker = header_of(&self.core.state()?.sb)
            .slots
            .iter()
            .any(|slot| slot.id == id && matches!(slot.kind, SlotKind::Password { kdf } if kdf.is_weaker_than(&target)));
        if weaker {
            self.replace_key_slot(id, KeySpec::password_with(password, target))?;
        }
        Ok(())
    }

    // ---- maintenance --------------------------------------------------

    /// Drops the read cache; the next cached read rebuilds it.
    pub fn clear_cache(&mut self) {
        self.cache.replace(None);
    }

    /// Writes a consistent, clean, single-file copy of the container to
    /// `dest`, which must not exist, while it stays open.
    pub fn backup_to(&self, dest: impl AsRef<Path>) -> Result<()> {
        let dest = dest.as_ref();
        if self.core.writable {
            toc::checkpoint(self.conn())?;
            self.core.sync()?;
        }
        let sb_snapshot = {
            let state = self.core.state()?;
            let mut sb = state.sb.clone();
            sb.clean = true;
            sb.wal_extent = None;
            sb
        };
        let total_len = self.core.file_len()?;
        let out = FsOpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|e| Error::io_at(dest, e))?;
        let copied = (|| -> Result<()> {
            let zeros = vec![0_u8; ARENA_START as usize * PAGE_SIZE];
            crate::sys::pwrite(&out, &zeros, 0)?;
            let encoded = sb_snapshot.encode(self.core.codec.vault_key())?;
            crate::superblock::write_slot(Slot::First.index(), &encoded, |bytes, at| {
                crate::sys::pwrite(&out, bytes, at)
            })?;
            let arena_offset = ARENA_START * PAGE_SIZE as u64;
            if total_len > arena_offset {
                let mut buf = vec![0_u8; 256 * PAGE_SIZE];
                let mut pos = arena_offset;
                while pos < total_len {
                    let take = ((total_len - pos) as usize).min(buf.len());
                    let read = self.core.pread(&mut buf[..take], pos)?;
                    crate::sys::pwrite(&out, &buf[..take], pos)?;
                    if read < take {
                        break;
                    }
                    pos += take as u64;
                }
            }
            // Rewrite SQLite page 1's header from WAL (2, 2) to rollback
            // (1, 1) so the copy opens as a clean single-file container.
            if let Some(phys0) = sb_snapshot.toc_map.physical(0) {
                let mut page: PageBuf = [0_u8; PAGE_SIZE];
                crate::sys::pread(&out, &mut page, phys0 * PAGE_SIZE as u64)?;
                if !crate::page_crypto::is_blank(&page) {
                    self.core.codec.open(
                        crate::page_crypto::Domain::Arena,
                        phys0,
                        &crate::page_crypto::ZERO_FILE_ID,
                        &mut page,
                    )?;
                    if page[18] == 2 && page[19] == 2 {
                        page[18] = 1;
                        page[19] = 1;
                        self.core.codec.seal(
                            crate::page_crypto::Domain::Arena,
                            phys0,
                            &crate::page_crypto::ZERO_FILE_ID,
                            &mut page,
                        )?;
                        crate::sys::pwrite(&out, &page, phys0 * PAGE_SIZE as u64)?;
                    }
                }
            }
            out.set_len(total_len.max(arena_offset))?;
            crate::sys::sync_file(&out, self.core.sync_mode)?;
            sync_dir(dest, self.core.sync_mode)?;
            Ok(())
        })();
        if copied.is_err() {
            let _ = std::fs::remove_file(dest);
        }
        copied
    }

    /// Rebuilds both free lists from what the index references and trims
    /// the file after the last used page: the recovery an unclean open
    /// runs. It repairs lost or doubly free space, not overlapping data.
    pub fn repair(&mut self) -> Result<()> {
        self.require_writable()?;
        recover::reconcile(self)
    }

    /// Test hook: sets an index pragma (e.g. a tiny `cache_size` so a
    /// transaction spills pages before it commits).
    #[doc(hidden)]
    pub fn __set_pragma(&mut self, name: &str, value: i64) -> Result<()> {
        self.conn().pragma_update(None, name, value)?;
        Ok(())
    }

    /// Test hook: where a stream's pages are, as `(logical_page,
    /// start_page, page_count)` extents in logical order (empty if the
    /// stream does not exist), for tests that tamper with pages.
    #[doc(hidden)]
    pub fn __stream_extents(
        &self,
        object: &crate::ids::ObjectId,
        name: &str,
    ) -> Result<Vec<(u64, u64, u64)>> {
        Ok(crate::stream::stream_layout_on(self.conn(), object, name)?
            .map(|layout| {
                layout
                    .extents
                    .iter()
                    .map(|e| (e.logical_page, e.start_page, e.page_count))
                    .collect()
            })
            .unwrap_or_default())
    }

    // ---- closing ------------------------------------------------------

    /// Closes the container cleanly: trims free space at the end of the
    /// file, closes the index and marks the superblock clean. Dropping the
    /// container does the same, ignoring errors.
    ///
    /// With a [`Reader`] still open the container cannot close cleanly: its
    /// index is flushed and closed, the file stays as after a crash (the
    /// next open recovers it), and this returns [`Error::ReadersOpen`].
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        let Some(conn) = self.conn.take() else {
            return Ok(());
        };
        let writable = self.core.writable;
        if self.core.active_readers.load(Ordering::Acquire) > 0 {
            let flushed = if writable {
                self.core.flush_toc_staged()
            } else {
                Ok(())
            };
            conn.close().map_err(|(_, error)| Error::from(error))?;
            flushed?;
            return Err(Error::ReadersOpen);
        }
        // Checkpoint the log into the index and delete it first: index
        // pages reach the file (and grow its map) only then, so trimming
        // after it sees the final layout.
        let unlogged = if writable {
            toc::end_wal(&conn).and_then(|()| self.core.flush_toc_staged())
        } else {
            Ok(())
        };
        // Return any embedded WAL extent to the free list before trimming.
        if writable
            && unlogged.is_ok()
            && let Ok(Some(wal_span)) = self.core.take_wal_extent()
        {
            let freed = (|| -> Result<()> {
                conn.execute_batch("BEGIN IMMEDIATE")?;
                crate::allocator::insert_free(&conn, wal_span)?;
                conn.execute_batch("COMMIT")?;
                Ok(())
            })();
            if freed.is_err() {
                let _ = conn.execute_batch("ROLLBACK");
                self.leaked_pages.set(true);
            }
        }
        let mut trimmed = Ok(());
        if writable && unlogged.is_ok() && !self.leaked_pages.get() {
            trimmed = recover::trim_tail(&self.core, &conn);
        }
        let closed = conn.close().map_err(|(_, error)| Error::from(error));
        closed?;
        unlogged?;
        trimmed?;
        // The rollback journal a trim used is spent once the connection
        // closed. The write-ahead log is never deleted here: if it still
        // exists, it may hold commits, and the next open replays it.
        let journal_gone = match std::fs::remove_file(&self.core.journal_path) {
            Ok(()) => true,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        } && !self.core.wal_path.exists();
        if writable && journal_gone && !self.leaked_pages.get() {
            let mut state = self.core.state()?;
            let mut sb = state.sb.clone();
            sb.clean = true;
            sb.wal_extent = None;
            self.core.commit_superblock(&mut state, sb)?;
        }
        Ok(())
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}

impl Reader {
    pub(crate) fn conn(&self) -> &Connection {
        self.conn
            .as_ref()
            .expect("reader connection is open until drop")
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.close();
        }
        self.core.active_readers.fetch_sub(1, Ordering::AcqRel);
    }
}
