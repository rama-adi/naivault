//! The SQLite VFS that stores the index inside the container, and the
//! format of its write-ahead log and rollback journal.
//!
//! - Main database: logical pages map through the superblock's `toc_map`
//!   to arena pages ([`crate::index`]). `xFileSize` reports the mapped
//!   capacity; SQLite's own header page count ignores the spare pages.
//!   Writes are staged sealed and flushed in sorted contiguous runs on
//!   `xSync` (or every [`IO_PAGES`](crate::pages::IO_PAGES) pages), which
//!   turns a checkpoint into few large writes.
//! - Write-ahead log: the storage's [`Part::Wal`]
//!   ([`WalLocation::Sidecar`]; `<container>-wal` for a `FileStorage`), or
//!   an arena extent recorded in the superblock's `wal_start`/`wal_pages`
//!   ([`WalLocation::Embedded`], so the container stays one file while
//!   open; at least [`INITIAL_EMBEDDED_WAL_PAGES`](crate::pages::INITIAL_EMBEDDED_WAL_PAGES)).
//!   One [`Sidecar`] in [`Core`] serves the writer and every in-process
//!   [`Reader`](crate::Reader) connection.
//! - Rollback journal: the storage's [`Part::Journal`], or memory for a
//!   storage without one ([`Core::part_storage`]). It exists only while the
//!   index is out of log mode: while a container is created, and while
//!   close switches it to `DELETE`, which rewrites index page 1 alone.
//! - Shared memory and locks: `xShm*` and `xLock` work in memory, so
//!   connections in this process share a log index with no `-shm` file.
//!   Other processes never open the container while it is writable (the
//!   storage lock), so nothing needs to be shared across processes.
//! - Temporary files are refused; connections run with `temp_store = MEMORY`.
//!
//! # Commits and checkpoints
//!
//! If a write transaction wrote stream pages, it orders them to storage
//! before `COMMIT` ([`Core::order_data`]: a sync, or `F_BARRIERFSYNC` under
//! [`SyncMode::Full`](crate::SyncMode::Full) on Apple platforms), so the
//! log never references undurable data. `COMMIT` appends the changed index
//! pages to the log and syncs it: one sync per commit, or two when streams
//! were written. Under `SyncMode::Full`, the log's `F_FULLFSYNC` flushes
//! the drive cache for both.
//!
//! A [`Durability::Deferred`](crate::Durability::Deferred) commit keeps the
//! data barrier and skips the log sync. The next immediate commit,
//! [`Container::sync`](crate::Container::sync), checkpoint or close makes
//! it durable, and pages it freed stay pinned until then
//! ([`crate::container::shared`]).
//!
//! Index pages reach their arena extents only at a checkpoint: automatic
//! at 4096 logged pages, and explicit before compaction, trimming, a backup
//! and close. A checkpoint copies the logged pages home, syncs the
//! container, and lets SQLite reuse the log from the start. Because the
//! index grows in the container only then, a commit reserves the extent
//! map for the index's new page count before `COMMIT`
//! ([`Core::reserve_toc`]).
//!
//! After a crash the log (sidecar or embedded) is intact up to its last
//! durable record. The next open replays its committed transactions, and a
//! hot journal if the crash hit while the index was out of log mode.
//!
//! # Sidecar format
//!
//! The log and the journal, in a part of their own or in the embedded
//! extent, share one format, in physical pages of 4096 bytes:
//!
//! | Page | Contents |
//! | --- | --- |
//! | 0 | Plaintext [`SidecarHeader`], 44 bytes, zero-padded: magic `"NVLHDJ\0\x01"` (0..8), `container_uuid` (8..24), random `sidecar_id` (24..40), CRC-32C of bytes 0..40 (40..44) |
//! | 1, 2 | Commit records: [`RecordHead`] (`seq: u64`, `len: u64` the file length in bytes, `seal: [u8; 32]`), then the file's partial last chunk (`len % 4000` bytes), zero-padded |
//! | `k + 3` | Data chunk `k`: file bytes `k * 4000 .. (k + 1) * 4000`, rest of the payload zero |
//!
//! Every page after page 0 is sealed with domain 1, `page_number` its page
//! index in the sidecar (relative to the extent for an embedded log), and
//! `file_id = sidecar_id`. A record's `seal` is SHA-256 over the GCM tags
//! of data chunks `0 .. len / 4000`, in order. A chunk is 4000 bytes, not
//! 4064, so a record holds its head and a partial chunk in one page.
//!
//! Loading: if the header fails, or its `container_uuid` is not the
//! container's, the file is empty. Otherwise it holds the bytes of the
//! newest record (highest `seq`) that authenticates and whose full chunks
//! all authenticate and match its `seal`: those chunks, then the record's
//! partial chunk. With no such record the file is empty, and the next write
//! starts over under a new `sidecar_id`.
//!
//! Writes stay in memory until SQLite syncs or closes the file. A flush
//! writes any changed full chunks, then writes a commit record for the
//! whole file with `seq + 1` into the slot that the last sync did not make
//! durable ([`RecordState`]), so the last durable record is never
//! overwritten. SQLite rewrites a log from the start only after a
//! checkpoint syncs it home, and rewrites a journal header only after its
//! transaction ends, so live chunks covered by the durable record are not
//! overwritten while they matter, and the partial tail chunk lives inside
//! the record itself.
//!
//! A crash during a flush, even with a torn page, leaves either the
//! previous synced file or the new one. This lets the VFS advertise
//! `SQLITE_IOCAP_SAFE_APPEND` (SQLite trusts a journal's size instead of
//! syncing a record count) and `SQLITE_IOCAP_POWERSAFE_OVERWRITE` (SQLite
//! skips padding log commits to sector boundaries).

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};

use rusqlite::ffi;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::crypto::page_crypto::{
    Domain, PAGE_SIZE, PAYLOAD_LEN, PageBuf, TAG_LEN, TagBuf, page_tag,
};
use crate::error::{Error, Result};
use crate::format::codec::{Seal, TagSink};
use crate::format::superblock::crc32c;
use crate::pages::{Core, PageSpan, Slot, WalLocation};
use crate::storage::{OpenMode, Part, StorageFile, read_or_zero};

pub(crate) const VFS_NAME: &str = "nvlhd";
const VFS_NAME_C: &CStr = c"nvlhd";
const JOURNAL_SUFFIX: &str = "-journal";
const WAL_SUFFIX: &str = "-wal";
const MAX_PATHNAME: c_int = 512;

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

/// Open containers by the database name their connections use.
static REGISTRY: LazyLock<Mutex<HashMap<String, Arc<Core>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registers the VFS once and makes `core` openable as a database; returns
/// the name to open it by.
pub(crate) fn register(core: Arc<Core>) -> Result<String> {
    ensure_vfs()?;
    let name = format!("nvlhd-{}", uuid::Uuid::new_v4().simple());
    REGISTRY
        .lock()
        .map_err(|_| Error::corrupt("vfs registry poisoned"))?
        .insert(name.clone(), core);
    Ok(name)
}

pub(crate) fn unregister(name: &str) {
    let core = REGISTRY
        .lock()
        .ok()
        .and_then(|mut registry| registry.remove(name));
    // Every connection is closed by now. A log no connection deleted (the
    // writer closed with readers open, and readers cannot delete it) still
    // sits in the core and holds it: drop it, or the core and its locked
    // file would never be freed. The file keeps the log for the next open.
    let wal = core.and_then(|core| core.shared_wal.lock().ok()?.take());
    drop(wal);
}

fn lookup(name: &str) -> Option<Arc<Core>> {
    REGISTRY.lock().ok()?.get(name).cloned()
}

// ---- in-process SQLite main-DB lock table & SHM state --------------------

pub(crate) struct DbLockState {
    holders: HashMap<u64, c_int>,
}

impl DbLockState {
    pub(crate) fn new() -> Self {
        Self {
            holders: HashMap::new(),
        }
    }

    fn lock(&mut self, conn_id: u64, level: c_int) -> c_int {
        let current = self
            .holders
            .get(&conn_id)
            .copied()
            .unwrap_or(ffi::SQLITE_LOCK_NONE);
        if level <= current {
            return ffi::SQLITE_OK;
        }
        let conflict = self.holders.iter().any(|(&other, &other_lvl)| {
            if other == conn_id {
                return false;
            }
            match level {
                ffi::SQLITE_LOCK_SHARED => other_lvl >= ffi::SQLITE_LOCK_PENDING,
                ffi::SQLITE_LOCK_RESERVED => other_lvl >= ffi::SQLITE_LOCK_RESERVED,
                ffi::SQLITE_LOCK_PENDING => other_lvl >= ffi::SQLITE_LOCK_PENDING,
                ffi::SQLITE_LOCK_EXCLUSIVE => other_lvl >= ffi::SQLITE_LOCK_SHARED,
                _ => false,
            }
        });
        if conflict {
            return ffi::SQLITE_BUSY;
        }
        self.holders.insert(conn_id, level);
        ffi::SQLITE_OK
    }

    fn unlock(&mut self, conn_id: u64, level: c_int) -> c_int {
        if level <= ffi::SQLITE_LOCK_NONE {
            self.holders.remove(&conn_id);
        } else if let Some(cur) = self.holders.get_mut(&conn_id)
            && *cur > level
        {
            *cur = level;
        }
        ffi::SQLITE_OK
    }

    fn check_reserved(&self, conn_id: u64) -> bool {
        self.holders
            .iter()
            .any(|(&other, &lvl)| other != conn_id && lvl >= ffi::SQLITE_LOCK_RESERVED)
    }

    fn release(&mut self, conn_id: u64) {
        self.holders.remove(&conn_id);
    }
}

const SHM_NLOCK: usize = 8;

#[derive(Default)]
struct ShmLockSlot {
    exclusive: Option<u64>,
    shared: Vec<u64>,
}

/// In-memory WAL-index shared-memory regions (`xShmMap`) and 8 lock slots
/// (`xShmLock`), shared by all SQLite connections in this process with zero
/// `-shm` files on disk.
pub(crate) struct ShmState {
    /// Each region lives behind its own `Box<[u8]>` so pointers handed to
    /// SQLite remain stable even when new regions are appended.
    regions: Vec<Box<[u8]>>,
    locks: [ShmLockSlot; SHM_NLOCK],
    mapped_conns: Vec<u64>,
}

impl ShmState {
    pub(crate) fn new() -> Self {
        Self {
            regions: Vec::new(),
            locks: std::array::from_fn(|_| ShmLockSlot::default()),
            mapped_conns: Vec::new(),
        }
    }

    fn map(&mut self, conn_id: u64, region: usize, size: usize, extend: bool) -> Option<*mut u8> {
        if !self.mapped_conns.contains(&conn_id) {
            self.mapped_conns.push(conn_id);
        }
        if region >= self.regions.len() {
            if !extend {
                return None;
            }
            while self.regions.len() <= region {
                self.regions.push(vec![0_u8; size].into_boxed_slice());
            }
        }
        Some(self.regions[region].as_mut_ptr())
    }

    fn lock(&mut self, conn_id: u64, offset: usize, n: usize, flags: c_int) -> c_int {
        if offset + n > SHM_NLOCK {
            return ffi::SQLITE_IOERR_SHMLOCK;
        }
        let is_lock = flags & ffi::SQLITE_SHM_LOCK != 0;
        let is_exclusive = flags & ffi::SQLITE_SHM_EXCLUSIVE != 0;
        if is_lock {
            for slot in &self.locks[offset..offset + n] {
                if is_exclusive {
                    let busy = slot.exclusive.is_some_and(|owner| owner != conn_id)
                        || slot.shared.iter().any(|&owner| owner != conn_id);
                    if busy {
                        return ffi::SQLITE_BUSY;
                    }
                } else if slot.exclusive.is_some_and(|owner| owner != conn_id) {
                    return ffi::SQLITE_BUSY;
                }
            }
            for slot in &mut self.locks[offset..offset + n] {
                if is_exclusive {
                    slot.shared.retain(|&owner| owner != conn_id);
                    slot.exclusive = Some(conn_id);
                } else if !slot.shared.contains(&conn_id) {
                    slot.shared.push(conn_id);
                }
            }
        } else {
            for slot in &mut self.locks[offset..offset + n] {
                if is_exclusive {
                    if slot.exclusive == Some(conn_id) {
                        slot.exclusive = None;
                    }
                } else {
                    slot.shared.retain(|&owner| owner != conn_id);
                }
            }
        }
        ffi::SQLITE_OK
    }

    fn unmap(&mut self, conn_id: u64, delete_flag: bool) {
        for slot in &mut self.locks {
            if slot.exclusive == Some(conn_id) {
                slot.exclusive = None;
            }
            slot.shared.retain(|&owner| owner != conn_id);
        }
        self.mapped_conns.retain(|&owner| owner != conn_id);
        if delete_flag && self.mapped_conns.is_empty() {
            self.regions.clear();
        }
    }
}

#[allow(dead_code)]
struct VfsPtr(*mut ffi::sqlite3_vfs);
// SAFETY: the VFS struct is leaked, never mutated after registration, and
// SQLite itself synchronizes access to registered VFS objects.
unsafe impl Send for VfsPtr {}
unsafe impl Sync for VfsPtr {}

static VFS: OnceLock<std::result::Result<VfsPtr, c_int>> = OnceLock::new();

fn ensure_vfs() -> Result<()> {
    let registered = VFS.get_or_init(|| {
        // SAFETY: sqlite3_vfs_find with NULL returns the default VFS, which
        // lives for the whole process.
        let default = unsafe { ffi::sqlite3_vfs_find(std::ptr::null()) };
        if default.is_null() {
            return Err(ffi::SQLITE_ERROR);
        }
        let vfs = Box::new(ffi::sqlite3_vfs {
            iVersion: 2,
            szOsFile: std::mem::size_of::<NvFile>() as c_int,
            mxPathname: MAX_PATHNAME,
            pNext: std::ptr::null_mut(),
            zName: VFS_NAME_C.as_ptr(),
            pAppData: default.cast(),
            xOpen: Some(x_open),
            xDelete: Some(x_delete),
            xAccess: Some(x_access),
            xFullPathname: Some(x_full_pathname),
            xDlOpen: None,
            xDlError: None,
            xDlSym: None,
            xDlClose: None,
            xRandomness: Some(x_randomness),
            xSleep: Some(x_sleep),
            xCurrentTime: Some(x_current_time),
            xGetLastError: Some(x_get_last_error),
            xCurrentTimeInt64: Some(x_current_time_int64),
            xSetSystemCall: None,
            xGetSystemCall: None,
            xNextSystemCall: None,
        });
        let raw = Box::into_raw(vfs);
        // SAFETY: `raw` is a valid, leaked VFS object.
        let rc = unsafe { ffi::sqlite3_vfs_register(raw, 0) };
        if rc != ffi::SQLITE_OK {
            return Err(rc);
        }
        Ok(VfsPtr(raw))
    });
    match registered {
        Ok(_) => Ok(()),
        Err(code) => Err(Error::Db(rusqlite::Error::SqliteFailure(
            ffi::Error::new(*code),
            Some("registering the nvlhd VFS".into()),
        ))),
    }
}

fn default_vfs(vfs: *mut ffi::sqlite3_vfs) -> *mut ffi::sqlite3_vfs {
    // SAFETY: our VFS object is valid for the process; pAppData holds the
    // default VFS pointer set at registration.
    unsafe { (*vfs).pAppData.cast() }
}

/// What SQLite allocates per open file (`szOsFile`). `base` must come first.
#[repr(C)]
struct NvFile {
    base: ffi::sqlite3_file,
    kind: *mut FileKind,
}

enum FileKind {
    Main {
        core: Arc<Core>,
        conn_id: u64,
        read_only: bool,
    },
    /// Rollback journal: private to one connection.
    Journal(Sidecar),
    /// Write-ahead log: shared across the writer and all concurrent in-process readers.
    SharedWal {
        wal: Arc<RwLock<Sidecar>>,
        read_only: bool,
    },
}

static IO_METHODS: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 2,
    xClose: Some(x_close),
    xRead: Some(x_read),
    xWrite: Some(x_write),
    xTruncate: Some(x_truncate),
    xSync: Some(x_sync),
    xFileSize: Some(x_file_size),
    xLock: Some(x_lock),
    xUnlock: Some(x_unlock),
    xCheckReservedLock: Some(x_check_reserved_lock),
    xFileControl: Some(x_file_control),
    xSectorSize: Some(x_sector_size),
    xDeviceCharacteristics: Some(x_device_characteristics),
    xShmMap: Some(x_shm_map),
    xShmLock: Some(x_shm_lock),
    xShmBarrier: Some(x_shm_barrier),
    xShmUnmap: Some(x_shm_unmap),
    xFetch: None,
    xUnfetch: None,
};

fn c_str<'a>(name: *const c_char) -> Option<&'a str> {
    if name.is_null() {
        return None;
    }
    // SAFETY: SQLite passes NUL-terminated file names.
    unsafe { CStr::from_ptr(name) }.to_str().ok()
}

/// The registered container a database, log or journal name belongs to.
fn resolve(name: &str) -> Option<(Arc<Core>, Role)> {
    if let Some(main) = name.strip_suffix(JOURNAL_SUFFIX) {
        lookup(main).map(|core| (core, Role::Journal))
    } else if let Some(main) = name.strip_suffix(WAL_SUFFIX) {
        lookup(main).map(|core| (core, Role::Wal))
    } else {
        lookup(name).map(|core| (core, Role::Main))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Main,
    Journal,
    Wal,
}

fn open_or_get_shared_wal(
    core: Arc<Core>,
    create: bool,
    read_only: bool,
) -> Result<Arc<RwLock<Sidecar>>> {
    let mut slot = core
        .shared_wal
        .lock()
        .map_err(|_| Error::corrupt("shared wal lock poisoned"))?;
    if let Some(existing) = slot.as_ref() {
        return Ok(existing.clone());
    }
    let use_embedded = core.wal_location == WalLocation::Embedded || core.wal_extent()?.is_some();
    let sidecar = if use_embedded {
        Sidecar::open_embedded(core.clone(), create, read_only)?
    } else {
        Sidecar::open_part(core.clone(), Part::Wal, create, read_only)?
    };
    let shared = Arc::new(RwLock::new(sidecar));
    *slot = Some(shared.clone());
    Ok(shared)
}

unsafe extern "C" fn x_open(
    _vfs: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    out_flags: *mut c_int,
) -> c_int {
    let nv = file.cast::<NvFile>();
    // SAFETY: SQLite hands us szOsFile writable bytes; clear pMethods first so
    // a failed open is never closed.
    unsafe {
        (*nv).base.pMethods = std::ptr::null();
        (*nv).kind = std::ptr::null_mut();
    }
    let Some((core, role)) = c_str(name).and_then(resolve) else {
        return ffi::SQLITE_CANTOPEN;
    };
    let read_only_flag = flags & ffi::SQLITE_OPEN_READONLY != 0 || !core.writable;
    let create = flags & ffi::SQLITE_OPEN_CREATE != 0;
    let kind = if flags & ffi::SQLITE_OPEN_MAIN_DB != 0 && role == Role::Main {
        let conn_id = NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed);
        FileKind::Main {
            core,
            conn_id,
            read_only: read_only_flag,
        }
    } else if flags & ffi::SQLITE_OPEN_MAIN_JOURNAL != 0 && role == Role::Journal {
        match Sidecar::open_part(core, Part::Journal, create, read_only_flag) {
            Ok(sidecar) => FileKind::Journal(sidecar),
            Err(_) => return ffi::SQLITE_CANTOPEN,
        }
    } else if flags & ffi::SQLITE_OPEN_WAL != 0 && role == Role::Wal {
        match open_or_get_shared_wal(core, create, read_only_flag) {
            Ok(wal) => FileKind::SharedWal {
                wal,
                read_only: read_only_flag,
            },
            Err(_) => return ffi::SQLITE_CANTOPEN,
        }
    } else {
        return ffi::SQLITE_CANTOPEN;
    };
    let read_only = match &kind {
        FileKind::Main { read_only, .. } => *read_only,
        FileKind::Journal(sidecar) => sidecar.is_read_only(),
        FileKind::SharedWal { read_only, .. } => *read_only,
    };
    // SAFETY: as above; `kind` is reclaimed in x_close.
    unsafe {
        (*nv).kind = Box::into_raw(Box::new(kind));
        (*nv).base.pMethods = &IO_METHODS;
        if !out_flags.is_null() {
            *out_flags = if read_only {
                (flags & !ffi::SQLITE_OPEN_READWRITE) | ffi::SQLITE_OPEN_READONLY
            } else {
                flags
            };
        }
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_delete(
    _vfs: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    sync_dir_flag: c_int,
) -> c_int {
    let Some((core, role)) = c_str(name).and_then(resolve) else {
        return ffi::SQLITE_IOERR_DELETE;
    };
    match role {
        Role::Main => ffi::SQLITE_IOERR_DELETE,
        Role::Journal => delete_part(&core, Part::Journal, sync_dir_flag),
        Role::Wal => {
            if let Ok(mut slot) = core.shared_wal.lock() {
                *slot = None;
            }
            if let Ok(Some(extent)) = core.wal_extent() {
                // Zero page 0 of the embedded WAL extent so it loads as empty.
                let zero = [0_u8; PAGE_SIZE];
                if core
                    .pwrite(&zero, extent.start() * PAGE_SIZE as u64)
                    .is_err()
                {
                    return ffi::SQLITE_IOERR_DELETE;
                }
                if core.sync().is_err() {
                    return ffi::SQLITE_IOERR_DELETE;
                }
                return ffi::SQLITE_OK;
            }
            delete_part(&core, Part::Wal, sync_dir_flag)
        }
    }
}

/// `xDelete` of the write-ahead log or journal part.
fn delete_part(core: &Core, part: Part, sync_dir_flag: c_int) -> c_int {
    let storage = core.part_storage(part);
    match storage.exists(part) {
        Ok(true) => {}
        Ok(false) => return ffi::SQLITE_IOERR_DELETE_NOENT,
        Err(_) => return ffi::SQLITE_IOERR_DELETE,
    }
    if storage.remove(part).is_err() {
        return ffi::SQLITE_IOERR_DELETE;
    }
    if sync_dir_flag != 0 && storage.sync_layout(core.sync_mode).is_err() {
        return ffi::SQLITE_IOERR_DIR_FSYNC;
    }
    ffi::SQLITE_OK
}

/// Whether `part` exists and holds bytes, for `xAccess`.
fn part_has_bytes(core: &Core, part: Part) -> bool {
    let storage = core.part_storage(part);
    matches!(storage.exists(part), Ok(true))
        && storage
            .open(part, OpenMode::Read)
            .and_then(|file| file.len())
            .is_ok_and(|len| len > 0)
}

fn embedded_wal_exists(core: &Core) -> bool {
    let Ok(Some(extent)) = core.wal_extent() else {
        return false;
    };
    let mut page: PageBuf = [0_u8; PAGE_SIZE];
    let Ok(read) = core.pread(&mut page, extent.start() * PAGE_SIZE as u64) else {
        return false;
    };
    let Ok((header, _)) = SidecarHeader::ref_from_prefix(&page[..read]) else {
        return false;
    };
    header.magic == SIDECAR_MAGIC
        && header.container_uuid == *core.codec.uuid()
        && crc32c(&header.as_bytes()[..SIDECAR_CRC_AT]) == header.crc32c.get()
}

unsafe extern "C" fn x_access(
    _vfs: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    _flags: c_int,
    out: *mut c_int,
) -> c_int {
    let exists = match c_str(name).and_then(resolve) {
        Some((_, Role::Main)) => true,
        Some((core, Role::Journal)) => part_has_bytes(&core, Part::Journal),
        Some((core, Role::Wal)) => {
            if let Ok(slot) = core.shared_wal.lock()
                && let Some(wal) = slot.as_ref()
                && let Ok(guard) = wal.read()
                && guard.len() > 0
            {
                true
            } else if core.wal_location == WalLocation::Embedded
                || core.wal_extent().ok().flatten().is_some()
            {
                embedded_wal_exists(&core)
            } else {
                part_has_bytes(&core, Part::Wal)
            }
        }
        None => false,
    };
    // SAFETY: SQLite passes a valid out pointer.
    unsafe { *out = c_int::from(exists) };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_full_pathname(
    _vfs: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    n_out: c_int,
    out: *mut c_char,
) -> c_int {
    let Some(name) = c_str(name) else {
        return ffi::SQLITE_CANTOPEN;
    };
    let bytes = name.as_bytes();
    if bytes.len() + 1 > n_out as usize {
        return ffi::SQLITE_CANTOPEN;
    }
    // SAFETY: `out` has room for n_out bytes, checked above.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), out.cast::<u8>(), bytes.len());
        *out.add(bytes.len()) = 0;
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_randomness(vfs: *mut ffi::sqlite3_vfs, n: c_int, out: *mut c_char) -> c_int {
    let default = default_vfs(vfs);
    // SAFETY: delegating to the default VFS with SQLite's own arguments.
    unsafe { (*default).xRandomness.map_or(0, |f| f(default, n, out)) }
}

unsafe extern "C" fn x_sleep(vfs: *mut ffi::sqlite3_vfs, micros: c_int) -> c_int {
    let default = default_vfs(vfs);
    // SAFETY: as above.
    unsafe { (*default).xSleep.map_or(0, |f| f(default, micros)) }
}

unsafe extern "C" fn x_current_time(vfs: *mut ffi::sqlite3_vfs, out: *mut f64) -> c_int {
    let default = default_vfs(vfs);
    // SAFETY: as above.
    unsafe {
        (*default)
            .xCurrentTime
            .map_or(ffi::SQLITE_ERROR, |f| f(default, out))
    }
}

unsafe extern "C" fn x_current_time_int64(
    vfs: *mut ffi::sqlite3_vfs,
    out: *mut ffi::sqlite3_int64,
) -> c_int {
    let default = default_vfs(vfs);
    // SAFETY: as above.
    unsafe {
        (*default)
            .xCurrentTimeInt64
            .map_or(ffi::SQLITE_ERROR, |f| f(default, out))
    }
}

unsafe extern "C" fn x_get_last_error(
    vfs: *mut ffi::sqlite3_vfs,
    n: c_int,
    out: *mut c_char,
) -> c_int {
    let default = default_vfs(vfs);
    // SAFETY: as above.
    unsafe { (*default).xGetLastError.map_or(0, |f| f(default, n, out)) }
}

fn kind<'a>(file: *mut ffi::sqlite3_file) -> &'a mut FileKind {
    // SAFETY: SQLite only calls io methods on files x_open set up, so `kind`
    // points to a live FileKind; SQLite never calls one file handle concurrently.
    unsafe { &mut *(*file.cast::<NvFile>()).kind }
}

unsafe extern "C" fn x_close(file: *mut ffi::sqlite3_file) -> c_int {
    let nv = file.cast::<NvFile>();
    // SAFETY: reclaims the Box leaked in x_open, exactly once.
    let kind = unsafe { Box::from_raw((*nv).kind) };
    // SAFETY: as above.
    unsafe { (*nv).kind = std::ptr::null_mut() };
    match *kind {
        FileKind::Main {
            core,
            conn_id,
            read_only,
        } => {
            if let Ok(mut locks) = core.db_locks.lock() {
                locks.release(conn_id);
            }
            if let Ok(mut shm) = core.shm.lock() {
                shm.unmap(conn_id, false);
            }
            if !read_only && core.flush_toc_staged().is_err() {
                return ffi::SQLITE_IOERR_CLOSE;
            }
            ffi::SQLITE_OK
        }
        FileKind::Journal(mut sidecar) => match sidecar.flush() {
            Ok(()) => ffi::SQLITE_OK,
            Err(_) => ffi::SQLITE_IOERR_CLOSE,
        },
        FileKind::SharedWal { wal, read_only } => {
            if read_only {
                return ffi::SQLITE_OK;
            }
            match wal.write().ok().map(|mut w| w.flush()) {
                Some(Ok(())) => ffi::SQLITE_OK,
                _ => ffi::SQLITE_IOERR_CLOSE,
            }
        }
    }
}

unsafe extern "C" fn x_read(
    file: *mut ffi::sqlite3_file,
    buf: *mut c_void,
    amount: c_int,
    offset: ffi::sqlite3_int64,
) -> c_int {
    // SAFETY: SQLite passes a buffer of `amount` writable bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), amount as usize) };
    let result = match kind(file) {
        FileKind::Main { core, .. } => core.toc_read(offset as u64, out),
        FileKind::Journal(sidecar) => Ok(sidecar.read(offset as u64, out)),
        FileKind::SharedWal { wal, .. } => match wal.read() {
            Ok(sidecar) => Ok(sidecar.read(offset as u64, out)),
            Err(_) => Err(Error::corrupt("shared wal lock poisoned")),
        },
    };
    match result {
        Ok(false) => ffi::SQLITE_OK,
        Ok(true) => ffi::SQLITE_IOERR_SHORT_READ,
        Err(_) => ffi::SQLITE_IOERR_READ,
    }
}

unsafe extern "C" fn x_write(
    file: *mut ffi::sqlite3_file,
    buf: *const c_void,
    amount: c_int,
    offset: ffi::sqlite3_int64,
) -> c_int {
    // SAFETY: SQLite passes `amount` readable bytes.
    let data = unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), amount as usize) };
    let result = match kind(file) {
        FileKind::Main {
            core, read_only, ..
        } => {
            if *read_only {
                Err(Error::ReadOnly)
            } else {
                core.toc_write(offset as u64, data)
            }
        }
        FileKind::Journal(sidecar) => sidecar.write(offset as u64, data),
        FileKind::SharedWal { wal, read_only } => {
            if *read_only {
                Err(Error::ReadOnly)
            } else {
                match wal.write() {
                    Ok(mut sidecar) => sidecar.write(offset as u64, data),
                    Err(_) => Err(Error::corrupt("shared wal lock poisoned")),
                }
            }
        }
    };
    match result {
        Ok(()) => ffi::SQLITE_OK,
        Err(Error::Unsupported(_)) => ffi::SQLITE_FULL,
        Err(_) => ffi::SQLITE_IOERR_WRITE,
    }
}

unsafe extern "C" fn x_truncate(file: *mut ffi::sqlite3_file, size: ffi::sqlite3_int64) -> c_int {
    match kind(file) {
        // Mapped pages stay mapped; only compaction returns index space.
        FileKind::Main { .. } => ffi::SQLITE_OK,
        FileKind::Journal(sidecar) => {
            sidecar.truncate(size as u64);
            ffi::SQLITE_OK
        }
        FileKind::SharedWal { wal, read_only } => {
            if *read_only {
                return ffi::SQLITE_IOERR_TRUNCATE;
            }
            if let Ok(mut sidecar) = wal.write() {
                sidecar.truncate(size as u64);
                ffi::SQLITE_OK
            } else {
                ffi::SQLITE_IOERR_TRUNCATE
            }
        }
    }
}

unsafe extern "C" fn x_sync(file: *mut ffi::sqlite3_file, _flags: c_int) -> c_int {
    let result = match kind(file) {
        FileKind::Main { core, .. } => core.sync(),
        FileKind::Journal(sidecar) => sidecar.sync(),
        FileKind::SharedWal { wal, read_only } => {
            if *read_only {
                Ok(())
            } else {
                match wal.write() {
                    Ok(mut sidecar) => sidecar.sync(),
                    Err(_) => Err(Error::corrupt("shared wal lock poisoned")),
                }
            }
        }
    };
    match result {
        Ok(()) => ffi::SQLITE_OK,
        Err(_) => ffi::SQLITE_IOERR_FSYNC,
    }
}

unsafe extern "C" fn x_file_size(
    file: *mut ffi::sqlite3_file,
    out: *mut ffi::sqlite3_int64,
) -> c_int {
    let size = match kind(file) {
        FileKind::Main { core, .. } => match core.toc_capacity_bytes() {
            Ok(size) => size,
            Err(_) => return ffi::SQLITE_IOERR_FSTAT,
        },
        FileKind::Journal(sidecar) => sidecar.len() as u64,
        FileKind::SharedWal { wal, .. } => match wal.read() {
            Ok(sidecar) => sidecar.len() as u64,
            Err(_) => return ffi::SQLITE_IOERR_FSTAT,
        },
    };
    // SAFETY: SQLite passes a valid out pointer.
    unsafe { *out = size as ffi::sqlite3_int64 };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_lock(file: *mut ffi::sqlite3_file, level: c_int) -> c_int {
    match kind(file) {
        FileKind::Main { core, conn_id, .. } => core
            .db_locks
            .lock()
            .map_or(ffi::SQLITE_IOERR_LOCK, |mut l| l.lock(*conn_id, level)),
        _ => ffi::SQLITE_OK,
    }
}

unsafe extern "C" fn x_unlock(file: *mut ffi::sqlite3_file, level: c_int) -> c_int {
    match kind(file) {
        FileKind::Main { core, conn_id, .. } => core
            .db_locks
            .lock()
            .map_or(ffi::SQLITE_IOERR_UNLOCK, |mut l| l.unlock(*conn_id, level)),
        _ => ffi::SQLITE_OK,
    }
}

unsafe extern "C" fn x_check_reserved_lock(file: *mut ffi::sqlite3_file, out: *mut c_int) -> c_int {
    let reserved = match kind(file) {
        FileKind::Main { core, conn_id, .. } => core
            .db_locks
            .lock()
            .map(|l| l.check_reserved(*conn_id))
            .unwrap_or(false),
        _ => false,
    };
    // SAFETY: SQLite passes a valid out pointer.
    unsafe { *out = c_int::from(reserved) };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_shm_map(
    file: *mut ffi::sqlite3_file,
    region: c_int,
    size: c_int,
    is_write: c_int,
    out: *mut *mut c_void,
) -> c_int {
    let FileKind::Main { core, conn_id, .. } = kind(file) else {
        return ffi::SQLITE_IOERR_SHMMAP;
    };
    let Ok(mut shm) = core.shm.lock() else {
        return ffi::SQLITE_IOERR_SHMMAP;
    };
    let ptr = shm
        .map(*conn_id, region as usize, size as usize, is_write != 0)
        .map_or(std::ptr::null_mut(), |p| p.cast::<c_void>());
    // SAFETY: SQLite passes a valid out pointer.
    unsafe { *out = ptr };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_shm_lock(
    file: *mut ffi::sqlite3_file,
    offset: c_int,
    n: c_int,
    flags: c_int,
) -> c_int {
    let FileKind::Main { core, conn_id, .. } = kind(file) else {
        return ffi::SQLITE_IOERR_SHMLOCK;
    };
    core.shm
        .lock()
        .map_or(ffi::SQLITE_IOERR_SHMLOCK, |mut shm| {
            shm.lock(*conn_id, offset as usize, n as usize, flags)
        })
}

unsafe extern "C" fn x_shm_barrier(_file: *mut ffi::sqlite3_file) {
    std::sync::atomic::fence(Ordering::SeqCst);
}

unsafe extern "C" fn x_shm_unmap(file: *mut ffi::sqlite3_file, delete_flag: c_int) -> c_int {
    let FileKind::Main { core, conn_id, .. } = kind(file) else {
        return ffi::SQLITE_OK;
    };
    if let Ok(mut shm) = core.shm.lock() {
        shm.unmap(*conn_id, delete_flag != 0);
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_file_control(
    _file: *mut ffi::sqlite3_file,
    _op: c_int,
    _arg: *mut c_void,
) -> c_int {
    ffi::SQLITE_NOTFOUND
}

unsafe extern "C" fn x_sector_size(_file: *mut ffi::sqlite3_file) -> c_int {
    PAGE_SIZE as c_int
}

/// A crash during a sidecar flush leaves the last synced sidecar or the new
/// one, never torn or stray bytes ([`Sidecar`]):
/// - `SAFE_APPEND`: SQLite trusts a rollback journal's size instead of
///   writing and syncing a record count.
/// - `POWERSAFE_OVERWRITE`: SQLite does not pad log commits to a sector
///   boundary with copies of its last frame.
unsafe extern "C" fn x_device_characteristics(_file: *mut ffi::sqlite3_file) -> c_int {
    ffi::SQLITE_IOCAP_SAFE_APPEND | ffi::SQLITE_IOCAP_POWERSAFE_OVERWRITE
}

// ---- encrypted sidecar / embedded WAL storage ---------------------------

const SIDECAR_MAGIC: [u8; 8] = *b"NVLHDJ\0\x01";

/// The sidecar's plaintext header, at the start of physical page 0.
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct SidecarHeader {
    magic: [u8; 8],
    container_uuid: [u8; 16],
    sidecar_id: [u8; 16],
    /// CRC32C over the fields above.
    crc32c: U32,
}

const SIDECAR_CRC_AT: usize = std::mem::offset_of!(SidecarHeader, crc32c);
const _: () = {
    assert!(SIDECAR_CRC_AT == 40);
    assert!(std::mem::size_of::<SidecarHeader>() == 44);
};

/// The start of a commit record: which state of the file it describes.
#[derive(FromBytes, IntoBytes, KnownLayout, Immutable, Unaligned)]
#[repr(C)]
struct RecordHead {
    /// Higher is newer.
    seq: U64,
    /// The file's length in bytes.
    len: U64,
    /// SHA-256 over the GCM tags of the full chunks, in order.
    seal: [u8; 32],
}

/// Journal bytes per data chunk. Smaller than a page's payload so that a
/// commit record holds its head and the partial last chunk in one page.
const CHUNK: usize = 4000;
/// Commit records are physical pages 1 and 2; data chunk `k` is page
/// `k + 3`. Every page is sealed with its physical page number.
const SIDECAR_DATA_AT: u64 = 3;
const _: () = assert!(size_of::<RecordHead>() + CHUNK - 1 <= PAYLOAD_LEN);

fn record_page(slot: Slot) -> u64 {
    match slot {
        Slot::First => 1,
        Slot::Second => 2,
    }
}

/// A commit record on disk: its slot and sequence number.
#[derive(Debug, Clone, Copy)]
struct Record {
    slot: Slot,
    seq: u64,
}

impl Record {
    /// The record that replaces this one, in the other slot.
    fn next(self) -> Self {
        Self {
            slot: self.slot.other(),
            seq: self.seq + 1,
        }
    }
}

/// Crash-safe alternating record slot state machine: a flush never overwrites
/// the slot holding the durable record.
#[derive(Debug, Clone, Copy)]
enum RecordState {
    Fresh,
    Synced(Record),
    Flushed {
        durable: Option<Record>,
        pending: Record,
    },
}

impl RecordState {
    fn next_record(self) -> Record {
        match self {
            Self::Fresh | Self::Flushed { durable: None, .. } => Record {
                slot: Slot::First,
                seq: 1,
            },
            Self::Synced(durable)
            | Self::Flushed {
                durable: Some(durable),
                ..
            } => durable.next(),
        }
    }

    fn mark_flushed(&mut self, pending: Record) {
        let durable = match *self {
            Self::Fresh | Self::Flushed { durable: None, .. } => None,
            Self::Synced(durable)
            | Self::Flushed {
                durable: Some(durable),
                ..
            } => Some(durable),
        };
        *self = Self::Flushed { durable, pending };
    }

    fn mark_synced(&mut self) {
        if let Self::Flushed { pending, .. } = *self {
            *self = Self::Synced(pending);
        }
    }
}

/// Full-chunk GCM tags and a running SHA-256 prefix over `tags[..sealed]`.
/// Invariant: `sealed <= tags.len()`, maintained across every mutation.
struct TagSeal {
    tags: Vec<TagBuf>,
    sealed: usize,
    prefix: Seal,
}

impl TagSeal {
    fn new() -> Self {
        Self {
            tags: Vec::new(),
            sealed: 0,
            prefix: Seal::new(),
        }
    }

    fn from_loaded(tags: Vec<TagBuf>, prefix: Seal) -> Self {
        let sealed = tags.len();
        Self {
            tags,
            sealed,
            prefix,
        }
    }

    fn len(&self) -> usize {
        self.tags.len()
    }

    fn truncate(&mut self, len: usize) {
        if len < self.tags.len() {
            self.tags.truncate(len);
            if self.sealed > len {
                self.sealed = 0;
                self.prefix = Seal::new();
            }
        }
    }

    fn resize(&mut self, len: usize) {
        if len < self.tags.len() {
            self.truncate(len);
        } else {
            self.tags.resize(len, [0; TAG_LEN]);
        }
    }

    fn set(&mut self, index: usize, tag: TagBuf) {
        self.tags[index] = tag;
        if index < self.sealed {
            self.sealed = 0;
            self.prefix = Seal::new();
        }
    }

    fn finish_seal(&mut self) -> [u8; 32] {
        if self.sealed < self.tags.len() {
            self.prefix.add(self.tags[self.sealed..].as_bytes());
            self.sealed = self.tags.len();
        }
        self.prefix.clone().finish()
    }
}

/// Bitset of chunk indices modified in memory since the last flush.
#[derive(Clone)]
struct DirtyChunks {
    words: Vec<u64>,
    any: bool,
}

impl DirtyChunks {
    fn new() -> Self {
        Self {
            words: Vec::new(),
            any: false,
        }
    }

    fn mark_range(&mut self, first: usize, last: usize) {
        if first > last {
            return;
        }
        let end_word = last / 64;
        if end_word >= self.words.len() {
            self.words.resize(end_word + 1, 0);
        }
        let first_word = first / 64;
        let first_bit = first % 64;
        let last_bit = last % 64;
        if first_word == end_word {
            let width = last_bit - first_bit + 1;
            let mask = if width == 64 {
                u64::MAX
            } else {
                ((1_u64 << width) - 1) << first_bit
            };
            self.words[first_word] |= mask;
        } else {
            self.words[first_word] |= u64::MAX << first_bit;
            for word in &mut self.words[first_word + 1..end_word] {
                *word = u64::MAX;
            }
            let mask = if last_bit == 63 {
                u64::MAX
            } else {
                (1_u64 << (last_bit + 1)) - 1
            };
            self.words[end_word] |= mask;
        }
        self.any = true;
    }

    /// Calls `f(first, last)` for each contiguous run of dirty chunks below
    /// `limit`, clearing all bits.
    fn drain_runs_below(
        &mut self,
        limit: usize,
        mut f: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<()> {
        if !self.any {
            return Ok(());
        }
        let mut run: Option<(usize, usize)> = None;
        let max_words = limit.div_ceil(64).min(self.words.len());
        for (word_idx, slot) in self.words[..max_words].iter_mut().enumerate() {
            let mut word = std::mem::take(slot);
            let base = word_idx * 64;
            if base + 64 > limit {
                let keep = limit - base;
                word &= (1_u64 << keep) - 1;
            }
            while word != 0 {
                let tz = word.trailing_zeros() as usize;
                let chunk = base + tz;
                word &= word - 1;
                match run {
                    Some((first, last)) if chunk == last + 1 => run = Some((first, chunk)),
                    Some((first, last)) => {
                        f(first, last)?;
                        run = Some((chunk, chunk));
                    }
                    None => run = Some((chunk, chunk)),
                }
            }
        }
        for word in &mut self.words[max_words..] {
            *word = 0;
        }
        self.any = false;
        if let Some((first, last)) = run {
            f(first, last)?;
        }
        Ok(())
    }
}

/// Physical storage backing a [`Sidecar`]: either a part of its own or an
/// embedded arena extent inside `core.file`.
enum SidecarBacking {
    File(Box<dyn StorageFile>),
    Embedded(PageSpan),
}

impl SidecarBacking {
    fn pread_pages(&self, core: &Core, page_index: u64, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::File(file) => read_or_zero(&**file, buf, page_index * PAGE_SIZE as u64),
            Self::Embedded(span) => {
                if page_index >= span.count() {
                    buf.fill(0);
                    return Ok(0);
                }
                let avail_pages = span.count() - page_index;
                let max_bytes = (avail_pages as usize)
                    .saturating_mul(PAGE_SIZE)
                    .min(buf.len());
                let read = core.pread(
                    &mut buf[..max_bytes],
                    (span.start() + page_index) * PAGE_SIZE as u64,
                )?;
                buf[read..].fill(0);
                Ok(read)
            }
        }
    }

    fn total_pages(&self) -> Result<u64> {
        match self {
            Self::File(file) => Ok(file.len()? / PAGE_SIZE as u64),
            Self::Embedded(span) => Ok(span.count()),
        }
    }

    fn pwrite_pages(&mut self, core: &Core, page_index: u64, buf: &[u8]) -> Result<()> {
        match self {
            Self::File(file) => Ok(file.write_at(buf, page_index * PAGE_SIZE as u64)?),
            Self::Embedded(span) => {
                let end_page = page_index + buf.len().div_ceil(PAGE_SIZE) as u64;
                if end_page > span.count() {
                    *span = core.ensure_wal_extent(end_page)?;
                }
                core.pwrite(buf, (span.start() + page_index) * PAGE_SIZE as u64)
            }
        }
    }

    fn sync(&self, core: &Core) -> Result<()> {
        match self {
            Self::File(file) => Ok(file.sync(core.sync_mode)?),
            Self::Embedded(_) => core.sync(),
        }
    }

    fn trim_pages(&self, pages: u64) -> Result<()> {
        match self {
            Self::File(file) => Ok(file.set_len(pages * PAGE_SIZE as u64)?),
            Self::Embedded(_) => Ok(()),
        }
    }
}

/// Verified state loaded from an existing sidecar or embedded WAL.
struct LoadedSidecar {
    id: [u8; 16],
    data: Vec<u8>,
    tags: TagSeal,
    durable: Record,
    disk_chunks: u64,
}

/// A write-ahead log or rollback journal as a byte stream over sidecar
/// pages (the sidecar format in the module docs).
///
/// Read-only sidecars keep only their verified bytes, making writes and
/// flushes unrepresentable; writable sidecars hold the backing storage and
/// incremental flush state.
pub(crate) enum Sidecar {
    ReadOnly(Vec<u8>),
    Writable(Box<WritableSidecar>),
}

pub(crate) struct WritableSidecar {
    core: Arc<Core>,
    backing: SidecarBacking,
    id: [u8; 16],
    data: Vec<u8>,
    tags: TagSeal,
    dirty: DirtyChunks,
    changed: bool,
    header_dirty: bool,
    records: RecordState,
    disk_chunks: u64,
    scratch: Vec<PageBuf>,
}

impl Sidecar {
    /// The log or journal in `part` of the core's storage, created if
    /// missing and `create`.
    fn open_part(core: Arc<Core>, part: Part, create: bool, read_only: bool) -> Result<Self> {
        let storage = core.part_storage(part);
        let mode = if read_only {
            OpenMode::Read
        } else {
            OpenMode::ReadWrite
        };
        let file = match storage.open(part, mode) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && read_only => {
                return Ok(Self::ReadOnly(Vec::new()));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
                match storage.open(part, OpenMode::CreateNew) {
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        storage.open(part, OpenMode::ReadWrite)?
                    }
                    result => result?,
                }
            }
            Err(error) => return Err(error.into()),
        };
        Self::open_file(core, file, read_only)
    }

    fn open_file(core: Arc<Core>, file: Box<dyn StorageFile>, read_only: bool) -> Result<Self> {
        Self::from_backing(core, SidecarBacking::File(file), read_only)
    }

    fn open_embedded(core: Arc<Core>, create: bool, read_only: bool) -> Result<Self> {
        let extent = match core.wal_extent()? {
            Some(span) => span,
            None if create && !read_only => core.ensure_wal_extent(SIDECAR_DATA_AT + 1)?,
            None => return Ok(Self::ReadOnly(Vec::new())),
        };
        let backing = SidecarBacking::Embedded(extent);
        Self::from_backing(core, backing, read_only)
    }

    fn from_backing(core: Arc<Core>, backing: SidecarBacking, read_only: bool) -> Result<Self> {
        let loaded = load_sidecar(&core, &backing);
        if read_only {
            return Ok(Self::ReadOnly(loaded.map_or_else(Vec::new, |l| l.data)));
        }
        let sidecar = match loaded {
            Some(loaded) => WritableSidecar {
                core,
                backing,
                id: loaded.id,
                data: loaded.data,
                tags: loaded.tags,
                dirty: DirtyChunks::new(),
                changed: false,
                header_dirty: false,
                records: RecordState::Synced(loaded.durable),
                disk_chunks: loaded.disk_chunks,
                scratch: Vec::new(),
            },
            None => WritableSidecar {
                core,
                backing,
                id: rand::random(),
                data: Vec::new(),
                tags: TagSeal::new(),
                dirty: DirtyChunks::new(),
                changed: true,
                header_dirty: true,
                records: RecordState::Fresh,
                disk_chunks: 0,
                scratch: Vec::new(),
            },
        };
        Ok(Self::Writable(Box::new(sidecar)))
    }

    fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly(_))
    }

    pub(crate) fn data(&self) -> &[u8] {
        match self {
            Self::ReadOnly(data) => data,
            Self::Writable(w) => &w.data,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.data().len()
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> bool {
        let data = self.data();
        let start = (offset as usize).min(data.len());
        let available = (data.len() - start).min(out.len());
        out[..available].copy_from_slice(&data[start..start + available]);
        out[available..].fill(0);
        available < out.len()
    }

    fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        match self {
            Self::ReadOnly(_) => Err(Error::ReadOnly),
            Self::Writable(w) => {
                w.write(offset, bytes);
                Ok(())
            }
        }
    }

    fn truncate(&mut self, size: u64) {
        if let Self::Writable(w) = self {
            w.truncate(size);
        }
    }

    fn flush(&mut self) -> Result<()> {
        match self {
            Self::ReadOnly(_) => Ok(()),
            Self::Writable(w) => w.flush(),
        }
    }

    fn sync(&mut self) -> Result<()> {
        match self {
            Self::ReadOnly(_) => Ok(()),
            Self::Writable(w) => w.sync(),
        }
    }
}

fn load_sidecar(core: &Core, backing: &SidecarBacking) -> Option<LoadedSidecar> {
    let total_pages = backing.total_pages().ok()?;
    let mut header_page: PageBuf = [0_u8; PAGE_SIZE];
    let read = backing.pread_pages(core, 0, &mut header_page).ok()?;
    let (header, _) = SidecarHeader::ref_from_prefix(&header_page[..read]).ok()?;
    if header.magic != SIDECAR_MAGIC
        || header.container_uuid != *core.codec.uuid()
        || crc32c(&header.as_bytes()[..SIDECAR_CRC_AT]) != header.crc32c.get()
    {
        return None;
    }
    let id = header.sidecar_id;
    let codec = &core.codec;
    let mut records = Vec::with_capacity(2);
    for slot in Slot::BOTH {
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
        let at = record_page(slot);
        if backing.pread_pages(core, at, &mut page).is_ok()
            && codec.open(Domain::Journal, at, &id, &mut page).is_ok()
        {
            let (head, rest) = RecordHead::read_from_prefix(&page[..PAYLOAD_LEN]).unwrap();
            records.push((
                Record {
                    slot,
                    seq: head.seq.get(),
                },
                head,
                rest.to_vec(),
            ));
        }
    }
    records.sort_by_key(|(record, ..)| std::cmp::Reverse(record.seq));
    let on_disk = total_pages.saturating_sub(SIDECAR_DATA_AT);
    let wanted = records
        .iter()
        .map(|(_, head, _)| head.len.get() / CHUNK as u64)
        .max()
        .unwrap_or(0)
        .min(on_disk);
    let mut raw: Vec<PageBuf> = vec![[0_u8; PAGE_SIZE]; wanted as usize];
    backing
        .pread_pages(core, SIDECAR_DATA_AT, raw.as_mut_bytes())
        .ok()?;
    let mut opener = codec.opener();
    let chunks: Vec<Option<TagBuf>> = raw
        .iter_mut()
        .zip(SIDECAR_DATA_AT..)
        .map(|(page, at)| {
            let tag = *page_tag(page);
            opener
                .open(Domain::Journal, at, &id, page)
                .ok()
                .map(|()| tag)
        })
        .collect();
    for (record, head, rest) in records {
        let len = head.len.get() as usize;
        let full = len / CHUNK;
        let Some(tags) = chunks
            .get(..full)
            .and_then(|tags| tags.iter().copied().collect::<Option<Vec<_>>>())
        else {
            continue;
        };
        let mut seal = Seal::new();
        seal.add(tags.as_bytes());
        if seal.clone().finish() != head.seal {
            continue;
        }
        let mut data = Vec::with_capacity(len);
        for chunk in raw.iter().take(full) {
            data.extend_from_slice(&chunk[..CHUNK]);
        }
        data.extend_from_slice(&rest[..len - full * CHUNK]);
        return Some(LoadedSidecar {
            id,
            data,
            tags: TagSeal::from_loaded(tags, seal),
            durable: record,
            disk_chunks: on_disk,
        });
    }
    None
}

impl WritableSidecar {
    fn write(&mut self, offset: u64, bytes: &[u8]) {
        let start = offset as usize;
        let end = start + bytes.len();
        if start == self.data.len() {
            self.data.extend_from_slice(bytes);
        } else {
            if end > self.data.len() {
                self.data.resize(end, 0);
            }
            self.data[start..end].copy_from_slice(bytes);
        }
        if !bytes.is_empty() {
            let first = start / CHUNK;
            let last = (end - 1) / CHUNK;
            self.dirty.mark_range(first, last);
        }
        self.changed = true;
    }

    fn truncate(&mut self, size: u64) {
        let size = size as usize;
        if size < self.data.len() {
            self.data.truncate(size);
            self.tags.truncate(size / CHUNK);
            self.changed = true;
        }
    }

    fn write_chunk_run(&mut self, first: usize, last: usize) -> Result<()> {
        let count = last - first + 1;
        if self.scratch.len() < count {
            self.scratch.resize(count, [0_u8; PAGE_SIZE]);
        }
        let run = &mut self.scratch[..count];
        let tags = &mut self.tags;
        let src = &self.data[first * CHUNK..(last + 1) * CHUNK];
        self.core.codec.seal_fixed_chunks_into::<CHUNK>(
            Domain::Journal,
            SIDECAR_DATA_AT + first as u64,
            &self.id,
            src,
            run,
            |offset, tag| tags.set(first + offset, tag),
        )?;
        self.backing
            .pwrite_pages(&self.core, SIDECAR_DATA_AT + first as u64, run.as_bytes())?;
        self.disk_chunks = self.disk_chunks.max((last + 1) as u64);
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        if !(self.changed || self.header_dirty) {
            return Ok(());
        }
        if self.header_dirty {
            let mut header = SidecarHeader {
                magic: SIDECAR_MAGIC,
                container_uuid: *self.core.codec.uuid(),
                sidecar_id: self.id,
                crc32c: 0.into(),
            };
            header.crc32c = crc32c(&header.as_bytes()[..SIDECAR_CRC_AT]).into();
            let mut page: PageBuf = [0_u8; PAGE_SIZE];
            page[..size_of_val(&header)].copy_from_slice(header.as_bytes());
            self.backing.pwrite_pages(&self.core, 0, &page)?;
            self.header_dirty = false;
        }
        let full = self.data.len() / CHUNK;
        let written = self.tags.len();
        self.tags.resize(full);
        if full > written {
            self.dirty.mark_range(written, full - 1);
        }
        let mut dirty = std::mem::replace(&mut self.dirty, DirtyChunks::new());
        let pending = dirty.clone();
        let result = dirty.drain_runs_below(full, |first, last| self.write_chunk_run(first, last));
        if result.is_err() {
            // Some of these chunks may not be on disk: the next flush writes
            // them all again. Only these: chunks the durable record covers
            // must not change.
            self.dirty = pending;
            return result;
        }
        self.dirty = dirty;
        let seal = self.tags.finish_seal();
        let record = self.records.next_record();
        let head = RecordHead {
            seq: record.seq.into(),
            len: (self.data.len() as u64).into(),
            seal,
        };
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
        let tail = &self.data[full * CHUNK..];
        let head_len = size_of::<RecordHead>();
        page[..head_len].copy_from_slice(head.as_bytes());
        page[head_len..head_len + tail.len()].copy_from_slice(tail);
        let at = record_page(record.slot);
        self.core
            .codec
            .seal(Domain::Journal, at, &self.id, &mut page)?;
        self.backing.pwrite_pages(&self.core, at, &page)?;
        self.records.mark_flushed(record);
        self.changed = false;
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.flush()?;
        self.backing.sync(&self.core)?;
        self.records.mark_synced();
        let full = self.tags.len() as u64;
        if full < self.disk_chunks {
            self.backing.trim_pages(SIDECAR_DATA_AT + full)?;
            self.disk_chunks = full;
        }
        Ok(())
    }
}

/// Syncs the write-ahead log, if one is open: every commit logged so far
/// becomes durable (commits that skipped their own sync included).
pub(crate) fn sync_wal(core: &Core) -> Result<()> {
    let wal = core
        .shared_wal
        .lock()
        .map_err(|_| Error::corrupt("shared wal lock poisoned"))?
        .clone();
    if let Some(wal) = wal {
        wal.write()
            .map_err(|_| Error::corrupt("shared wal lock poisoned"))?
            .sync()?;
    }
    Ok(())
}

// ---- connection-level file controls ------------------------------------

/// `SQLITE_FCNTL_RESERVE_BYTES`: asks for `bytes` reserved bytes per page.
/// Must run before the first page is written.
pub(crate) fn set_reserve_bytes(conn: &rusqlite::Connection, bytes: c_int) -> Result<()> {
    let mut value = bytes;
    file_control_reserve(conn, &mut value)
}

fn file_control_reserve(conn: &rusqlite::Connection, value: &mut c_int) -> Result<()> {
    // SAFETY: the handle is valid for the connection's lifetime; SQLite reads
    // and writes one c_int through the pointer and handles this opcode itself.
    let rc = unsafe {
        ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_RESERVE_BYTES,
            (value as *mut c_int).cast(),
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(Error::Db(rusqlite::Error::SqliteFailure(
            ffi::Error::new(rc),
            Some("SQLITE_FCNTL_RESERVE_BYTES".into()),
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::Storage;
    use crate::{Container, FileStorage};

    fn open_journal(core: &Arc<Core>, path: &std::path::Path, read_only: bool) -> Sidecar {
        let storage = FileStorage::new(path);
        let mode = match (read_only, storage.exists(Part::Main).unwrap()) {
            (true, _) => OpenMode::Read,
            (false, true) => OpenMode::ReadWrite,
            (false, false) => OpenMode::CreateNew,
        };
        let file = storage.open(Part::Main, mode).unwrap();
        Sidecar::open_file(core.clone(), file, read_only).unwrap()
    }

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31) ^ seed)
            .collect()
    }

    fn tear(
        core: &Arc<Core>,
        dir: &std::path::Path,
        journal: &mut Sidecar,
        change: impl FnOnce(&mut Sidecar),
        allowed: &[&[u8]],
    ) {
        let path = dir.join("journal");
        let before = std::fs::read(&path).unwrap();
        change(journal);
        journal.flush().unwrap();
        let after = std::fs::read(&path).unwrap();
        let pages = after.len().max(before.len()) / PAGE_SIZE;
        let page_of = |image: &[u8], page: usize| -> Vec<u8> {
            let mut out = vec![0_u8; PAGE_SIZE];
            if let Some(bytes) = image.get(page * PAGE_SIZE..(page + 1) * PAGE_SIZE) {
                out.copy_from_slice(bytes);
            }
            out
        };
        let changed: Vec<usize> = (0..pages)
            .filter(|page| page_of(&before, *page) != page_of(&after, *page))
            .collect();
        assert!(!changed.is_empty() && changed.len() <= 8, "{changed:?}");
        let image_path = dir.join("image");
        for mut code in 0..3_usize.pow(changed.len() as u32) {
            let mut image = vec![0_u8; pages * PAGE_SIZE];
            for page in 0..pages {
                image[page * PAGE_SIZE..][..PAGE_SIZE].copy_from_slice(&page_of(&before, page));
            }
            for page in &changed {
                let new = page_of(&after, *page);
                let target = &mut image[page * PAGE_SIZE..][..PAGE_SIZE];
                match code % 3 {
                    0 => {}
                    1 => target.copy_from_slice(&new),
                    _ => target[..PAGE_SIZE / 2].copy_from_slice(&new[..PAGE_SIZE / 2]),
                }
                code /= 3;
            }
            std::fs::write(&image_path, &image).unwrap();
            let loaded = open_journal(core, &image_path, true);
            assert!(
                allowed.contains(&loaded.data()),
                "a torn flush loaded {} bytes, none of the allowed states",
                loaded.len()
            );
        }
        journal.sync().unwrap();
        let reloaded = open_journal(core, &path, true);
        assert_eq!(reloaded.data(), journal.data());
    }

    #[test]
    fn a_torn_flush_leaves_the_synced_journal_or_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let c = Container::options()
            .unprotected()
            .create(dir.path().join("c.nvlhd"))
            .unwrap();
        let core = c.core.clone();
        let mut journal = open_journal(&core, &dir.path().join("journal"), false);

        let first = pattern(3 * CHUNK + 1234, 1);
        journal.write(0, &first).unwrap();
        journal.sync().unwrap();

        let mut grown = first.clone();
        grown.extend_from_slice(&pattern(3 * CHUNK + 777, 2));
        tear(
            &core,
            dir.path(),
            &mut journal,
            |j| j.write(first.len() as u64, &grown[first.len()..]).unwrap(),
            &[&first, &grown],
        );

        let mut zeroed = grown.clone();
        zeroed[..28].fill(0);
        tear(
            &core,
            dir.path(),
            &mut journal,
            |j| j.write(0, &[0; 28]).unwrap(),
            &[&grown, &zeroed, &[]],
        );

        let next = pattern(CHUNK + 5, 3);
        tear(
            &core,
            dir.path(),
            &mut journal,
            |j| {
                j.truncate(0);
                j.write(0, &next).unwrap();
            },
            &[&zeroed, &next, &[]],
        );
        drop(journal);
        c.close().unwrap();
    }

    #[test]
    fn dirty_chunks_coalesces_across_word_boundaries() {
        let mut dirty = DirtyChunks::new();
        dirty.mark_range(62, 65);
        dirty.mark_range(127, 130);
        dirty.mark_range(131, 195);
        dirty.mark_range(500, 505);
        let mut runs = Vec::new();
        dirty
            .drain_runs_below(200, |first, last| {
                runs.push((first, last));
                Ok(())
            })
            .unwrap();
        assert_eq!(runs, vec![(62, 65), (127, 195)]);
        runs.clear();
        dirty
            .drain_runs_below(600, |first, last| {
                runs.push((first, last));
                Ok(())
            })
            .unwrap();
        assert!(runs.is_empty());
    }
}
