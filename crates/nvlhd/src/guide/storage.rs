//! Where a container lives: files, memory, or your own [`Storage`].
//!
//! [`Options::create`], [`Options::open`], [`Options::open_or_create`],
//! [`Container::peek`], [`Container::is_container`], [`Container::remove`] and
//! [`Backup::to`] take any [`IntoStorage`]: a path, a [`FileStorage`], a
//! [`MemoryStorage`], your own [`Storage`], or an `Arc<dyn Storage>`. A path is
//! a [`FileStorage`] with the defaults of the [`IoProfile`] in use.
//!
//! ```rust
//! use nvlhd::prelude::*;
//! use nvlhd::{FileStorage, LockStrategy, MemoryStorage};
//!
//! # let dir = tempfile::tempdir()?;
//! # let path = dir.path().join("vault.nvlhd");
//! // A path: the container is that file, with `-wal` and `-journal` files (and
//! // a `.lock` file under LockStrategy::LockFile) next to it while open.
//! let c = Container::options().unprotected().create(&path)?;
//! assert_eq!(c.path(), Some(path.as_path()));
//! c.close()?;
//!
//! // The same file, locked with a lock file instead of an OS lock.
//! let c = Container::options().open(FileStorage::new(&path).lock(LockStrategy::LockFile))?;
//! c.close()?;
//!
//! // In memory. Clones share the bytes.
//! let storage = MemoryStorage::new();
//! let mut c = Container::options().unprotected().create(storage.clone())?;
//! c.write(|tx| tx.create_object("text/plain").map(drop))?;
//! c.backup().to(dir.path().join("copy.nvlhd"))?;
//! c.close()?;
//! let c = Container::options().open(MemoryStorage::from_bytes(storage.to_bytes()))?;
//! assert_eq!(c.query().count()?, 1);
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`MemoryStorage::to_bytes`] copies [`Part::Main`] only. While a container is
//! open for writing, recent commits may still live in the separate write-ahead
//! log. Close the container first, or open it with
//! [`wal(WalLocation::Embedded)`](Options::wal) to keep the log inside the main
//! part.
//!
//! # Implementing `Storage`
//!
//! A [`Storage`] opens, removes and locks a container's parts ([`Part::Main`],
//! [`Part::Wal`], [`Part::Journal`]). Each open part is a [`StorageFile`] with
//! positional reads and writes.
//!
//! Only [`Part::Main`] is required. If [`Storage::supports`] returns `false`
//! for the other parts, nvlhd keeps the write-ahead log inside the main part
//! and the rollback journal in memory. Create, write, [`Reader`]s, compaction,
//! checks, backups and crash recovery all still work. Only [`Container::rekey`]
//! requires [`Storage::replace`]; without it, write a rekeyed copy with
//! [`Backup::rekey`] instead.
//!
//! ```rust
//! use std::io;
//! use std::sync::{Arc, Mutex};
//! use nvlhd::prelude::*;
//! use nvlhd::{OpenMode, Part, Storage, StorageFile, StorageLock, SyncMode};
//!
//! /// A container in one buffer, for one process.
//! #[derive(Debug, Default)]
//! struct Buffer(Arc<Mutex<Option<Vec<u8>>>>);
//!
//! #[derive(Debug)]
//! struct BufferFile(Arc<Mutex<Option<Vec<u8>>>>);
//!
//! impl Storage for Buffer {
//!     fn open(&self, _part: Part, mode: OpenMode) -> io::Result<Box<dyn StorageFile>> {
//!         let mut bytes = self.0.lock().expect("not poisoned");
//!         match (mode, bytes.is_some()) {
//!             (OpenMode::CreateNew, true) => return Err(io::ErrorKind::AlreadyExists.into()),
//!             (OpenMode::CreateNew, false) => *bytes = Some(Vec::new()),
//!             (_, false) => return Err(io::ErrorKind::NotFound.into()),
//!             _ => {}
//!         }
//!         Ok(Box::new(BufferFile(self.0.clone())))
//!     }
//!     fn remove(&self, part: Part) -> io::Result<()> {
//!         if part == Part::Main {
//!             *self.0.lock().expect("not poisoned") = None;
//!         }
//!         Ok(())
//!     }
//!     fn exists(&self, part: Part) -> io::Result<bool> {
//!         Ok(part == Part::Main && self.0.lock().expect("not poisoned").is_some())
//!     }
//!     fn supports(&self, part: Part) -> bool {
//!         part == Part::Main
//!     }
//!     fn lock(&self, _exclusive: bool) -> io::Result<StorageLock> {
//!         Ok(StorageLock::new(())) // one process, one handle
//!     }
//! }
//!
//! impl StorageFile for BufferFile {
//!     fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
//!         let bytes = self.0.lock().expect("not poisoned");
//!         let bytes = bytes.as_deref().unwrap_or_default();
//!         let start = (offset as usize).min(bytes.len());
//!         let n = buf.len().min(bytes.len() - start);
//!         buf[..n].copy_from_slice(&bytes[start..start + n]);
//!         Ok(n)
//!     }
//!     fn write_at(&self, buf: &[u8], offset: u64) -> io::Result<()> {
//!         let mut bytes = self.0.lock().expect("not poisoned");
//!         let bytes = bytes.as_mut().ok_or(io::ErrorKind::NotFound)?;
//!         let end = offset as usize + buf.len();
//!         if bytes.len() < end {
//!             bytes.resize(end, 0);
//!         }
//!         bytes[offset as usize..end].copy_from_slice(buf);
//!         Ok(())
//!     }
//!     fn len(&self) -> io::Result<u64> {
//!         Ok(self.0.lock().expect("not poisoned").as_ref().map_or(0, |b| b.len() as u64))
//!     }
//!     fn set_len(&self, len: u64) -> io::Result<()> {
//!         let mut bytes = self.0.lock().expect("not poisoned");
//!         bytes.as_mut().ok_or(io::ErrorKind::NotFound)?.resize(len as usize, 0);
//!         Ok(())
//!     }
//!     fn sync(&self, _mode: SyncMode) -> io::Result<()> {
//!         Ok(()) // nothing outlives the process
//!     }
//! }
//!
//! let mut c = Container::options().unprotected().create(Buffer::default())?;
//! c.write(|tx| tx.create_object("text/plain").map(drop))?;
//! c.close()?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! What nvlhd relies on (see the trait docs for full details):
//!
//! - [`StorageFile::read_at`] returns fewer bytes than requested only at the
//!   end of the part, and `0` at or past it. Gaps left by a write past the end
//!   read as zeros.
//! - Once [`StorageFile::sync`] returns, every write to that part must survive
//!   a crash. [`StorageFile::order`] (a `sync` by default) keeps earlier writes
//!   ahead of later ones, and [`Storage::sync_layout`] makes created and
//!   removed parts durable. nvlhd never relies on a write that was not
//!   synced, with one exception: on storage without [`Part::Journal`], a crash
//!   during `close` that tears a single aligned 4 KiB write can damage the
//!   index; storage that writes aligned 4 KiB blocks atomically is unaffected.
//! - [`Storage::lock`]`(true)` takes an exclusive writer lock and `lock(false)`
//!   a shared reader lock. Return
//!   [`io::ErrorKind::WouldBlock`](std::io::ErrorKind::WouldBlock) on a
//!   conflict; opens retry for [`lock_timeout`](Options::lock_timeout) before
//!   returning [`Error::Locked`]. Lock across processes if more than one can
//!   open the container.
//! - The I/O error kinds `NotFound`, `AlreadyExists`, `WouldBlock`,
//!   `PermissionDenied` and `ReadOnlyFilesystem` (used by
//!   [`Access::ReadWriteOrReadOnly`]) carry meaning. Any other error fails the
//!   operation.
//! - [`Backup::to`] writes through [`Storage::write_new`]. The default writes
//!   directly to the destination and removes it on error. Override it to write
//!   to a temporary location and move it into place, as [`FileStorage`] and
//!   [`MemoryStorage`] do, so a crash never leaves a partial copy.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
