//! Opening, creating and closing a container; the write transaction;
//! concurrent in-process [`Reader`] handles; stats and online backups.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::{File, OpenOptions as FsOpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Params, Row, params};
use zeroize::Zeroizing;

use crate::codec::Encoded;
use crate::error::{Error, Result};
use crate::lock::{self, LockStrategy, LockToken};
use crate::model::{CollectionInfo, ObjectInfo, TagInfo, normalize_cow};
use crate::page_crypto::{KEY_LEN, PAGE_SIZE, PageBuf, PageCodec};
use crate::pages::{ARENA_START, Core, IoProfile, PageSpan, Slot, SyncMode, WalLocation};
use crate::query::ReadCache;
use crate::raw_sql::RawQueryStmt;
use crate::reader::{StreamReader, open_stream_from_layout};
use crate::stream::{
    Extent, StreamInfo, read_stream_into_on, read_stream_range_into_on, read_stream_with_info_on,
    stream_info_on, stream_layout_on,
};
use crate::superblock::{
    APP_ID_LEN, CustomSlotRef, FEATURE_INCOMPLETE, KdfParams, KeySlot, KeySlots, SLOT_TAG_LEN,
    SlotId, SlotInfo, Superblock, TocMap,
};
use crate::sys::sync_dir;
use crate::{recover, toc, toc_vfs};

/// Type alias for custom KEK resolution closures used by [`Unlock::Custom`].
pub type CustomKeyResolver<'a> =
    &'a dyn Fn(&CustomSlotRef<'_>) -> Result<Option<Zeroizing<[u8; KEY_LEN]>>>;

/// How to unlock an existing container.
#[derive(Clone, Copy)]
pub enum Unlock<'a> {
    Open,
    Password(&'a str),
    /// Direct 32-byte KEK (recovery key, OS keychain, DPAPI) with no KDF step.
    RawKey(&'a [u8; KEY_LEN]),
    /// Custom external authentication (FIDO2/YubiKey, Touch ID, Windows Hello,
    /// KMS, X25519). If `slot_id` is `Some`, only that slot is offered to `resolve`.
    Custom {
        slot_id: Option<SlotId>,
        resolve: CustomKeyResolver<'a>,
    },
}

impl std::fmt::Debug for Unlock<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open => f.write_str("Unlock::Open"),
            Self::Password(_) => f.write_str("Unlock::Password(..)"),
            Self::RawKey(_) => f.write_str("Unlock::RawKey(..)"),
            Self::Custom { slot_id, .. } => write!(f, "Unlock::Custom(slot_id={slot_id:?})"),
        }
    }
}

impl<'a> Unlock<'a> {
    pub fn from_option(password: Option<&'a str>) -> Self {
        password.map_or(Self::Open, Self::Password)
    }
}

/// The initial key of a new container.
pub enum NewKey<'a> {
    /// A fresh vault key, stored unwrapped.
    Open,
    /// A fresh vault key wrapped under the password.
    Password { password: &'a str, kdf: KdfParams },
    /// A fresh vault key wrapped directly under a 32-byte KEK (no KDF).
    RawKey {
        kek: &'a [u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
    },
    /// A fresh vault key wrapped under a custom-auth 32-byte KEK with public
    /// `tag` and up to 48 bytes of `metadata`.
    Custom {
        kek: &'a [u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
        metadata: &'a [u8],
    },
    /// An existing vault key and slot, e.g. carried over from another store.
    /// An open slot must hold `vault_key`; a locked slot must wrap it.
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
    /// When `Some`, refuse containers whose superblock `app_id` differs
    /// (`Error::AppIdMismatch`) before running any key derivation.
    pub expected_app_id: Option<[u8; APP_ID_LEN]>,
    pub sync: SyncMode,
    /// I/O tuning profile (`Local` vs `Network` for SMB/NFS/FUSE drives).
    pub io: IoProfile,
    /// Override locking strategy; defaults to `LockFile` for `IoProfile::Network`
    /// and `OsLock` for `IoProfile::Local`.
    pub lock: Option<LockStrategy>,
    /// Override WAL placement; defaults to `Embedded` when an embedded WAL
    /// extent is already present or `io == IoProfile::Network`, else `Sidecar`.
    pub wal: Option<WalLocation>,
}

impl OpenOptions {
    fn lock_strategy(self) -> LockStrategy {
        self.lock.unwrap_or(match self.io {
            IoProfile::Local => LockStrategy::OsLock,
            IoProfile::Network => LockStrategy::LockFile,
        })
    }

    fn wal_location(self, has_embedded: bool) -> WalLocation {
        self.wal.unwrap_or(if has_embedded || self.io == IoProfile::Network {
            WalLocation::Embedded
        } else {
            WalLocation::Sidecar
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CreateOptions {
    /// Mark the container `INCOMPLETE` until [`Container::set_incomplete`]
    /// clears it.
    pub incomplete: bool,
    /// Authenticated 16-byte application identifier (`[0; 16]` for generic NVLHD).
    /// See [`crate::app_id_from_str`].
    pub app_id: [u8; APP_ID_LEN],
    pub sync: SyncMode,
    /// I/O tuning profile (`Local` vs `Network` for SMB/NFS/FUSE drives).
    pub io: IoProfile,
    /// Override locking strategy; defaults to `LockFile` for `IoProfile::Network`
    /// and `OsLock` for `IoProfile::Local`.
    pub lock: Option<LockStrategy>,
    /// Where the write-ahead log lives while open for writing (`Sidecar` or
    /// single-file `Embedded`).
    pub wal: WalLocation,
}

impl CreateOptions {
    fn lock_strategy(self) -> LockStrategy {
        self.lock.unwrap_or(match self.io {
            IoProfile::Local => LockStrategy::OsLock,
            IoProfile::Network => LockStrategy::LockFile,
        })
    }
}

/// What the plaintext superblock says, readable without the key.
#[derive(Debug, Clone)]
pub struct Header {
    pub app_id: [u8; APP_ID_LEN],
    pub password: bool,
    pub kdf: Option<KdfParams>,
    pub key_slot_count: u8,
    pub slots: Vec<SlotInfo>,
    pub incomplete: bool,
    pub clean: bool,
}

/// Space utilization and fragmentation snapshot returned by
/// [`Container::stats`] and [`Reader::stats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContainerStats {
    pub file_size: u64,
    pub arena_pages: u64,
    pub toc_mapped_pages: u64,
    pub toc_used_pages: u64,
    pub stream_pages: u64,
    pub small_segment_pages: u64,
    pub small_free_pages: u64,
    pub free_pages: u64,
    pub object_count: u64,
    pub stream_count: u64,
    pub wal_bytes: u64,
}

impl ContainerStats {
    /// Fraction of allocated arena space that is currently free (`0.0..=1.0`),
    /// useful for deciding when to trigger [`Container::compact`].
    pub fn fragmentation_ratio(&self) -> f64 {
        if self.arena_pages == 0 {
            return 0.0;
        }
        (self.free_pages + self.small_free_pages) as f64 / self.arena_pages as f64
    }
}

pub struct Container {
    conn: Option<Connection>,
    pub(crate) core: Arc<Core>,
    db_name: String,
    lock: Arc<LockToken>,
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

fn stats_on(core: &Core, conn: &Connection) -> Result<ContainerStats> {
    let file_size = core.file_len()?;
    let (arena_end, toc_mapped_pages) = {
        let state = core.state()?;
        (state.arena_end, state.sb.toc_map.capacity_pages())
    };
    let toc_used_pages: i64 = conn
        .prepare_cached("PRAGMA page_count")?
        .query_row([], |row| row.get(0))?;
    let stream_pages: i64 = conn
        .prepare_cached(
            "SELECT COALESCE(SUM(e.page_count), 0)
             FROM nvlhd_extents e JOIN nvlhd_streams s ON s.sid = e.sid
             WHERE s.placement = 0",
        )?
        .query_row([], |row| row.get(0))?;
    let small_segment_pages: i64 = conn
        .prepare_cached("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_small_segments")?
        .query_row([], |row| row.get(0))?;
    let small_free_pages: i64 = conn
        .prepare_cached("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_small_free")?
        .query_row([], |row| row.get(0))?;
    let free_pages: i64 = conn
        .prepare_cached("SELECT COALESCE(SUM(page_count), 0) FROM nvlhd_free")?
        .query_row([], |row| row.get(0))?;
    let object_count: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM nvlhd_objects")?
        .query_row([], |row| row.get(0))?;
    let stream_count: i64 = conn
        .prepare_cached("SELECT COUNT(*) FROM nvlhd_streams")?
        .query_row([], |row| row.get(0))?;
    let wal_bytes = core
        .shared_wal
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().and_then(|w| w.read().ok().map(|s| s.len() as u64)))
        .unwrap_or(0);
    Ok(ContainerStats {
        file_size,
        arena_pages: arena_end.saturating_sub(ARENA_START),
        toc_mapped_pages,
        toc_used_pages: toc_used_pages.max(0) as u64,
        stream_pages: stream_pages.max(0) as u64,
        small_segment_pages: small_segment_pages.max(0) as u64,
        small_free_pages: small_free_pages.max(0) as u64,
        free_pages: free_pages.max(0) as u64,
        object_count: object_count.max(0) as u64,
        stream_count: stream_count.max(0) as u64,
        wal_bytes,
    })
}

impl Container {
    /// Reads the plaintext superblock: app_id, key slots, and flags.
    pub fn peek(path: impl AsRef<Path>) -> Result<Header> {
        let file = File::open(path)?;
        let (sb, _, _) = read_superblocks(&file)?;
        Ok(Header {
            app_id: sb.app_id,
            password: sb.key_slots.is_locked(),
            kdf: sb.key_slots.primary_kdf(),
            key_slot_count: sb.key_slots.len() as u8,
            slots: sb.key_slots.infos(),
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
            NewKey::RawKey { kek, tag } => {
                let key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
                let slot = KeySlot::wrap_raw_key(&key, kek, tag)?;
                (key, slot)
            }
            NewKey::Custom { kek, tag, metadata } => {
                let key = Zeroizing::new(rand::random::<[u8; KEY_LEN]>());
                let slot = KeySlot::wrap_custom(&key, kek, tag, metadata)?;
                (key, slot)
            }
            NewKey::Existing { vault_key, slot } => {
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
        let lock_strategy = options.lock_strategy();
        let lock = match lock::acquire(&file, &path, true, lock_strategy) {
            Ok(lock) => lock,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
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
            app_id: options.app_id,
            generation: 1,
            key_epoch: 1,
            clean: false,
            key_slots: KeySlots::from_single(key_slot),
            wal_extent: None,
            toc_map: TocMap::default(),
        };
        let wal_location = if options.io == IoProfile::Network {
            WalLocation::Embedded
        } else {
            options.wal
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
                options.io,
                wal_location,
                sb,
                Slot::First,
                ARENA_START,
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
        if let Some(expected) = options.expected_app_id
            && sb.app_id != expected
        {
            return Err(Error::AppIdMismatch);
        }
        if sb.required_features & FEATURE_INCOMPLETE != 0 && !options.allow_incomplete {
            return Err(Error::Incomplete);
        }
        let vault_key = sb.key_slots.unlock(unlock)?;
        Superblock::verify(&raw, &vault_key)?;
        let lock = lock::acquire(&file, &path, writable, options.lock_strategy())?;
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
        let codec = PageCodec::new(sb.container_uuid, &vault_key, write_epoch)?;
        let core = Arc::new(Core::new(
            file,
            path,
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
            lock,
            cache: RefCell::new(None),
            in_write: Cell::new(false),
            leaked_pages: Cell::new(false),
        };
        toc::configure(container.conn(), writable)?;
        Ok(container)
    }

    /// Spawns a concurrent in-process read-only handle (`Send`) sharing this
    /// container's encrypted page layer and in-memory WAL/SHM. Readers see
    /// consistent snapshots concurrently while this container writes.
    ///
    /// All spawned [`Reader`]s must be dropped before calling [`Container::close`].
    pub fn reader(&self) -> Result<Reader> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags_and_vfs(&self.db_name, flags, toc_vfs::VFS_NAME)?;
        toc::configure_reader(&conn)?;
        self.core.active_readers.fetch_add(1, Ordering::AcqRel);
        Ok(Reader {
            conn: Some(conn),
            core: self.core.clone(),
            _lock: self.lock.clone(),
            owns_vfs_name: None,
            attached_to_writer: true,
        })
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

    /// Space utilization and fragmentation statistics.
    pub fn stats(&self) -> Result<ContainerStats> {
        stats_on(&self.core, self.conn())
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
        Ok(self.core.state()?.sb.key_slots.is_locked())
    }

    /// Authenticated 16-byte application identifier recorded in the superblock.
    pub fn app_id(&self) -> Result<[u8; APP_ID_LEN]> {
        Ok(self.core.state()?.sb.app_id)
    }

    /// Number of active key slots (1 for open; 1..=16 for locked containers).
    pub fn key_slot_count(&self) -> Result<usize> {
        Ok(self.core.state()?.sb.key_slots.len())
    }

    /// Public descriptors of every active key slot.
    pub fn key_slots(&self) -> Result<Vec<SlotInfo>> {
        Ok(self.core.state()?.sb.key_slots.infos())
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

    /// Replaces all key slots with a single password or open slot. The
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
        sb.key_slots = KeySlots::from_single(slot);
        self.core.commit_superblock(&mut state, sb)
    }

    /// Adds an additional password slot to a locked container, returning its
    /// stable [`SlotId`].
    pub fn add_password_slot(&self, password: &str, kdf: KdfParams) -> Result<SlotId> {
        self.require_writable()?;
        let vault_key = *self.core.codec.vault_key();
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        let id = sb.key_slots.add_password(&vault_key, password, kdf)?;
        self.core.commit_superblock(&mut state, sb)?;
        Ok(id)
    }

    /// Adds a direct 32-byte KEK slot (recovery key, OS keychain, DPAPI) to a
    /// locked container, returning its stable [`SlotId`].
    pub fn add_raw_key_slot(
        &self,
        kek: &[u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
    ) -> Result<SlotId> {
        self.require_writable()?;
        let vault_key = *self.core.codec.vault_key();
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        let id = sb.key_slots.add_raw_key(&vault_key, kek, tag)?;
        self.core.commit_superblock(&mut state, sb)?;
        Ok(id)
    }

    /// Adds a custom-auth key slot (FIDO2/YubiKey, Touch ID, Windows Hello,
    /// KMS, X25519) wrapping the vault key under `kek` with public `tag` and up
    /// to 48 bytes of `metadata`. Returns its stable [`SlotId`].
    pub fn add_custom_slot(
        &self,
        kek: &[u8; KEY_LEN],
        tag: [u8; SLOT_TAG_LEN],
        metadata: &[u8],
    ) -> Result<SlotId> {
        self.require_writable()?;
        let vault_key = *self.core.codec.vault_key();
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        let id = sb.key_slots.add_custom(&vault_key, kek, tag, metadata)?;
        self.core.commit_superblock(&mut state, sb)?;
        Ok(id)
    }

    /// Removes the key slot with `slot_id`. Refuses to remove the last remaining
    /// slot so a locked container can never be permanently orphaned.
    pub fn remove_key_slot(&self, slot_id: SlotId) -> Result<()> {
        self.require_writable()?;
        let mut state = self.core.state()?;
        let mut sb = state.sb.clone();
        sb.key_slots.remove(slot_id)?;
        self.core.commit_superblock(&mut state, sb)
    }

    /// Writes a self-contained, consistent, clean single-file snapshot of this
    /// container to `dest` (which must not already exist) without closing the
    /// container.
    pub fn backup_to(&self, dest: impl AsRef<Path>) -> Result<()> {
        let dest = dest.as_ref();
        if self.in_write.get() {
            return Err(Error::Invalid("cannot back up inside a write transaction"));
        }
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
            .open(dest)?;
        let copied = (|| -> Result<()> {
            let raw_sb = sb_snapshot.encode(self.core.codec.vault_key())?;
            crate::sys::pwrite(&out, &raw_sb, 0)?;
            let zeros = vec![0_u8; (ARENA_START as usize - 1) * PAGE_SIZE];
            crate::sys::pwrite(&out, &zeros, PAGE_SIZE as u64)?;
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
            // Rewrite SQLite page 1's header from WAL (2, 2) to rollback (1, 1)
            // in the backup so it opens as a clean single-file container.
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
        if self.core.active_readers.load(Ordering::Acquire) > 0 {
            return Err(Error::Invalid(
                "cannot close container while concurrent readers are still open",
            ));
        }
        let Some(conn) = self.conn.take() else {
            return Ok(());
        };
        let writable = self.core.writable;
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
            sb.wal_extent = None;
            self.core.commit_superblock(&mut state, sb)?;
        }
        Ok(())
    }

    // ---- settings ----------------------------------------------------------

    /// An application setting (`nvlhd_app_settings`).
    pub fn app_setting(&self, key: &str) -> Result<Option<Vec<u8>>> {
        app_setting_on(self.conn(), key)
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

pub(crate) fn app_setting_on(conn: &Connection, key: &str) -> Result<Option<Vec<u8>>> {
    Ok(conn
        .prepare_cached("SELECT value FROM nvlhd_app_settings WHERE key = ?1")?
        .query_row(params![key], |row| row.get(0))
        .optional()?)
}

pub const APP_SCHEMA_VERSION_KEY: &str = "app_schema_version";

impl Drop for Container {
    fn drop(&mut self) {
        let _ = self.close_inner();
    }
}

/// A compile-time read-only, `Send` handle to a container.
///
/// Created either concurrently from an open [`Container::reader`] (sharing its
/// in-memory WAL/SHM to read consistent snapshots while the writer commits on
/// another thread), or standalone via [`Reader::open_read_only`]. Write
/// operations do not exist on this type.
pub struct Reader {
    conn: Option<Connection>,
    core: Arc<Core>,
    _lock: Arc<LockToken>,
    owns_vfs_name: Option<String>,
    attached_to_writer: bool,
}

// Compile-time guarantee: both `Reader` and `StreamReader` can move across threads.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<Reader>();
    assert_send::<StreamReader>();
};

impl Reader {
    /// Opens an existing container strictly read-only. Write operations are
    /// unrepresentable on the returned [`Reader`].
    pub fn open_read_only(
        path: impl AsRef<Path>,
        unlock: Unlock<'_>,
        mut options: OpenOptions,
    ) -> Result<Self> {
        options.read_only = true;
        let path: PathBuf = path.as_ref().to_path_buf();
        let file = FsOpenOptions::new().read(true).write(false).open(&path)?;
        let (sb, slot, raw) = read_superblocks(&file)?;
        if let Some(expected) = options.expected_app_id
            && sb.app_id != expected
        {
            return Err(Error::AppIdMismatch);
        }
        if sb.required_features & FEATURE_INCOMPLETE != 0 && !options.allow_incomplete {
            return Err(Error::Incomplete);
        }
        let vault_key = sb.key_slots.unlock(unlock)?;
        Superblock::verify(&raw, &vault_key)?;
        let lock = lock::acquire(&file, &path, false, options.lock_strategy())?;
        let file_pages = file.metadata()?.len().div_ceil(PAGE_SIZE as u64);
        let toc_end = sb.toc_map.end_page();
        let wal_end = sb.wal_extent.map_or(0, PageSpan::end);
        let wal_location = options.wal_location(sb.wal_extent.is_some());
        let codec = PageCodec::new(sb.container_uuid, &vault_key, sb.key_epoch)?;
        let core = Arc::new(Core::new(
            file,
            path,
            codec,
            false,
            options.sync,
            options.io,
            wal_location,
            sb,
            slot,
            file_pages.max(toc_end).max(wal_end).max(ARENA_START),
            file_pages,
        ));
        let db_name = toc_vfs::register(core.clone())?;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = match Connection::open_with_flags_and_vfs(&db_name, flags, toc_vfs::VFS_NAME) {
            Ok(conn) => conn,
            Err(error) => {
                toc_vfs::unregister(&db_name);
                return Err(error.into());
            }
        };
        toc::configure_reader(&conn)?;
        toc::check_version(&conn)?;
        Ok(Self {
            conn: Some(conn),
            core,
            _lock: lock,
            owns_vfs_name: Some(db_name),
            attached_to_writer: false,
        })
    }

    fn conn(&self) -> &Connection {
        self.conn.as_ref().expect("reader connection open until drop")
    }

    pub fn path(&self) -> &Path {
        &self.core.path
    }

    pub fn stats(&self) -> Result<ContainerStats> {
        stats_on(&self.core, self.conn())
    }

    pub fn object(&self, id: &str) -> Result<Option<ObjectInfo>> {
        crate::model::object_on(self.conn(), id)
    }

    pub fn object_count(&self) -> Result<u64> {
        crate::model::object_count_on(self.conn())
    }

    pub fn object_ids(&self) -> Result<Vec<String>> {
        crate::model::object_ids_on(self.conn())
    }

    pub fn meta_encoded(&self, object_id: &str, name: &str) -> Result<Option<Encoded>> {
        crate::model::meta_encoded_on(self.conn(), object_id, name)
    }

    pub fn meta(&self, object_id: &str, name: &str) -> Result<Option<Vec<u8>>> {
        self.meta_encoded(object_id, name)?
            .map(Encoded::decode)
            .transpose()
    }

    pub fn stream_info(&self, object_id: &str, name: &str) -> Result<Option<StreamInfo>> {
        stream_info_on(self.conn(), object_id, name)
    }

    pub fn stream_extents(&self, object_id: &str, name: &str) -> Result<Vec<Extent>> {
        Ok(stream_layout_on(self.conn(), object_id, name)?
            .map(|layout| layout.extents)
            .unwrap_or_default())
    }

    pub fn read_stream_encoded(&self, object_id: &str, name: &str) -> Result<Encoded> {
        Ok(read_stream_with_info_on(self.conn(), &self.core, object_id, name)?.0)
    }

    pub fn read_stream(&self, object_id: &str, name: &str) -> Result<Vec<u8>> {
        self.read_stream_encoded(object_id, name)?.decode()
    }

    pub fn read_stream_into(&self, object_id: &str, name: &str, out: &mut Vec<u8>) -> Result<()> {
        read_stream_into_on(self.conn(), &self.core, object_id, name, out)
    }

    pub fn read_stream_range(
        &self,
        object_id: &str,
        name: &str,
        offset: u64,
        len: u64,
    ) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.read_stream_range_into(object_id, name, offset, len, &mut out)?;
        Ok(out)
    }

    pub fn read_stream_range_into(
        &self,
        object_id: &str,
        name: &str,
        offset: u64,
        len: u64,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        read_stream_range_into_on(self.conn(), &self.core, object_id, name, offset, len, out)
    }

    pub fn open_stream(&self, object_id: &str, name: &str) -> Result<StreamReader> {
        let layout = stream_layout_on(self.conn(), object_id, name)?
            .ok_or(Error::NotFound("stream"))?;
        Ok(open_stream_from_layout(self.core.clone(), layout))
    }

    pub fn find_tag(&self, namespace: &str, text: &str) -> Result<Option<String>> {
        let norm = normalize_cow(text);
        crate::model::find_tag_norm_on(self.conn(), namespace, &norm)
    }

    pub fn tag_info(&self, id: &str) -> Result<Option<TagInfo>> {
        crate::model::tag_info_on(self.conn(), id)
    }

    pub fn object_tag_ids(&self, object_id: &str) -> Result<Vec<(String, Option<i64>)>> {
        crate::model::object_tag_ids_on(self.conn(), object_id)
    }

    pub fn collections(&self) -> Result<Vec<CollectionInfo>> {
        crate::model::collections_on(self.conn())
    }

    pub fn object_collection_ids(&self, object_id: &str) -> Result<Vec<String>> {
        crate::model::object_collection_ids_on(self.conn(), object_id)
    }

    pub fn app_setting(&self, key: &str) -> Result<Option<Vec<u8>>> {
        app_setting_on(self.conn(), key)
    }

    pub fn app_setting_str(&self, key: &str) -> Result<Option<String>> {
        self.app_setting(key)?
            .map(|value| String::from_utf8(value).map_err(|_| Error::corrupt("setting utf8")))
            .transpose()
    }

    pub fn prepare_raw_query(&self, sql: &str) -> Result<RawQueryStmt<'_>> {
        crate::raw_sql::prepare_read(self.conn(), sql)
    }

    pub fn raw_query<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        self.prepare_raw_query(sql)?.query(params, map)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.close();
        }
        if let Some(name) = self.owns_vfs_name.take() {
            toc_vfs::unregister(&name);
        }
        if self.attached_to_writer {
            self.core.active_readers.fetch_sub(1, Ordering::AcqRel);
        }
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
