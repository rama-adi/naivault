//! One writer per container: an OS lock on the file (other processes) plus
//! a process-wide registry keyed by the file's identity (this process, where
//! the OS lock would not stop a second open on some platforms).
//!
//! An embedding runtime (e.g. a terminated worker thread) can leave a
//! handle that is never dropped normally. Its
//! registry entry holds only a weak reference, so once that handle is
//! finally dropped (or was never really alive) the entry is reclaimed.

use std::collections::HashMap;
use std::fs::File;
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::error::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileIdentity(u64, u64);

static OPEN: LazyLock<Mutex<HashMap<FileIdentity, Weak<LockToken>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Held while the container is open; releases the registry entry on drop.
/// The OS lock goes away with the file descriptor.
pub(crate) struct LockToken {
    identity: FileIdentity,
}

impl Drop for LockToken {
    fn drop(&mut self) {
        if let Ok(mut open) = OPEN.lock()
            && open
                .get(&self.identity)
                .is_some_and(|weak| weak.strong_count() == 0)
        {
            open.remove(&self.identity);
        }
    }
}

pub(crate) fn acquire(file: &File, exclusive: bool) -> Result<Arc<LockToken>> {
    let identity = identity(file)?;
    let mut open = OPEN
        .lock()
        .map_err(|_| Error::corrupt("lock registry poisoned"))?;
    if open
        .get(&identity)
        .is_some_and(|weak| weak.strong_count() > 0)
    {
        return Err(Error::Locked);
    }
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
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if attempts < 20 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => return Err(Error::Locked),
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    let token = Arc::new(LockToken { identity });
    open.insert(identity, Arc::downgrade(&token));
    Ok(token)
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
