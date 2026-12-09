//! [`FileStorage`]: a container as a file, with its write-ahead log and
//! rollback journal as `<file>-wal` and `<file>-journal` next to it.
//!
//! Reads use `preadv` for batches of pages on Unix (Windows reads one
//! buffer at a time). [`SyncMode::Normal`] syncs with `fsync`;
//! [`SyncMode::Full`] uses `F_FULLFSYNC` on Apple platforms, and
//! `F_BARRIERFSYNC` for [`StorageFile::order`]. Creating and removing parts
//! syncs the folder.
//!
//! One writer per container. [`LockStrategy::OsLock`] takes an advisory
//! lock on the same handle the container reads and writes through (Windows
//! refuses I/O through other handles to a `LockFileEx`-locked range). It
//! retries for 200 ms because a forked child elsewhere in the process holds
//! a copy of the file description until it execs.
//!
//! [`LockStrategy::LockFile`] creates `<file>.lock` with `O_EXCL` for
//! network mounts where `flock` is local-only or missing, and is the
//! default under [`IoProfile::Network`]. Both strategies also register the
//! file's identity (device and inode, or volume and file index) in a
//! process-wide map, because some platforms let a second open in the same
//! process re-acquire the OS lock.
//!
//! An embedding runtime (a terminated worker thread, say) can leave a
//! handle that is never dropped normally. Its registry entry holds only a
//! weak reference, so once that handle is finally dropped (or was never
//! really alive) the entry is reclaimed.
//!
//! [`Storage::write_new`] writes `<dest>.nvlhd-tmp-XXXXXXXX` next to the
//! destination, syncs it, and hard-links it to the destination (which fails
//! if the destination exists; without hard links it checks and renames). It
//! then unlinks the temporary name and syncs the folder. [`Storage::replace`]
//! writes `<file>.nvlhd-rekey-XXXXXXXX`, removes the old log and journal,
//! renames the copy over the container and syncs the folder.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, IoSliceMut, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::error::{Error, Result, io_error_at};
use crate::pages::{IoProfile, SyncMode};
use crate::storage::{FillFn, OpenMode, Part, Storage, StorageFile, StorageLock, suffixed};

/// How a [`FileStorage`] keeps two handles, in this process, another
/// process or on another host, from opening one container at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum LockStrategy {
    /// OS advisory file locks (`flock` on Unix, `LockFileEx` on Windows).
    /// Fast and automatically released on process crash; best for local disks.
    #[default]
    OsLock,
    /// Cooperative atomic lockfile (`<container>.lock` via `O_CREAT | O_EXCL`).
    /// Works reliably across NFS, SMB, FUSE, and cloud-mounted drives where
    /// `flock` may be local-only or unsupported. A crash leaves the lock
    /// file behind; delete it once no other handle has the container open.
    LockFile,
}

/// A container in a file, the default [`Storage`]: a path given to
/// [`Options::create`](crate::Options::create) or
/// [`Options::open`](crate::Options::open) becomes one.
///
/// The write-ahead log and rollback journal are `<path>-wal` and
/// `<path>-journal`, and [`LockStrategy::LockFile`] uses `<path>.lock`.
/// [`Storage::write_new`] and [`Storage::replace`] write to a temporary
/// file next to `path` and move it into place. I/O errors name the file.
///
/// ```no_run
/// use nvlhd::{Container, FileStorage, LockStrategy};
/// # fn main() -> nvlhd::Result<()> {
/// // On a network share, where flock may not reach other hosts.
/// let storage = FileStorage::new("/mnt/nas/photos.nvlhd").lock(LockStrategy::LockFile);
/// let c = Container::options().password("hunter2").open(storage)?;
/// # Ok(()) }
/// ```
pub struct FileStorage {
    path: PathBuf,
    strategy: LockStrategy,
    /// The main file this storage opened last, so the OS lock is taken on
    /// the same handle the container reads and writes through (Windows
    /// refuses I/O through other handles to a locked range).
    main: Mutex<Weak<File>>,
}

impl FileStorage {
    /// The container at `path`, locked with [`LockStrategy::OsLock`].
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            strategy: LockStrategy::OsLock,
            main: Mutex::new(Weak::new()),
        }
    }

    /// What a path becomes: [`LockStrategy::LockFile`] for
    /// [`IoProfile::Network`].
    pub(crate) fn for_profile(path: &Path, io: IoProfile) -> Self {
        Self::new(path).lock(match io {
            IoProfile::Local => LockStrategy::OsLock,
            IoProfile::Network => LockStrategy::LockFile,
        })
    }

    /// How to lock the container (default [`LockStrategy::OsLock`]).
    #[must_use]
    pub fn lock(mut self, strategy: LockStrategy) -> Self {
        self.strategy = strategy;
        self
    }

    /// The container file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The lock strategy.
    #[must_use]
    pub fn lock_strategy(&self) -> LockStrategy {
        self.strategy
    }

    fn part_path(&self, part: Part) -> PathBuf {
        match part {
            Part::Main => self.path.clone(),
            Part::Wal => suffixed(&self.path, "-wal"),
            Part::Journal => suffixed(&self.path, "-journal"),
        }
    }

    /// A storage for the file next to this one at `path`, locked the same way.
    fn sibling(&self, path: PathBuf) -> Self {
        Self::new(path).lock(self.strategy)
    }
}

impl Clone for FileStorage {
    fn clone(&self) -> Self {
        Self::new(self.path.clone()).lock(self.strategy)
    }
}

impl fmt::Debug for FileStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileStorage")
            .field("path", &self.path)
            .field("lock", &self.strategy)
            .finish()
    }
}

impl Storage for FileStorage {
    fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
        let path = self.part_path(part);
        let mut options = OpenOptions::new();
        options.read(true);
        match mode {
            OpenMode::Read => {}
            OpenMode::ReadWrite => {
                options.write(true);
            }
            OpenMode::CreateNew => {
                options.write(true).create_new(true);
            }
        }
        let file = Arc::new(options.open(&path).map_err(|e| io_error_at(&path, e))?);
        if part == Part::Main {
            *self.main.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&file);
        }
        Ok(Box::new(FileHandle { file, path }))
    }

    fn remove(&self, part: Part) -> io::Result<()> {
        let path = self.part_path(part);
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(io_error_at(&path, error)),
            _ => Ok(()),
        }
    }

    fn exists(&self, part: Part) -> io::Result<bool> {
        let path = self.part_path(part);
        path.try_exists().map_err(|e| io_error_at(&path, e))
    }

    fn lock(&self, exclusive: bool) -> io::Result<StorageLock> {
        let open = self
            .main
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade();
        let file = match open {
            Some(file) => file,
            None => Arc::new(File::open(&self.path).map_err(|e| io_error_at(&self.path, e))?),
        };
        let token = acquire(&file, &self.path, exclusive, self.strategy)?;
        Ok(StorageLock::new((token, file)))
    }

    fn sync_layout(&self, mode: SyncMode) -> io::Result<()> {
        sync_dir(&self.path, mode)
    }

    fn path(&self) -> Option<&Path> {
        Some(&self.path)
    }

    fn write_new(&self, mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        refuse_existing(&self.path)?;
        let temp = TempCopy::new(&self.path, ".nvlhd-tmp")?;
        fill(&self.sibling(temp.path.clone()))?;
        temp.persist(&self.path, mode)
    }

    fn replace(&self, mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        let mut temp = TempCopy::new(&self.path, ".nvlhd-rekey")?;
        fill(&self.sibling(temp.path.clone()))?;
        // The old container's write-ahead log and journal must not meet
        // the new file.
        for part in [Part::Wal, Part::Journal] {
            self.remove(part)?;
        }
        std::fs::rename(&temp.path, &self.path).map_err(|e| io_error_at(&self.path, e))?;
        temp.kept = true;
        Ok(sync_dir(&self.path, mode)?)
    }
}

/// An open part of a [`FileStorage`].
struct FileHandle {
    file: Arc<File>,
    path: PathBuf,
}

impl fmt::Debug for FileHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FileHandle").field(&self.path).finish()
    }
}

impl FileHandle {
    fn at(&self, error: io::Error) -> io::Error {
        io_error_at(&self.path, error)
    }
}

impl StorageFile for FileHandle {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            let read = read_at(&self.file, &mut buf[done..], offset + done as u64)
                .map_err(|e| self.at(e))?;
            if read == 0 {
                break;
            }
            done += read;
        }
        Ok(done)
    }

    fn read_vectored_at(&self, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize> {
        read_vectored_at(&self.file, bufs, offset).map_err(|e| self.at(e))
    }

    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        let mut done = 0;
        while done < buf.len() {
            let written =
                write_at(&self.file, &buf[done..], offset + done as u64).map_err(|e| self.at(e))?;
            if written == 0 {
                return Err(self.at(io::ErrorKind::WriteZero.into()));
            }
            done += written;
        }
        Ok(())
    }

    fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata().map_err(|e| self.at(e))?.len())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len).map_err(|e| self.at(e))
    }

    fn sync(&self, mode: SyncMode) -> io::Result<()> {
        sync_file(&self.file, mode).map_err(|e| self.at(e))
    }

    fn order(&self, mode: SyncMode) -> io::Result<()> {
        order_file(&self.file, mode).map_err(|e| self.at(e))
    }
}

// ---- positioned I/O and syncing --------------------------------------------

#[cfg(unix)]
fn read_vectored_at(file: &File, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize> {
    use std::os::fd::AsRawFd;
    // IOV_MAX is 1024 on every unix this builds for.
    let count = bufs.len().min(1024) as libc::c_int;
    let offset =
        libc::off_t::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    loop {
        // SAFETY: `IoSliceMut` is ABI compatible with `iovec` on unix, and
        // each of the `count` buffers is a live, exclusively borrowed slice.
        let read = unsafe { libc::preadv(file.as_raw_fd(), bufs.as_ptr().cast(), count, offset) };
        if read >= 0 {
            return Ok(read as usize);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(windows)]
fn read_vectored_at(file: &File, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize> {
    let mut done = 0;
    for buf in bufs.iter_mut() {
        let read = read_at(file, buf, offset + done as u64)?;
        done += read;
        if read < buf.len() {
            break;
        }
    }
    Ok(done)
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match file.read_at(buf, offset) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(unix)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
        match file.write_at(buf, offset) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    match file.seek_read(buf, offset) {
        // Reading at or past the end of the file reports EOF as an error.
        Err(error) if error.raw_os_error() == Some(38) => Ok(0),
        result => result,
    }
}

#[cfg(windows)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

fn sync_file(file: &File, mode: SyncMode) -> io::Result<()> {
    // Rust's `sync_data` is `F_FULLFSYNC` on Apple platforms; plain fsync
    // is SQLite's default there.
    #[cfg(target_vendor = "apple")]
    if mode == SyncMode::Normal {
        use std::os::fd::AsRawFd;
        // SAFETY: fsync on a descriptor this File owns.
        if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(());
    }
    let _ = mode;
    file.sync_data()
}

/// Makes every write to `file` so far reach storage before any write that
/// follows, for a later sync in `mode` to make durable. In `Full` mode on
/// Apple platforms that is `F_BARRIERFSYNC`: a write barrier at the drive,
/// without the cache flush of `F_FULLFSYNC`. Elsewhere it is a sync.
fn order_file(file: &File, mode: SyncMode) -> io::Result<()> {
    #[cfg(target_vendor = "apple")]
    if mode == SyncMode::Full {
        use std::os::fd::AsRawFd;
        // SAFETY: fcntl on a descriptor this File owns, no argument.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_BARRIERFSYNC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        return Ok(());
    }
    sync_file(file, mode)
}

/// Makes a directory entry change (create, delete, rename) of `path` durable.
fn sync_dir(path: &Path, mode: SyncMode) -> io::Result<()> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let handle = File::open(dir).map_err(|e| io_error_at(dir, e))?;
        sync_file(&handle, mode).map_err(|e| io_error_at(dir, e))?;
    }
    let _ = (path, mode);
    Ok(())
}

// ---- writing a container elsewhere, then moving it into place -------------

/// An existing `dest` (even a dangling link) is refused before any work.
fn refuse_existing(dest: &Path) -> Result<()> {
    if dest.symlink_metadata().is_ok() {
        return Err(Error::Io(io_error_at(
            dest,
            io::ErrorKind::AlreadyExists.into(),
        )));
    }
    Ok(())
}

/// The temporary file a copy is written to before it moves into place.
/// Dropped before it is kept, it deletes itself and any sidecar files.
struct TempCopy {
    path: PathBuf,
    kept: bool,
}

impl TempCopy {
    /// Picks `<dest><tag>-XXXXXXXX` next to `dest`, a name nothing has.
    fn new(dest: &Path, tag: &str) -> Result<Self> {
        let name = dest
            .file_name()
            .ok_or(Error::Invalid("the destination path has no file name"))?;
        loop {
            let mut temp_name = OsString::from(name);
            temp_name.push(format!("{tag}-{:08x}", rand::random::<u32>()));
            let path = dest.with_file_name(temp_name);
            if path.symlink_metadata().is_err() {
                return Ok(Self { path, kept: false });
            }
        }
    }

    /// Moves the copy to `dest` without replacing anything there, then
    /// syncs the folder.
    fn persist(mut self, dest: &Path, sync: SyncMode) -> Result<()> {
        // A hard link fails if `dest` exists, so nothing is replaced even if
        // it appeared during the copy.
        match std::fs::hard_link(&self.path, dest) {
            Ok(()) => {
                self.kept = true;
                let _ = std::fs::remove_file(&self.path);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(Error::Io(io_error_at(dest, error)));
            }
            // A file system without hard links: check, then rename.
            Err(_) => {
                refuse_existing(dest)?;
                std::fs::rename(&self.path, dest).map_err(|e| io_error_at(dest, e))?;
                self.kept = true;
            }
        }
        Ok(sync_dir(dest, sync)?)
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
        for suffix in ["-wal", "-journal", ".lock"] {
            let _ = std::fs::remove_file(suffixed(&self.path, suffix));
        }
    }
}

// ---- locking ---------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileIdentity(u64, u64);

static OPEN: LazyLock<Mutex<HashMap<FileIdentity, Weak<LockToken>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Held while the container is open; releases the registry entry (and any
/// cooperative lockfile) on drop. The OS lock goes away with the file
/// descriptor, which the [`StorageLock`] holds too.
struct LockToken {
    identity: FileIdentity,
    lock_file: Option<PathBuf>,
}

impl Drop for LockToken {
    fn drop(&mut self) {
        if let Some(lock_path) = &self.lock_file {
            let _ = std::fs::remove_file(lock_path);
        }
        if let Ok(mut open) = OPEN.lock()
            && open
                .get(&self.identity)
                .is_some_and(|weak| weak.strong_count() == 0)
        {
            open.remove(&self.identity);
        }
    }
}

fn lockfile_path(path: &Path) -> PathBuf {
    suffixed(path, ".lock")
}

/// Whether a [`LockStrategy::LockFile`] handle holds the container at
/// `path`, whatever strategy this process uses.
pub(crate) fn lockfile_held(path: &Path) -> bool {
    lockfile_path(path).exists()
}

fn would_block() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, "the container is already open")
}

fn acquire(
    file: &File,
    path: &Path,
    exclusive: bool,
    strategy: LockStrategy,
) -> io::Result<Arc<LockToken>> {
    let identity = identity(file).map_err(|e| io_error_at(path, e))?;
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if open
        .get(&identity)
        .is_some_and(|weak| weak.strong_count() > 0)
    {
        return Err(would_block());
    }
    let lock_file = match strategy {
        LockStrategy::OsLock => {
            acquire_os_lock(file, exclusive).map_err(|e| io_error_at(path, e))?;
            None
        }
        LockStrategy::LockFile => {
            let lock_path = lockfile_path(path);
            if exclusive {
                acquire_lockfile(&lock_path)?;
                Some(lock_path)
            } else {
                // Read-only open checks that no writer holds the lockfile.
                if lock_path.exists() {
                    return Err(would_block());
                }
                None
            }
        }
    };
    let token = Arc::new(LockToken {
        identity,
        lock_file,
    });
    open.insert(identity, Arc::downgrade(&token));
    Ok(token)
}

fn acquire_os_lock(file: &File, exclusive: bool) -> io::Result<()> {
    // A process forked elsewhere in this process holds a copy of every open
    // file description until it execs, so a lock released a moment ago can
    // still look held. Retry briefly before calling it taken.
    let mut attempts = 0;
    loop {
        let locked = if exclusive {
            file.try_lock()
        } else {
            file.try_lock_shared()
        };
        match locked {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if attempts < 20 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(would_block()),
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
    }
}

fn acquire_lockfile(lock_path: &Path) -> io::Result<()> {
    let mut attempts = 0;
    loop {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "pid={}", std::process::id());
                let _ = f.sync_data();
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempts < 10 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(would_block());
            }
            Err(error) => return Err(io_error_at(lock_path, error)),
        }
    }
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(FileIdentity(meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid handle owned by `file` and an out struct.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileIdentity(
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}
