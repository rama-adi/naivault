//! SQLite VFS that stores the embedded index inside the container
//! (`docs/format.md` §4, `docs/architecture.md` §4).
//! Most of the crate's `unsafe` lives here; the rest is raw file I/O in
//! `sys.rs` and a Windows file-identity call in `lock.rs`.
//!
//! - **Main database:** logical pages map through the superblock's index
//!   extent map to arena pages, sealed with the page codec. SQLite runs with
//!   `page_size = 4096` and 32 reserved bytes, so each SQLite page fills one
//!   physical page and the trailer lives in the reserved bytes. `xFileSize`
//!   reports the mapped capacity; SQLite trusts the in-header size.
//! - **Write-ahead log:** while the container is open for writing, commits
//!   append to `<container>-wal`, which a checkpoint copies into the index
//!   and which closing deletes. A rollback journal, `<container>-journal`,
//!   exists only while the index is out of log mode (creating it, closing).
//!   Both are [`Sidecar`]s: journal-domain page streams under a random
//!   per-file id.
//! - Locks are no-ops: the container is locked as a whole when it opens
//!   (`lock.rs`), and only this process's one connection uses it.
//! - Temporary files are refused: the connection runs `temp_store=MEMORY`.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::fs::{File, OpenOptions};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use rusqlite::ffi;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, IntoBytes, KnownLayout, Unaligned};

use crate::codec::{Seal, TagSink};
use crate::error::{Error, Result};
use crate::page_crypto::{Domain, PAGE_SIZE, PAYLOAD_LEN, trailer_tag};
use crate::pages::{Core, Slot};
use crate::superblock::crc32c;
use crate::sys::{pread, pwrite, sync_dir, sync_file};

pub(crate) const VFS_NAME: &str = "nvlhd";
const VFS_NAME_C: &CStr = c"nvlhd";
const JOURNAL_SUFFIX: &str = "-journal";
const WAL_SUFFIX: &str = "-wal";
const MAX_PATHNAME: c_int = 512;

/// Open containers by the database name their connection uses.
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
    if let Ok(mut registry) = REGISTRY.lock() {
        registry.remove(name);
    }
}

fn lookup(name: &str) -> Option<Arc<Core>> {
    REGISTRY.lock().ok()?.get(name).cloned()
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
    Main(Arc<Core>),
    Sidecar(Box<Sidecar>),
}

static IO_METHODS: ffi::sqlite3_io_methods = ffi::sqlite3_io_methods {
    iVersion: 1,
    xClose: Some(x_close),
    xRead: Some(x_read),
    xWrite: Some(x_write),
    xTruncate: Some(x_truncate),
    xSync: Some(x_sync),
    xFileSize: Some(x_file_size),
    xLock: Some(x_lock),
    xUnlock: Some(x_lock),
    xCheckReservedLock: Some(x_check_reserved_lock),
    xFileControl: Some(x_file_control),
    xSectorSize: Some(x_sector_size),
    xDeviceCharacteristics: Some(x_device_characteristics),
    xShmMap: None,
    xShmLock: None,
    xShmBarrier: None,
    xShmUnmap: None,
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

impl Role {
    fn sidecar(self, core: &Core) -> Option<&std::path::Path> {
        match self {
            Role::Main => None,
            Role::Journal => Some(&core.journal_path),
            Role::Wal => Some(&core.wal_path),
        }
    }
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
    let sidecar = (flags & ffi::SQLITE_OPEN_MAIN_JOURNAL != 0 && role == Role::Journal)
        || (flags & ffi::SQLITE_OPEN_WAL != 0 && role == Role::Wal);
    let kind = if flags & ffi::SQLITE_OPEN_MAIN_DB != 0 && role == Role::Main {
        FileKind::Main(core)
    } else if sidecar {
        let create = flags & ffi::SQLITE_OPEN_CREATE != 0;
        let read_only = flags & ffi::SQLITE_OPEN_READONLY != 0 || !core.writable;
        let path = role.sidecar(&core).unwrap().to_path_buf();
        match Sidecar::open_at(core, &path, create, read_only) {
            Ok(sidecar) => FileKind::Sidecar(Box::new(sidecar)),
            Err(_) => return ffi::SQLITE_CANTOPEN,
        }
    } else {
        return ffi::SQLITE_CANTOPEN;
    };
    let read_only = match &kind {
        FileKind::Main(core) => !core.writable,
        FileKind::Sidecar(sidecar) => sidecar.read_only,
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
    let Some(path) = role.sidecar(&core) else {
        return ffi::SQLITE_IOERR_DELETE;
    };
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ffi::SQLITE_IOERR_DELETE_NOENT;
        }
        Err(_) => return ffi::SQLITE_IOERR_DELETE,
    }
    if sync_dir_flag != 0 && sync_dir(&core.journal_path, core.sync_mode).is_err() {
        return ffi::SQLITE_IOERR_DIR_FSYNC;
    }
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_access(
    _vfs: *mut ffi::sqlite3_vfs,
    name: *const c_char,
    _flags: c_int,
    out: *mut c_int,
) -> c_int {
    let exists = match c_str(name).and_then(resolve) {
        Some((core, role)) => match role.sidecar(&core) {
            Some(path) => std::fs::metadata(path)
                .map(|meta| meta.len() > 0)
                .unwrap_or(false),
            None => true,
        },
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
    // points to a live FileKind; SQLite never calls one file concurrently.
    unsafe { &mut *(*file.cast::<NvFile>()).kind }
}

unsafe extern "C" fn x_close(file: *mut ffi::sqlite3_file) -> c_int {
    let nv = file.cast::<NvFile>();
    // SAFETY: reclaims the Box leaked in x_open, exactly once.
    let kind = unsafe { Box::from_raw((*nv).kind) };
    // SAFETY: as above.
    unsafe { (*nv).kind = std::ptr::null_mut() };
    match *kind {
        FileKind::Main(_) => ffi::SQLITE_OK,
        FileKind::Sidecar(mut sidecar) => match sidecar.flush() {
            Ok(()) => ffi::SQLITE_OK,
            Err(_) => ffi::SQLITE_IOERR_CLOSE,
        },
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
        FileKind::Main(core) => core.toc_read(offset as u64, out),
        FileKind::Sidecar(sidecar) => Ok(sidecar.read(offset as u64, out)),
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
        FileKind::Main(core) => core.toc_write(offset as u64, data),
        FileKind::Sidecar(sidecar) => sidecar.write(offset as u64, data),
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
        FileKind::Main(_) => ffi::SQLITE_OK,
        FileKind::Sidecar(sidecar) => {
            sidecar.truncate(size as u64);
            ffi::SQLITE_OK
        }
    }
}

unsafe extern "C" fn x_sync(file: *mut ffi::sqlite3_file, _flags: c_int) -> c_int {
    let result = match kind(file) {
        FileKind::Main(core) => core.sync(),
        FileKind::Sidecar(sidecar) => sidecar.sync(),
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
        FileKind::Main(core) => match core.toc_capacity_bytes() {
            Ok(size) => size,
            Err(_) => return ffi::SQLITE_IOERR_FSTAT,
        },
        FileKind::Sidecar(sidecar) => sidecar.data.len() as u64,
    };
    // SAFETY: SQLite passes a valid out pointer.
    unsafe { *out = size as ffi::sqlite3_int64 };
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_lock(_file: *mut ffi::sqlite3_file, _level: c_int) -> c_int {
    ffi::SQLITE_OK
}

unsafe extern "C" fn x_check_reserved_lock(
    _file: *mut ffi::sqlite3_file,
    out: *mut c_int,
) -> c_int {
    // SAFETY: SQLite passes a valid out pointer.
    unsafe { *out = 0 };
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
///   boundary with copies of the last frame.
unsafe extern "C" fn x_device_characteristics(_file: *mut ffi::sqlite3_file) -> c_int {
    ffi::SQLITE_IOCAP_SAFE_APPEND | ffi::SQLITE_IOCAP_POWERSAFE_OVERWRITE
}

// ---- encrypted sidecar files --------------------------------------------

const SIDECAR_MAGIC: [u8; 8] = *b"NVLHDJ\0\x02";

/// The sidecar's plaintext header, at the start of physical page 0
/// (`docs/format.md` §4.2).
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

/// A write-ahead log or rollback journal as a byte stream over
/// journal-domain pages (`docs/format.md` §4.2).
///
/// The whole file is mirrored in memory (a log is checkpointed at about
/// 16 MiB; a journal holds original copies of index pages). Writes land in
/// memory and are encrypted to disk on `xSync` and `xClose`.
///
/// Crash safety rests on one rule: nothing the last synced commit record
/// covers is overwritten until the next sync completes. SQLite only
/// appends to the part of a log or journal it still needs: it rewrites a
/// log from the start only after a checkpoint copied it into the index and
/// synced, and a journal's header only after the commit. So the full
/// chunks a record covers are not rewritten while they matter, its partial
/// last chunk lives inside the record, and new records go to the other
/// slot. A record counts only if every chunk it covers matches its seal,
/// so a torn flush leaves the last synced state or the new one, never a
/// mix.
struct Sidecar {
    core: Arc<Core>,
    file: File,
    id: [u8; 16],
    read_only: bool,
    data: Vec<u8>,
    /// GCM tag of each full chunk as written to disk.
    tags: Vec<[u8; 16]>,
    /// A seal over `tags[..n]` that none of them changed since: a log only
    /// grows between restarts, so each flush hashes just the new tags.
    prefix: (usize, Seal),
    /// Chunks changed in memory since the last flush.
    dirty: BTreeSet<u64>,
    /// Whether `data` differs from the newest record written.
    changed: bool,
    header_dirty: bool,
    /// The newest record the last sync made durable.
    durable: Record,
    /// A record written since then, durable at the next sync.
    unsynced: Option<Record>,
    /// Chunk pages the file holds.
    disk_chunks: u64,
}

impl Sidecar {
    fn open_at(
        core: Arc<Core>,
        path: &std::path::Path,
        create: bool,
        read_only: bool,
    ) -> Result<Self> {
        let file = if read_only {
            File::open(path)?
        } else {
            OpenOptions::new()
                .read(true)
                .write(true)
                .create(create)
                .truncate(false)
                .open(path)?
        };
        let mut sidecar = Self {
            core,
            file,
            id: rand::random(),
            read_only,
            data: Vec::new(),
            tags: Vec::new(),
            prefix: (0, Seal::new()),
            dirty: BTreeSet::new(),
            changed: true,
            header_dirty: true,
            durable: Record {
                slot: Slot::Second,
                seq: 0,
            },
            unsynced: None,
            disk_chunks: 0,
        };
        sidecar.load();
        Ok(sidecar)
    }

    /// Reads an existing file into memory: the newest commit record whose
    /// chunks all match its seal. Without one the file is empty,
    /// and the next flush starts over under a new id, so nothing old can
    /// authenticate again.
    fn load(&mut self) {
        let Ok(file_len) = self.file.metadata().map(|meta| meta.len()) else {
            return;
        };
        let mut page = [0_u8; PAGE_SIZE];
        let Ok(read) = pread(&self.file, &mut page, 0) else {
            return;
        };
        let Ok((header, _)) = SidecarHeader::ref_from_prefix(&page[..read]) else {
            return;
        };
        if header.magic != SIDECAR_MAGIC
            || header.container_uuid != *self.core.codec.uuid()
            || crc32c(&header.as_bytes()[..SIDECAR_CRC_AT]) != header.crc32c.get()
        {
            return;
        }
        let id = header.sidecar_id;
        let codec = &self.core.codec;
        let mut records = Vec::new();
        for slot in Slot::BOTH {
            let mut page = [0_u8; PAGE_SIZE];
            let at = record_page(slot);
            if pread(&self.file, &mut page, at * PAGE_SIZE as u64).is_ok()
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
        let on_disk = (file_len / PAGE_SIZE as u64).saturating_sub(SIDECAR_DATA_AT);
        let wanted = records
            .iter()
            .map(|(_, head, _)| head.len.get() / CHUNK as u64)
            .max()
            .unwrap_or(0)
            .min(on_disk);
        // Each chunk's plaintext and tag, or None if it did not authenticate.
        let mut raw = vec![0_u8; wanted as usize * PAGE_SIZE];
        if pread(&self.file, &mut raw, SIDECAR_DATA_AT * PAGE_SIZE as u64).is_err() {
            return;
        }
        let mut opener = codec.opener();
        let chunks: Vec<Option<[u8; 16]>> = raw
            .chunks_exact_mut(PAGE_SIZE)
            .zip(SIDECAR_DATA_AT..)
            .map(|(page, at)| {
                let tag: [u8; 16] = trailer_tag(&page[PAYLOAD_LEN..]).try_into().unwrap();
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
            for tag in &tags {
                seal.add(tag);
            }
            if seal.clone().finish() != head.seal {
                continue;
            }
            self.prefix = (tags.len(), seal);
            let mut data = Vec::with_capacity(len);
            for chunk in raw.chunks_exact(PAGE_SIZE).take(full) {
                data.extend_from_slice(&chunk[..CHUNK]);
            }
            data.extend_from_slice(&rest[..len - full * CHUNK]);
            self.id = id;
            self.data = data;
            self.tags = tags;
            self.changed = false;
            self.header_dirty = false;
            self.durable = record;
            self.disk_chunks = on_disk;
            return;
        }
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> bool {
        let start = (offset as usize).min(self.data.len());
        let available = (self.data.len() - start).min(out.len());
        out[..available].copy_from_slice(&self.data[start..start + available]);
        out[available..].fill(0);
        available < out.len()
    }

    fn write(&mut self, offset: u64, bytes: &[u8]) -> Result<()> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        let start = offset as usize;
        let end = start + bytes.len();
        if end > self.data.len() {
            self.data.resize(end, 0);
        }
        self.data[start..end].copy_from_slice(bytes);
        let first = (start / CHUNK) as u64;
        let last = (end.max(1) - 1) as u64 / CHUNK as u64;
        self.dirty.extend(first..=last);
        self.changed = true;
        Ok(())
    }

    fn truncate(&mut self, size: u64) {
        let size = size as usize;
        if size < self.data.len() {
            self.data.truncate(size);
            self.tags.truncate(size / CHUNK);
            if self.prefix.0 > self.tags.len() {
                self.prefix = (0, Seal::new());
            }
            self.changed = true;
        }
    }

    /// Encrypts the full chunks that changed, then a commit record for the
    /// whole file into the slot the last sync did not make durable.
    fn flush(&mut self) -> Result<()> {
        if self.read_only || !(self.changed || self.header_dirty) {
            return Ok(());
        }
        let codec = &self.core.codec;
        if self.header_dirty {
            let mut header = SidecarHeader {
                magic: SIDECAR_MAGIC,
                container_uuid: *codec.uuid(),
                sidecar_id: self.id,
                crc32c: 0.into(),
            };
            header.crc32c = crc32c(&header.as_bytes()[..SIDECAR_CRC_AT]).into();
            let mut page = [0_u8; PAGE_SIZE];
            page[..size_of_val(&header)].copy_from_slice(header.as_bytes());
            pwrite(&self.file, &page, 0)?;
            self.header_dirty = false;
        }
        // Full chunks that changed or were never written, sealed side by
        // side in runs and written with one call each.
        let full = (self.data.len() / CHUNK) as u64;
        let dirty = std::mem::take(&mut self.dirty);
        let written = self.tags.len() as u64;
        let mut chunks = dirty
            .into_iter()
            .filter(|chunk| *chunk < written)
            .chain(written..full)
            .peekable();
        if chunks
            .peek()
            .is_some_and(|first| (*first as usize) < self.prefix.0)
        {
            self.prefix = (0, Seal::new());
        }
        self.tags.resize(full as usize, [0; 16]);
        let mut run = Vec::new();
        while let Some(first) = chunks.next() {
            let mut last = first;
            while chunks.next_if_eq(&(last + 1)).is_some() {
                last += 1;
            }
            run.clear();
            run.resize((last - first + 1) as usize * PAGE_SIZE, 0);
            for (page, chunk) in run.chunks_exact_mut(PAGE_SIZE).zip(first..) {
                let from = chunk as usize * CHUNK;
                page[..CHUNK].copy_from_slice(&self.data[from..from + CHUNK]);
            }
            codec.seal_pages(Domain::Journal, SIDECAR_DATA_AT + first, &self.id, &mut run)?;
            for (page, chunk) in run.chunks_exact(PAGE_SIZE).zip(first..) {
                self.tags[chunk as usize] = trailer_tag(&page[PAYLOAD_LEN..]).try_into().unwrap();
            }
            pwrite(
                &self.file,
                &run,
                (SIDECAR_DATA_AT + first) * PAGE_SIZE as u64,
            )?;
            self.disk_chunks = self.disk_chunks.max(last + 1);
        }
        let (sealed, seal) = &mut self.prefix;
        for tag in &self.tags[*sealed..] {
            seal.add(tag);
        }
        *sealed = self.tags.len();
        let record = self.durable.next();
        let head = RecordHead {
            seq: record.seq.into(),
            len: (self.data.len() as u64).into(),
            seal: seal.clone().finish(),
        };
        let mut page = [0_u8; PAGE_SIZE];
        let tail = &self.data[full as usize * CHUNK..];
        page[..size_of::<RecordHead>()].copy_from_slice(head.as_bytes());
        page[size_of::<RecordHead>()..][..tail.len()].copy_from_slice(tail);
        let at = record_page(record.slot);
        codec.seal(Domain::Journal, at, &self.id, &mut page)?;
        pwrite(&self.file, &page, at * PAGE_SIZE as u64)?;
        self.unsynced = Some(record);
        self.changed = false;
        Ok(())
    }

    fn sync(&mut self) -> Result<()> {
        self.flush()?;
        if self.read_only {
            return Ok(());
        }
        sync_file(&self.file, self.core.sync_mode)?;
        if let Some(record) = self.unsynced.take() {
            self.durable = record;
        }
        // Chunks past the durable record are no longer needed.
        let full = self.tags.len() as u64;
        if full < self.disk_chunks {
            self.file
                .set_len((SIDECAR_DATA_AT + full) * PAGE_SIZE as u64)?;
            self.disk_chunks = full;
        }
        Ok(())
    }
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
    use crate::{Container, CreateOptions, NewKey};

    fn pattern(len: usize, seed: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31) ^ seed)
            .collect()
    }

    /// Runs `change` as one unsynced flush on a synced journal, then loads
    /// every disk image a crash during that flush could leave: each page
    /// it wrote is old, new or torn in half. Every image must load as one
    /// of `allowed`.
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
            let loaded = Sidecar::open_at(core.clone(), &image_path, false, true).unwrap();
            assert!(
                allowed.contains(&loaded.data.as_slice()),
                "a torn flush loaded {} bytes, none of the allowed states",
                loaded.data.len()
            );
        }
        journal.sync().unwrap();
        let reloaded = Sidecar::open_at(core.clone(), &path, false, true).unwrap();
        assert_eq!(reloaded.data, journal.data);
    }

    #[test]
    fn a_torn_flush_leaves_the_synced_journal_or_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let c = Container::create(
            dir.path().join("c.nvlhd"),
            NewKey::Open,
            CreateOptions::default(),
        )
        .unwrap();
        let core = c.core.clone();
        let mut journal =
            Sidecar::open_at(core.clone(), &dir.path().join("journal"), true, false).unwrap();

        // A transaction's first sync, ending inside a chunk.
        let first = pattern(3 * CHUNK + 1234, 1);
        journal.write(0, &first).unwrap();
        journal.sync().unwrap();

        // A spill: appends after the sync, rewriting that partial chunk.
        let mut grown = first.clone();
        grown.extend_from_slice(&pattern(3 * CHUNK + 777, 2));
        tear(
            &core,
            dir.path(),
            &mut journal,
            |j| j.write(first.len() as u64, &grown[first.len()..]).unwrap(),
            &[&first, &grown],
        );

        // Commit: the header is zeroed in place.
        let mut zeroed = grown.clone();
        zeroed[..28].fill(0);
        tear(
            &core,
            dir.path(),
            &mut journal,
            |j| j.write(0, &[0; 28]).unwrap(),
            &[&grown, &zeroed, &[]],
        );

        // The next transaction overwrites it from the start, shorter (as a
        // log does after a checkpoint).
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
}
