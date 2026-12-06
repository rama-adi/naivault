//! One writer per container: an OS lock on the file (or an atomic `.lock`
//! file for network mounts where `flock` is unreliable or local-only) plus
//! a process-wide registry keyed by the file's identity (this process, where
//! the OS lock would not stop a second open on some platforms).
//!
//! An embedding runtime (e.g. a terminated worker thread) can leave a
//! handle that is never dropped normally. Its registry entry holds only a
//! weak reference, so once that handle is finally dropped (or was never
//! really alive) the entry is reclaimed.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::error::{Error, Result};

/// How exclusive access to a container file is coordinated across processes
/// and hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum LockStrategy {
    /// OS advisory file locks (`flock` on Unix, `LockFileEx` on Windows).
    /// Fast and automatically released on process crash; best for local disks.
    #[default]
    OsLock,
    /// Cooperative atomic lockfile (`<container>.lock` via `O_CREAT | O_EXCL`).
    /// Works reliably across NFS, SMB, FUSE, and cloud-mounted drives where
    /// `flock` may be local-only or unsupported.
    LockFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileIdentity(u64, u64);

static OPEN: LazyLock<Mutex<HashMap<FileIdentity, Weak<LockToken>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Held while the container is open; releases the registry entry (and any
/// cooperative lockfile) on drop. The OS lock goes away with the file descriptor.
pub(crate) struct LockToken {
    identity: FileIdentity,
    lock_file: Option<PathBuf>,
}

impl LockToken {
    pub(crate) fn strategy(&self) -> LockStrategy {
        if self.lock_file.is_some() {
            LockStrategy::LockFile
        } else {
            LockStrategy::OsLock
        }
    }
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

pub(crate) fn lockfile_path(path: &Path) -> PathBuf {
    crate::pages::sidecar_path(path, ".lock")
}

/// [`acquire`], retrying while another handle holds the lock, for up to
/// `wait` (no retries when zero).
pub(crate) fn acquire_waiting(
    file: &File,
    path: &Path,
    exclusive: bool,
    strategy: LockStrategy,
    wait: Duration,
) -> Result<Arc<LockToken>> {
    let deadline = Instant::now() + wait;
    loop {
        match acquire(file, path, exclusive, strategy) {
            Err(Error::Locked) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50).min(wait));
            }
            result => return result,
        }
    }
}

pub(crate) fn acquire(
    file: &File,
    path: &Path,
    exclusive: bool,
    strategy: LockStrategy,
) -> Result<Arc<LockToken>> {
    let identity = identity(file)?;
    let mut open = OPEN.lock()?;
    if open
        .get(&identity)
        .is_some_and(|weak| weak.strong_count() > 0)
    {
        return Err(Error::Locked);
    }
    let lock_file = match strategy {
        LockStrategy::OsLock => {
            acquire_os_lock(file, exclusive)?;
            None
        }
        LockStrategy::LockFile => {
            if exclusive {
                let lock_path = lockfile_path(path);
                acquire_lockfile(&lock_path)?;
                Some(lock_path)
            } else {
                // Read-only open checks that no writer holds the lockfile.
                if lockfile_path(path).exists() {
                    return Err(Error::Locked);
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

fn acquire_os_lock(file: &File, exclusive: bool) -> Result<()> {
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
            Err(std::fs::TryLockError::WouldBlock) => return Err(Error::Locked),
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

fn acquire_lockfile(lock_path: &Path) -> Result<()> {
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
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && attempts < 10 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(Error::Locked);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(unix)]
fn identity(file: &File) -> Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(FileIdentity(meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn identity(file: &File) -> Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid handle owned by `file` and an out struct.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(FileIdentity(
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}
