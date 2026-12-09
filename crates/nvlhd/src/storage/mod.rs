//! Where a container's bytes live: the [`Storage`] and [`StorageFile`]
//! traits, the [`FileStorage`] and [`MemoryStorage`] that ship with the
//! crate, and [`IntoStorage`], which turns a path into a [`FileStorage`].
//!
//! The page layer reads and writes a container only through these traits,
//! one call per batch of pages, so any byte store that can read and write
//! at an offset can hold a container. [`Core`](crate::pages::Core) holds an
//! `Arc<dyn Storage>` and the open main part; the dynamic dispatch is one
//! call per run of pages, next to the I/O and the crypto it carries.
//!
//! A storage holds up to three [`Part`]s:
//!
//! | Part | Holds | [`FileStorage`] keeps it in |
//! | --- | --- | --- |
//! | [`Part::Main`] | The container: superblock and arena | The path |
//! | [`Part::Wal`] | The index's write-ahead log, with [`WalLocation::Sidecar`](crate::WalLocation::Sidecar) | `<path>-wal` |
//! | [`Part::Journal`] | The index's rollback journal | `<path>-journal` |
//!
//! Only the main part is required. A storage that does not
//! [`support`](Storage::supports) the log part gets
//! [`WalLocation::Embedded`](crate::WalLocation::Embedded) by default (and
//! `Sidecar` is [`Error::Invalid`](crate::Error::Invalid)); without the
//! journal part, the VFS keeps the journal in memory. The journal is used
//! only while a container is created, when a crash leaves nothing worth
//! keeping, and while close leaves log mode, which rewrites index page 1
//! alone.
//!
//! [`Storage::lock`] returns a guard; a lock held elsewhere is
//! [`WouldBlock`](std::io::ErrorKind::WouldBlock), which opens retry until
//! [`Options::lock_timeout`](crate::Options::lock_timeout) and then report
//! as [`Error::Locked`](crate::Error::Locked). [`MemoryStorage`] allows one
//! writer or any number of readers across its clones.
//! [`Storage::write_new`] and [`Storage::replace`] let backups and
//! [`Container::rekey`](crate::Container::rekey) put a whole container in
//! place atomically.

pub(crate) mod file;
pub(crate) mod memory;

use std::any::Any;
use std::fmt;
use std::io::{self, IoSliceMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::Result;
use crate::pages::{IoProfile, SyncMode};

pub use file::{FileStorage, LockStrategy};
pub use memory::MemoryStorage;

/// One of the files a container keeps. Only [`Part::Main`] holds the
/// container; the others exist while it is open for writing, or after a
/// crash, and [`Storage::supports`] can leave them out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Part {
    /// The container itself: the superblock and every encrypted page.
    Main,
    /// The index's write-ahead log while the container is open for writing
    /// ([`WalLocation::Sidecar`](crate::WalLocation::Sidecar)). After a
    /// crash it holds commits the next open replays.
    Wal,
    /// The index's rollback journal: used while a container is created and
    /// while the index leaves its write-ahead log on close.
    Journal,
}

impl Part {
    /// Every part, [`Part::Main`] last: the order to remove them in.
    pub(crate) const ALL_MAIN_LAST: [Self; 3] = [Self::Wal, Self::Journal, Self::Main];
}

/// How [`Storage::open`] opens a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpenMode {
    /// An existing part, for reading only. A missing part is
    /// [`io::ErrorKind::NotFound`].
    Read,
    /// An existing part, for reading and writing. A missing part is
    /// [`io::ErrorKind::NotFound`].
    ReadWrite,
    /// A new, empty part, for reading and writing. A part that exists is
    /// [`io::ErrorKind::AlreadyExists`].
    CreateNew,
}

/// What [`Storage::write_new`] and [`Storage::replace`] call to write a
/// container into scratch storage.
pub type FillFn<'a> = dyn FnMut(&dyn Storage) -> Result<()> + 'a;

/// Where a container lives: a set of byte files ([`Part`]s) that can be
/// opened, removed and locked. [`FileStorage`] keeps them as files next to
/// each other, [`MemoryStorage`] in memory; implement it to keep a
/// container anywhere else (an object store, a browser's storage, a test
/// wrapper that injects faults).
///
/// Only [`Self::open`], [`Self::remove`], [`Self::exists`] and
/// [`Self::lock`] are required. A storage that holds only [`Part::Main`]
/// (see [`Self::supports`]) can do everything a file can: nvlhd then keeps
/// the write-ahead log inside the main part and the rollback journal in
/// memory.
///
/// # What nvlhd relies on
///
/// - **Reads** return what was written last, and zeros for a gap that a
///   write past the end left. [`StorageFile::read_at`] reads short only at
///   the end of the part.
/// - **Durability:** after [`StorageFile::sync`] returns, every write to
///   that part so far survives a crash; [`StorageFile::order`] makes earlier
///   writes reach storage before later ones. [`Self::sync_layout`] does the
///   same for creating and removing parts. A crash may lose or tear writes
///   that were not synced: nvlhd never depends on them, with one exception.
///   On storage without [`Part::Journal`], a crash while a container closes
///   can damage the index if it tears a single 4 KiB page write (page
///   aligned, at an offset that is a multiple of 4,096). Storage that
///   writes such a block whole or not at all (memory, an object store that
///   replaces objects whole, most SSDs) is not affected.
/// - **Locks:** [`Self::lock`] keeps two handles, in this process or
///   another, from writing one container: one exclusive lock, or any
///   number of shared ones. A lock held elsewhere is
///   [`io::ErrorKind::WouldBlock`]; nvlhd retries it for
///   [`Options::lock_timeout`](crate::Options::lock_timeout), then returns
///   [`Error::Locked`](crate::Error::Locked).
/// - **Errors** are [`io::Error`]s. [`io::ErrorKind::NotFound`] (a missing
///   part), [`io::ErrorKind::AlreadyExists`], [`io::ErrorKind::WouldBlock`]
///   (a lock), and [`io::ErrorKind::PermissionDenied`] or
///   [`io::ErrorKind::ReadOnlyFilesystem`] (opening for writing where only
///   reading is allowed, for
///   [`Access::ReadWriteOrReadOnly`](crate::Access::ReadWriteOrReadOnly))
///   carry meaning; any other kind fails the operation.
///
/// Every method takes `&self`: a storage is shared, through an `Arc`, by
/// the container and every [`Reader`](crate::Reader) on other threads.
///
/// ```
/// use std::io;
/// use std::sync::{Arc, Mutex};
/// use nvlhd::{OpenMode, Part, Storage, StorageFile, StorageLock, SyncMode};
///
/// /// A container in one growable buffer: only the main part, no locking
/// /// across processes.
/// #[derive(Debug, Default)]
/// struct Buffer(Arc<Mutex<Option<Vec<u8>>>>);
///
/// #[derive(Debug)]
/// struct BufferFile(Arc<Mutex<Option<Vec<u8>>>>);
///
/// impl Storage for Buffer {
///     fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
///         assert_eq!(part, Part::Main, "supports() says only the main part");
///         let mut bytes = self.0.lock().unwrap();
///         match (mode, bytes.is_some()) {
///             (OpenMode::CreateNew, true) => return Err(io::ErrorKind::AlreadyExists.into()),
///             (OpenMode::CreateNew, false) => *bytes = Some(Vec::new()),
///             (_, false) => return Err(io::ErrorKind::NotFound.into()),
///             _ => {}
///         }
///         Ok(Box::new(BufferFile(self.0.clone())))
///     }
///     fn remove(&self, part: Part) -> io::Result<()> {
///         if part == Part::Main {
///             *self.0.lock().unwrap() = None;
///         }
///         Ok(())
///     }
///     fn exists(&self, part: Part) -> io::Result<bool> {
///         Ok(part == Part::Main && self.0.lock().unwrap().is_some())
///     }
///     fn supports(&self, part: Part) -> bool {
///         part == Part::Main
///     }
///     fn lock(&self, _exclusive: bool) -> io::Result<StorageLock> {
///         Ok(StorageLock::new(()))
///     }
/// }
///
/// impl StorageFile for BufferFile {
///     fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
///         let bytes = self.0.lock().unwrap();
///         let bytes = bytes.as_deref().ok_or(io::ErrorKind::NotFound)?;
///         let start = (offset as usize).min(bytes.len());
///         let n = buf.len().min(bytes.len() - start);
///         buf[..n].copy_from_slice(&bytes[start..start + n]);
///         Ok(n)
///     }
///     fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
///         let mut bytes = self.0.lock().unwrap();
///         let bytes = bytes.as_mut().ok_or(io::ErrorKind::NotFound)?;
///         let end = offset as usize + buf.len();
///         if bytes.len() < end {
///             bytes.resize(end, 0);
///         }
///         bytes[offset as usize..end].copy_from_slice(buf);
///         Ok(())
///     }
///     fn len(&self) -> io::Result<u64> {
///         Ok(self.0.lock().unwrap().as_ref().map_or(0, |b| b.len() as u64))
///     }
///     fn set_len(&self, len: u64) -> io::Result<()> {
///         let mut bytes = self.0.lock().unwrap();
///         bytes.as_mut().ok_or(io::ErrorKind::NotFound)?.resize(len as usize, 0);
///         Ok(())
///     }
///     fn sync(&self, _mode: SyncMode) -> io::Result<()> {
///         Ok(())
///     }
/// }
///
/// # fn main() -> nvlhd::Result<()> {
/// let mut c = nvlhd::Container::options().unprotected().create(Buffer::default())?;
/// c.write(|tx| tx.create_object("note").map(drop))?;
/// # Ok(()) }
/// ```
pub trait Storage: Send + Sync + fmt::Debug {
    /// Opens `part`: see [`OpenMode`] for what each mode expects.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::NotFound`] or [`io::ErrorKind::AlreadyExists`] as
    /// [`OpenMode`] says; any error the storage has.
    fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>>;

    /// Removes `part`. A missing part is `Ok`. nvlhd closes a part before
    /// removing it.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn remove(&self, part: Part) -> io::Result<()>;

    /// Whether `part` exists.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn exists(&self, part: Part) -> io::Result<bool>;

    /// Whether this storage can hold `part`. [`Part::Main`] it must; the
    /// default says it holds every part. Without [`Part::Wal`], containers
    /// keep their write-ahead log inside the main part
    /// ([`WalLocation::Embedded`](crate::WalLocation::Embedded)); without
    /// [`Part::Journal`], the rollback journal stays in memory (see the
    /// durability notes on [`Storage`]).
    fn supports(&self, part: Part) -> bool {
        let _ = part;
        true
    }

    /// Takes the container's lock: `exclusive` for a writer, shared for a
    /// reader. Released when the returned [`StorageLock`] drops.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::WouldBlock`] while another handle holds it in a way
    /// that conflicts; any other error the storage has.
    fn lock(&self, exclusive: bool) -> io::Result<StorageLock>;

    /// Makes the parts created and removed so far durable (for files: a
    /// sync of their folder). The default does nothing.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn sync_layout(&self, mode: SyncMode) -> io::Result<()> {
        let _ = mode;
        Ok(())
    }

    /// The file the main part is, if it is one: what
    /// [`ReadOps::path`](crate::ReadOps::path) returns. The default is
    /// `None`.
    fn path(&self) -> Option<&Path> {
        None
    }

    /// Writes a new container here, atomically if the storage can: `fill`
    /// writes it into scratch storage (creating its [`Part::Main`] there),
    /// which then appears here as a whole, or not at all if `fill` fails.
    /// `mode` is how hard to sync the move ([`Self::sync_layout`]).
    ///
    /// The default checks that no container is here, then has `fill` write
    /// into `self`, and removes every part again if it fails. A crash part
    /// way can then leave a partial container here; [`FileStorage`] and
    /// [`MemoryStorage`] write elsewhere and move it into place.
    ///
    /// # Errors
    ///
    /// [`Error::Io`](crate::Error::Io) of kind
    /// [`io::ErrorKind::AlreadyExists`] if a container is here; whatever
    /// `fill` returns; I/O errors.
    fn write_new(&self, mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        if self.exists(Part::Main)? {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
        }
        match fill(&InPlace(self)) {
            Ok(()) => Ok(self.sync_layout(mode)?),
            Err(error) => {
                for part in Part::ALL_MAIN_LAST {
                    let _ = self.remove(part);
                }
                Err(error)
            }
        }
    }

    /// Replaces the container here atomically with the one `fill` writes
    /// into scratch storage, dropping this container's other parts.
    /// [`Container::rekey`](crate::Container::rekey) uses it: `fill` writes
    /// the new copy, then closes the container, and only then is it
    /// swapped in. The default is [`io::ErrorKind::Unsupported`].
    ///
    /// # Errors
    ///
    /// Whatever `fill` returns; I/O errors. If it fails, the container here
    /// is left as it was.
    fn replace(&self, mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        let _ = (mode, fill);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this storage cannot replace a container in place",
        )
        .into())
    }
}

/// One open [`Part`] of a [`Storage`]: bytes read and written at an
/// offset, from any thread at once.
#[allow(clippy::len_without_is_empty)] // `len` is a size, as `File::metadata().len()`
pub trait StorageFile: Send + Sync + fmt::Debug {
    /// Reads into `buf` from `offset`. Returns how many bytes it read:
    /// fewer than `buf.len()` only at the end of the part, and 0 at or past
    /// it.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize>;

    /// Reads into `bufs` back to back from `offset`. Returns how many bytes
    /// it read, fewer than they hold only at the end of the part. The
    /// default reads one buffer at a time; [`FileStorage`] reads them with
    /// one `preadv` on Unix.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn read_vectored_at(&self, bufs: &mut [IoSliceMut<'_>], offset: u64) -> io::Result<usize> {
        let mut done = 0_usize;
        for buf in bufs.iter_mut() {
            let want = buf.len();
            let mut filled = 0;
            while filled < want {
                let read = self.read_at(&mut buf[filled..], offset + (done + filled) as u64)?;
                if read == 0 {
                    return Ok(done + filled);
                }
                filled += read;
            }
            done += want;
        }
        Ok(done)
    }

    /// Writes all of `buf` at `offset`, growing the part if it ends past
    /// its end (a gap reads as zeros).
    ///
    /// # Errors
    ///
    /// Any error the storage has; a part opened with [`OpenMode::Read`]
    /// may refuse.
    fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()>;

    /// The part's length in bytes.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn len(&self) -> io::Result<u64>;

    /// Cuts the part to `len` bytes, or grows it with zeros.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn set_len(&self, len: u64) -> io::Result<()>;

    /// Makes every write to this part so far durable. `mode` says how hard
    /// to push (see [`SyncMode`]).
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn sync(&self, mode: SyncMode) -> io::Result<()>;

    /// Makes every write so far reach storage before any write that
    /// follows: a barrier, which a later [`Self::sync`] makes durable. The
    /// default syncs.
    ///
    /// # Errors
    ///
    /// Any error the storage has.
    fn order(&self, mode: SyncMode) -> io::Result<()> {
        self.sync(mode)
    }
}

/// A held [`Storage::lock`]: released when dropped. It holds whatever guard
/// the storage gave it.
pub struct StorageLock {
    _guard: Box<dyn Any + Send + Sync>,
}

impl StorageLock {
    /// A lock that holds `guard` until it drops; `StorageLock::new(())` for
    /// storage that needs nothing released.
    pub fn new(guard: impl Any + Send + Sync) -> Self {
        Self {
            _guard: Box::new(guard),
        }
    }
}

impl fmt::Debug for StorageLock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageLock").finish_non_exhaustive()
    }
}

/// Anything a container can live in: a path (`&str`, `String`, `&Path`,
/// `PathBuf`, which become a [`FileStorage`]), a [`Storage`], or an
/// `Arc<dyn Storage>`. The entry points ([`Options::create`],
/// [`Options::open`], [`Container::peek`], [`Backup::to`] and the rest)
/// take one.
///
/// [`Options::create`]: crate::Options::create
/// [`Options::open`]: crate::Options::open
/// [`Container::peek`]: crate::Container::peek
/// [`Backup::to`]: crate::Backup::to
pub trait IntoStorage {
    /// The storage, shared. A path becomes a [`FileStorage`] that locks
    /// with [`LockStrategy::LockFile`] when `io` is
    /// [`IoProfile::Network`], and [`LockStrategy::OsLock`] otherwise.
    fn into_storage(self, io: IoProfile) -> Arc<dyn Storage>;
}

impl IntoStorage for Arc<dyn Storage> {
    fn into_storage(self, _io: IoProfile) -> Arc<dyn Storage> {
        self
    }
}

impl<S: Storage + 'static> IntoStorage for S {
    fn into_storage(self, _io: IoProfile) -> Arc<dyn Storage> {
        Arc::new(self)
    }
}

macro_rules! path_into_storage {
    ($($ty:ty),*) => {$(
        impl IntoStorage for $ty {
            fn into_storage(self, io: IoProfile) -> Arc<dyn Storage> {
                Arc::new(FileStorage::for_profile(AsRef::<Path>::as_ref(&self), io))
            }
        }
    )*};
}

path_into_storage!(&str, String, &String, &Path, PathBuf, &PathBuf);

/// `self` as the scratch of [`Storage::write_new`]'s default.
#[derive(Debug)]
struct InPlace<'a, S: ?Sized>(&'a S);

impl<S: Storage + ?Sized> Storage for InPlace<'_, S> {
    fn open(&self, part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
        self.0.open(part, mode)
    }

    fn remove(&self, part: Part) -> io::Result<()> {
        self.0.remove(part)
    }

    fn exists(&self, part: Part) -> io::Result<bool> {
        self.0.exists(part)
    }

    fn supports(&self, part: Part) -> bool {
        self.0.supports(part)
    }

    fn lock(&self, exclusive: bool) -> io::Result<StorageLock> {
        self.0.lock(exclusive)
    }

    fn sync_layout(&self, mode: SyncMode) -> io::Result<()> {
        self.0.sync_layout(mode)
    }

    fn path(&self) -> Option<&Path> {
        self.0.path()
    }

    fn write_new(&self, mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        self.0.write_new(mode, fill)
    }

    fn replace(&self, mode: SyncMode, fill: &mut FillFn<'_>) -> Result<()> {
        self.0.replace(mode, fill)
    }
}

// ---- helpers for the page layer --------------------------------------------

/// Reads `buf.len()` bytes at `offset`; bytes past the end of the part read
/// as zero. Returns how many bytes came from the part.
pub(crate) fn read_or_zero(file: &dyn StorageFile, buf: &mut [u8], offset: u64) -> Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        let read = file.read_at(&mut buf[done..], offset + done as u64)?;
        if read == 0 {
            buf[done..].fill(0);
            break;
        }
        done += read;
    }
    Ok(done)
}

/// Reads into `bufs` back to back from `offset`, as few calls as the
/// storage allows. Bytes past the end of the part read as zero.
pub(crate) fn read_vectored_or_zero(
    file: &dyn StorageFile,
    mut offset: u64,
    mut bufs: &mut [IoSliceMut<'_>],
) -> Result<()> {
    while !bufs.is_empty() {
        let read = file.read_vectored_at(bufs, offset)?;
        if read == 0 {
            for buf in bufs.iter_mut() {
                buf.fill(0);
            }
            break;
        }
        offset += read as u64;
        IoSliceMut::advance_slices(&mut bufs, read);
    }
    Ok(())
}

/// Writes to a [`StorageFile`] front to back, for code that streams a copy
/// into an [`io::Write`].
pub(crate) struct FileWriter<'a> {
    pub(crate) file: &'a dyn StorageFile,
    pub(crate) at: u64,
}

impl io::Write for FileWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write_at(buf, self.at)?;
        self.at += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A path with `suffix` appended to its file name (`<path>-wal`).
pub(crate) fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}
