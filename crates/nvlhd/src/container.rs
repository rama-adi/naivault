//! Opening, creating and closing a container; the write transaction.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::{File, OpenOptions as FsOpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::lock::{self, LockToken};
use crate::page_crypto::{KEY_LEN, PAGE_SIZE, PageBuf, PageCodec};
use crate::pages::{ARENA_START, Core, PageSpan, Slot, SyncMode};
use crate::query::ReadCache;
use crate::superblock::{FEATURE_INCOMPLETE, KdfParams, KeySlot, Superblock, TocMap};
use crate::sys::sync_dir;
use crate::{recover, toc, toc_vfs};

/// How to unlock an existing container.
#[derive(Debug, Clone, Copy)]
pub enum Unlock<'a> {
    Open,
    Password(&'a str),
}

impl<'a> Unlock<'a> {
    pub fn from_option(password: Option<&'a str>) -> Self {
        password.map_or(Self::Open, Self::Password)
    }

    fn password(self) -> Option<&'a str> {
        match self {
            Self::Open => None,
            Self::Password(password) => Some(password),
        }
    }
}

/// The key of a new container.
pub enum NewKey<'a> {
    /// A fresh vault key, stored unwrapped.
    Open,
    /// A fresh vault key wrapped under the password.
    Password { password: &'a str, kdf: KdfParams },
    /// An existing vault key and slot, e.g. carried over from another store.
    /// An open slot must hold `vault_key`; a password slot must wrap it
    /// (which only the password can show).
    Existing {
        vault_key: Zeroizing<[u8; KEY_LEN]>,
        slot: KeySlot,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OpenOptions {
    pub read_only: bool,
    /// Open a container whose `INCOMPLETE` feature is set (resuming a
    /// conversion). Otherwise such a container is refused.
    pub allow_incomplete: bool,
    pub sync: SyncMode,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CreateOptions {
    /// Mark the container `INCOMPLETE` until [`Container::set_incomplete`]
    /// clears it.
    pub incomplete: bool,
    pub sync: SyncMode,
}

/// What the plaintext superblock says, readable without the key.
#[derive(Debug, Clone)]
pub struct Header {
    pub password: bool,
    pub kdf: Option<KdfParams>,
    pub incomplete: bool,
    pub clean: bool,
}

pub struct Container {
    conn: Option<Connection>,
    pub(crate) core: Arc<Core>,
    db_name: String,
    _lock: Arc<LockToken>,
    pub(crate) cache: RefCell<Option<ReadCache>>,
    in_write: Cell<bool>,
    /// A rolled-back write left pages this session could not return to the
    /// free list; the container then closes unclean so the next open
    /// rebuilds the free lists.
    pub(crate) leaked_pages: Cell<bool>,
}

fn read_superblocks(file: &File) -> Result<(Superblock, Slot, Vec<u8>)> {
    let mut best: Option<(Superblock, Slot, Vec<u8>)> = None;
    let mut corrupt = None;
    for slot in Slot::BOTH {
        let mut raw = vec![0_u8; PAGE_SIZE];
        crate::sys::pread(file, &mut raw, slot.offset())?;
        match Superblock::decode(&raw) {
            Ok(sb) => {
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

impl Container {
    /// Reads the plaintext superblock: lock mode and completeness.
    pub fn peek(path: impl AsRef<Path>) -> Result<Header> {
        let file = File::open(path)?;
        let (sb, _, _) = read_superblocks(&file)?;
        Ok(Header {
            password: sb.key_slot.is_password(),
            kdf: match sb.key_slot {
                KeySlot::Password { kdf, .. } => Some(kdf),
                KeySlot::Open { .. } => None,
            },
            incomplete: sb.required_features & FEATURE_INCOMPLETE != 0,
            clean: sb.clean,
        })
    }

    /// Whether `path` starts with the NVLHD signature.
    pub fn is_container(path: impl AsRef<Path>) -> Result<bool> {
        use std::io::Read;
        let mut magic = [0_u8; 8];
        let mut file = File::open(path)?;
        match file.read_exact(&mut magic) {
            Ok(()) => Ok(magic == crate::superblock::MAGIC),
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Creates a new container at `path`, which must not exist.
    pub fn create(path: impl AsRef<Path>, key: NewKey<'_>, options: CreateOptions) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (vault_key, key_slot) = match key {
            NewKey::Open => {
                let key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
                (key.clone(), KeySlot::Open { vault_key: key })
            }
            NewKey::Password { password, kdf } => {
                let key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
                let slot = KeySlot::wrap(&key, password, kdf)?;
                (key, slot)
            }
            NewKey::Existing { vault_key, slot } => {
                // An open slot stores the key itself: it must be this one.
                if let KeySlot::Open { vault_key: stored } = &slot
                    && **stored != *vault_key
                {
                    return Err(Error::Invalid("the open key slot holds another key"));
                }
                (vault_key, slot)
            }
        };
        let file = FsOpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        let lock = lock::acquire(&file, true)?;
        let sb = Superblock {
            required_features: if options.incomplete {
                FEATURE_INCOMPLETE
            } else {
                0
            },
            compat_features: 0,
            container_uuid: *uuid::Uuid::new_v4().as_bytes(),
            generation: 1,
            key_epoch: 1,
            clean: false,
            key_slot,
            toc_map: TocMap::default(),
        };
        let created = (|| {
            let raw = sb.encode(&vault_key)?;
            crate::sys::pwrite(&file, &raw, 0)?;
            crate::sys::pwrite(&file, &vec![0_u8; PAGE_SIZE], PAGE_SIZE as u64)?;
            file.set_len(ARENA_START * PAGE_SIZE as u64)?;
            crate::sys::sync_file(&file, options.sync)?;
            sync_dir(&path, options.sync)?;
            let codec = PageCodec::new(sb.container_uuid, &vault_key, sb.key_epoch)?;
            let core = Arc::new(Core::new(
                file,
                path.clone(),
                codec,
                true,
                options.sync,
                sb,
                Slot::First,
                ARENA_START,
            ));
            let container = Self::attach(core, lock, true)?;
            toc::create(container.conn(), &container.core)?;
            Ok(container)
        })();
        if created.is_err() {
            let _ = std::fs::remove_file(&path);
            for suffix in ["-wal", "-journal"] {
                let _ = std::fs::remove_file(crate::pages::sidecar_path(&path, suffix));
            }
        }
        created
    }

    pub fn open(path: impl AsRef<Path>, unlock: Unlock<'_>, options: OpenOptions) -> Result<Self> {
        let path: PathBuf = path.as_ref().to_path_buf();
        let writable = !options.read_only;
        let file = FsOpenOptions::new()
            .read(true)
            .write(writable)
            .open(&path)?;
        let (sb, slot, raw) = read_superblocks(&file)?;
        if sb.required_features & FEATURE_INCOMPLETE != 0 && !options.allow_incomplete {
            return Err(Error::Incomplete);
        }
        let vault_key = sb.key_slot.unlock(unlock.password())?;
        Superblock::verify(&raw, &vault_key)?;
        let lock = lock::acquire(&file, writable)?;
        let was_clean = sb.clean;
        let file_pages = file.metadata()?.len().div_ceil(PAGE_SIZE as u64);
        let toc_end = sb.toc_map.end_page();
        let write_epoch = if writable {
            sb.key_epoch
                .checked_add(1)
                .ok_or(Error::Unsupported("key epoch"))?
        } else {
            sb.key_epoch
        };
        let codec = PageCodec::new(sb.container_uuid, &vault_key, write_epoch)?;
        let core = Arc::new(Core::new(
            file,
            path,
            codec,
            writable,
            options.sync,
            sb.clone(),
            slot,
            file_pages.max(toc_end).max(ARENA_START),
        ));
        if writable {
            let mut state = core.state()?;
            let mut next = state.sb.clone();
            next.key_epoch = write_epoch;
            next.clean = false;
            core.commit_superblock(&mut state, next)?;
        }
        let container = Self::attach(core, lock, writable)?;
        toc::check_version(container.conn())?;
        if writable {
            if was_clean {
                recover::settle_arena_end(&container)?;
            } else {
                recover::reconcile(&container)?;
            }
        }
        Ok(container)
    }

    fn attach(core: Arc<Core>, lock: Arc<LockToken>, writable: bool) -> Result<Self> {
        let db_name = toc_vfs::register(core.clone())?;
        let flags = if writable {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
        };
        let conn = match Connection::open_with_flags_and_vfs(&db_name, flags, toc_vfs::VFS_NAME) {
            Ok(conn) => conn,
            Err(error) => {
                toc_vfs::unregister(&db_name);
                return Err(error.into());
            }
        };
        let container = Self {
            conn: Some(conn),
            core,
            db_name,
            _lock: lock,
            cache: RefCell::new(None),
            in_write: Cell::new(false),
            leaked_pages: Cell::new(false),
        };
        toc::configure(container.conn(), writable)?;
        Ok(container)
    }

    pub(crate) fn conn(&self) -> &Connection {
        self.conn
            .as_ref()
            .expect("container connection is open until drop")
    }

    pub fn path(&self) -> &Path {
        &self.core.path
    }

    pub fn is_writable(&self) -> bool {
        self.core.writable
    }

    /// SHA-256 of `prefix || vault key`: a stable, non-secret identifier
    /// for applications (e.g. an id for the vault), the same for every copy
    /// and unchanged by [`Container::set_key`].
    pub fn key_fingerprint(&self, prefix: &[u8]) -> [u8; 32] {
        let mut bytes = Zeroizing::new(Vec::with_capacity(prefix.len() + KEY_LEN));
        bytes.extend_from_slice(prefix);
        bytes.extend_from_slice(self.core.codec.vault_key());
        crate::codec::sha256(&bytes)
    }

    pub fn is_password_protected(&self) -> Result<bool> {
        Ok(self.core.state()?.sb.key_slot.is_password())
    }

    pub fn is_incomplete(&self) -> Result<bool> {
        Ok(self.core.state()?.sb.required_features & FEATURE_INCOMPLETE != 0)
    }

    /// Sets or clears `INCOMPLETE` (a conversion in progress).
    pub fn set_incomplete(&self, incomplete: bool) -> Result<()> {
        self.require_writable()?;
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        if incomplete {
            sb.required_features |= FEATURE_INCOMPLETE;
        } else {
            sb.required_features &= !FEATURE_INCOMPLETE;
        }
        self.core.commit_superblock(&mut state, sb)
    }

    /// Replaces the key slot (new password, or switching lock mode). The
    /// vault key itself does not change, so no page is rewritten.
    pub fn set_key(&self, password: Option<&str>, kdf: KdfParams) -> Result<()> {
        self.require_writable()?;
        let vault_key = Zeroizing::new(*self.core.codec.vault_key());
        let slot = match password {
            Some(password) => KeySlot::wrap(&vault_key, password, kdf)?,
            None => KeySlot::Open { vault_key },
        };
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        sb.key_slot = slot;
        self.core.commit_superblock(&mut state, sb)
    }

    /// Test hook: sets an index pragma (e.g. a tiny `cache_size` so a
    /// transaction spills pages before it commits).
    #[doc(hidden)]
    pub fn debug_pragma(&self, name: &str, value: i64) -> Result<()> {
        self.conn().pragma_update(None, name, value)?;
        Ok(())
    }

    pub(crate) fn require_writable(&self) -> Result<()> {
        if self.core.writable {
            Ok(())
        } else {
            Err(Error::ReadOnly)
        }
    }

    /// Size of the container file in bytes.
    pub fn file_size(&self) -> Result<u64> {
        self.core.file_len()
    }

    /// Runs `body` as one transaction: every stream write, index row and
    /// freed page commits together or not at all.
    pub fn write<T>(&self, body: impl FnOnce(&mut Tx<'_>) -> Result<T>) -> Result<T> {
        self.require_writable()?;
        if self.in_write.replace(true) {
            return Err(Error::Invalid("nested write transaction"));
        }
        struct WriteGuard<'a>(&'a Cell<bool>);
        impl Drop for WriteGuard<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        let _guard = WriteGuard(&self.in_write);
        self.write_inner(body)
    }

    fn write_inner<T>(&self, body: impl FnOnce(&mut Tx<'_>) -> Result<T>) -> Result<T> {
        self.conn().prepare_cached("BEGIN IMMEDIATE")?.execute([])?;
        let mut tx = Tx::new(self);
        let outcome = body(&mut tx).and_then(|value| {
            tx.release_freed()?;
            Ok(value)
        });
        let outcome = match outcome {
            // Stream pages must reach storage before the commit that
            // references them: the commit syncs only the log.
            Ok(value) => self
                .reserve_index()
                .and_then(|()| self.core.order_data())
                .and_then(|()| {
                    self.conn().prepare_cached("COMMIT")?.execute([])?;
                    Ok(())
                })
                .map(|()| value),
            Err(error) => Err(error),
        };
        match outcome {
            Ok(value) => {
                tx.patch_cache();
                Ok(value)
            }
            Err(error) => {
                if !self.conn().is_autocommit() {
                    let _ = self
                        .conn()
                        .prepare_cached("ROLLBACK")
                        .and_then(|mut s| s.execute([]));
                }
                // Rows changed by the transaction are gone; drop the cache
                // rather than trust it.
                self.cache.replace(None);
                self.return_arena_pages(&tx.arena_taken);
                Err(error)
            }
        }
    }

    /// Maps index space for the pages the open transaction will commit.
    fn reserve_index(&self) -> Result<()> {
        let pages: i64 = self
            .conn()
            .prepare_cached("PRAGMA page_count")?
            .query_row([], |row| row.get(0))?;
        self.core.reserve_toc(pages as u64)
    }

    /// After a rollback: pages a transaction took from the arena end are
    /// referenced by nothing. Give them back to the free list.
    fn return_arena_pages(&self, ranges: &[PageSpan]) {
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

    /// Closes the container cleanly: trims free space at the end of the
    /// file, closes the index and marks the superblock clean. Dropping the
    /// container does the same, ignoring errors.
    pub fn close(mut self) -> Result<()> {
        self.close_inner()
    }

    fn close_inner(&mut self) -> Result<()> {
        let Some(conn) = self.conn.take() else {
            return Ok(());
        };
        let writable = self.core.writable;
        // Checkpoint the log into the index and delete it first: index
        // pages reach the file (and grow its map) only then, so trimming
        // after it sees the final layout.
        let unlogged = if writable {
            toc::end_wal(&conn)
        } else {
            Ok(())
        };
        let mut trimmed = Ok(());
        if writable && unlogged.is_ok() && !self.leaked_pages.get() {
            trimmed = recover::trim_tail(&self.core, &conn);
        }
        let closed = conn.close().map_err(|(_, error)| Error::from(error));
        toc_vfs::unregister(&self.db_name);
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
            self.core.commit_superblock(&mut state, sb)?;
        }
        Ok(())
    }

    // ---- settings ----------------------------------------------------------

    /// An application setting (`nvlhd_app_settings`).
    pub fn app_setting(&self, key: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn()
            .prepare_cached("SELECT value FROM nvlhd_app_settings WHERE key = ?1")?
            .query_row(params![key], |row| row.get(0))
            .optional()?)
    }

    pub fn app_setting_str(&self, key: &str) -> Result<Option<String>> {
        self.app_setting(key)?
            .map(|value| String::from_utf8(value).map_err(|_| Error::corrupt("setting utf8")))
            .transpose()
    }

    /// The application's own schema version (0 before the first migration).
    pub fn app_schema_version(&self) -> Result<u32> {
        Ok(self
            .app_setting_str(APP_SCHEMA_VERSION_KEY)?
            .and_then(|value| value.parse().ok())
            .unwrap_or(0))
    }

    /// Runs `migrate(tx, from)` for each version below `target`, one
    /// transaction per step, recording the new version with it.
    pub fn migrate_app(
        &self,
        target: u32,
        mut migrate: impl FnMut(&mut Tx<'_>, u32) -> Result<()>,
    ) -> Result<()> {
        let mut version = self.app_schema_version()?;
        if version > target {
            return Err(Error::Unsupported("application schema is newer"));
        }
        while version < target {
            self.write(|tx| {
                migrate(tx, version)?;
                tx.set_app_setting(APP_SCHEMA_VERSION_KEY, (version + 1).to_string().as_bytes())
            })?;
            version += 1;
        }
        Ok(())
    }
}

pub const APP_SCHEMA_VERSION_KEY: &str = "app_schema_version";

impl Drop for Container {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}

/// One write transaction. See [`Container::write`].
pub struct Tx<'c> {
    pub(crate) c: &'c Container,
    /// Pages freed by this transaction, released to `nvlhd_free` only when
    /// it is about to commit, so it never reuses them itself.
    pub(crate) freed: Vec<PageSpan>,
    pub(crate) small_freed: Vec<PageSpan>,
    /// Pages taken from the arena end, returned if the transaction fails.
    pub(crate) arena_taken: Vec<PageSpan>,
    /// Reusable page staging buffer for stream writes and page moves in this
    /// transaction.
    pub(crate) scratch: Vec<PageBuf>,
    pub(crate) cache_patch: CachePatch,
}

/// How the read cache catches up with a committed transaction.
pub(crate) enum CachePatch {
    /// Re-read the links of these objects (a deleted one drops out).
    Objects(HashSet<String>),
    /// Too much changed (a collection renamed, every tag cleared): reload.
    Reload,
}

impl CachePatch {
    pub(crate) fn reload(&mut self) {
        *self = Self::Reload;
    }
}

impl<'c> Tx<'c> {
    fn new(c: &'c Container) -> Self {
        Self {
            c,
            freed: Vec::new(),
            small_freed: Vec::new(),
            arena_taken: Vec::new(),
            scratch: Vec::new(),
            cache_patch: CachePatch::Objects(HashSet::new()),
        }
    }

    /// Reads inside the transaction see its own writes.
    pub fn container(&self) -> &'c Container {
        self.c
    }

    pub(crate) fn conn(&self) -> &'c Connection {
        self.c.conn()
    }

    /// Notes that an object's links changed.
    pub(crate) fn touched(&mut self, object_id: &str) {
        if let CachePatch::Objects(ids) = &mut self.cache_patch
            && !ids.contains(object_id)
        {
            ids.insert(object_id.to_owned());
        }
    }

    pub fn set_app_setting(&mut self, key: &str, value: &[u8]) -> Result<()> {
        self.conn()
            .prepare_cached(
                "INSERT INTO nvlhd_app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?
            .execute(params![key, value])?;
        Ok(())
    }

    pub fn delete_app_setting(&mut self, key: &str) -> Result<()> {
        self.conn()
            .prepare_cached("DELETE FROM nvlhd_app_settings WHERE key = ?1")?
            .execute(params![key])?;
        Ok(())
    }

    fn patch_cache(&self) {
        let mut slot = self.c.cache.borrow_mut();
        let Some(cache) = slot.as_mut() else {
            return;
        };
        let CachePatch::Objects(ids) = &self.cache_patch else {
            *slot = None;
            return;
        };
        for id in ids {
            if cache.refresh_object(self.c.conn(), id).is_err() {
                *slot = None;
                return;
            }
        }
    }
}
