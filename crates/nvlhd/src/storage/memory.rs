//! [`MemoryStorage`]: a container in memory.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use crate::error::Result;
use crate::pages::SyncMode;
use crate::storage::{FillFn, OpenMode, Part, Storage, StorageFile, StorageLock};

/// A container in memory: for tests, for containers that arrive as bytes
/// (a download, a browser's storage) and leave as bytes, and for scratch
/// work.
///
/// Clones share the same bytes, so a clone kept aside reopens what a
/// container wrote: [`Self::to_bytes`] gives the main part, and
/// [`Self::from_bytes`] starts from one. Locks work across clones (one
/// writer, or any number of readers), syncs do nothing, and every
/// [`Part`] is supported.
///
/// ```
/// use nvlhd::prelude::*;
/// use nvlhd::MemoryStorage;
///
/// # fn main() -> nvlhd::Result<()> {
/// let storage = MemoryStorage::new();
/// let mut c = Container::options().unprotected().create(storage.clone())?;
/// c.write(|tx| tx.create_object("note").map(drop))?;
/// c.close()?;
///
/// let bytes = storage.to_bytes(); // upload it, store it
/// let c = Container::options().open(MemoryStorage::from_bytes(bytes))?;
/// assert_eq!(c.query().count()?, 1);
/// # Ok(()) }
/// ```
#[derive(Clone, Default)]
pub struct MemoryStorage {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    parts: Mutex<HashMap<Part, Arc<RwLock<Vec<u8>>>>>,
    lock: Arc<Mutex<LockState>>,
}

#[derive(Default)]
struct LockState {
    writer: bool,
    readers: usize,
}

impl MemoryStorage {
    /// Empty storage, for [`Options::create`](crate::Options::create).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Storage whose main part is `bytes`: a container's file, e.g.
    /// downloaded or read from [`Self::to_bytes`].
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let storage = Self::new();
        storage
            .parts()
            .insert(Part::Main, Arc::new(RwLock::new(bytes)));
        storage
    }

    /// A copy of the main part: the container's file, as
    /// [`Self::from_bytes`] takes it. Empty if there is none.
    ///
    /// While a container is open for writing, commits since its last
    /// checkpoint may be only in its write-ahead log, a separate
    /// [`Part::Wal`]: [`Container::close`](crate::Container::close) it
    /// first, or open it with
    /// [`WalLocation::Embedded`](crate::WalLocation::Embedded) so the log
    /// is inside the main part.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.part(Part::Main)
            .map(|data| read(&data).clone())
            .unwrap_or_default()
    }

    /// The main part's length in bytes (0 if there is none).
    #[must_use]
    pub fn len(&self) -> u64 {
        self.part(Part::Main)
            .map_or(0, |data| read(&data).len() as u64)
    }

    /// Whether the main part is empty or missing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn parts(&self) -> MutexGuard<'_, HashMap<Part, Arc<RwLock<Vec<u8>>>>> {
        self.inner.parts.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn part(&self, part: Part) -> Option<Arc<RwLock<Vec<u8>>>> {
        self.parts().get(&part).cloned()
    }

    /// Moves `scratch`'s main part here and drops the others.
    fn install(&self, scratch: &Self) {
        let main = scratch.part(Part::Main);
        let mut parts = self.parts();
        parts.clear();
        if let Some(main) = main {
            parts.insert(Part::Main, main);
        }
    }
}

impl fmt::Debug for MemoryStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStorage")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

impl Storage for MemoryStorage {
    fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
        let mut parts = self.parts();
        let data = match (mode, parts.get(&part)) {
            (OpenMode::CreateNew, Some(_)) => return Err(io::ErrorKind::AlreadyExists.into()),
            (OpenMode::CreateNew, None) => parts.entry(part).or_default().clone(),
            (_, Some(data)) => data.clone(),
            (_, None) => return Err(io::ErrorKind::NotFound.into()),
        };
        Ok(Box::new(MemoryFile {
            data,
            writable: mode != OpenMode::Read,
        }))
    }

    fn remove(&self, part: Part) -> io::Result<()> {
        self.parts().remove(&part);
        Ok(())
    }

    fn exists(&self, part: Part) -> io::Result<bool> {
        Ok(self.parts().contains_key(&part))
    }

    fn lock(&self, exclusive: bool) -> io::Result<StorageLock> {
        let mut state = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        if state.writer || (exclusive && state.readers > 0) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "the container is already open",
            ));
        }
        if exclusive {
            state.writer = true;
        } else {
            state.readers += 1;
        }
        Ok(StorageLock::new(MemoryLock {
            state: self.inner.lock.clone(),
            exclusive,
        }))
    }

    fn write_new(&self, _mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        if self.exists(Part::Main)? {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        let scratch = Self::new();
        fill(&scratch)?;
        let mut parts = self.parts();
        if parts.contains_key(&Part::Main) {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        if let Some(main) = scratch.part(Part::Main) {
            parts.insert(Part::Main, main);
        }
        Ok(())
    }

    fn replace(&self, _mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        let scratch = Self::new();
        fill(&scratch)?;
        self.install(&scratch);
        Ok(())
    }
}

/// A held [`MemoryStorage`] lock.
struct MemoryLock {
    state: Arc<Mutex<LockState>>,
    exclusive: bool,
}

impl Drop for MemoryLock {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if self.exclusive {
            state.writer = false;
        } else {
            state.readers = state.readers.saturating_sub(1);
        }
    }
}

fn read(data: &RwLock<Vec<u8>>) -> std::sync::RwLockReadGuard<'_, Vec<u8>> {
    data.read().unwrap_or_else(|e| e.into_inner())
}

/// An open part of a [`MemoryStorage`]. Removing the part leaves an open
/// handle working on the bytes it had.
struct MemoryFile {
    data: Arc<RwLock<Vec<u8>>>,
    writable: bool,
}

impl fmt::Debug for MemoryFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryFile")
            .field("len", &read(&self.data).len())
            .field("writable", &self.writable)
            .finish()
    }
}

impl MemoryFile {
    fn write(&self) -> io::Result<std::sync::RwLockWriteGuard<'_, Vec<u8>>> {
        if !self.writable {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "opened for reading",
            ));
        }
        Ok(self.data.write().unwrap_or_else(|e| e.into_inner()))
    }
}

fn index(offset: u64) -> io::Result<usize> {
    usize::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

impl StorageFile for MemoryFile {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let data = read(&self.data);
        let start = index(offset)?.min(data.len());
        let n = buf.len().min(data.len() - start);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }

    fn read_vectored_at(
        &self,
        bufs: &mut [io::IoSliceMut<'_>],
        offset: u64,
    ) -> io::Result<usize> {
        let data = read(&self.data);
        let mut at = index(offset)?.min(data.len());
        let mut done = 0;
        for buf in bufs.iter_mut() {
            let n = buf.len().min(data.len() - at);
            buf[..n].copy_from_slice(&data[at..at + n]);
            done += n;
            at += n;
            if n < buf.len() {
                break;
            }
        }
        Ok(done)
    }

    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
        let mut data = self.write()?;
        let start = index(offset)?;
        let end = start
            .checked_add(buf.len())
            .ok_or(io::ErrorKind::InvalidInput)?;
        if data.len() < end {
            data.resize(end, 0);
        }
        data[start..end].copy_from_slice(buf);
        Ok(())
    }

    fn len(&self) -> io::Result<u64> {
        Ok(read(&self.data).len() as u64)
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        let len = index(len)?;
        let mut data = self.write()?;
        data.resize(len, 0);
        if data.capacity() > 2 * len.max(4096) {
            data.shrink_to_fit();
        }
        Ok(())
    }

    fn sync(&self, _mode: SyncMode) -> io::Result<()> {
        Ok(())
    }
}
