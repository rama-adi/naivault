//! Read handles and sharing across threads: [`Reader`], [`ReadPool`] and
//! [`Shared`], and the [`Hub`] every handle on one open container shares
//! (commit subscribers, reader snapshots, read pools).
//!
//! Readers use their own SQLite connections against the write-ahead log the
//! writer appends to, so reads never wait on writes.
//!
//! Inside a snapshot ([`Reader::read`]), a reader may still access streams
//! the writer has since deleted or overwritten. Each snapshot registers
//! with [`Hub`] before `BEGIN`, and pages freed while any snapshot is open
//! stay pinned (skipped by the allocator) until every snapshot that could
//! see them has ended. [`Hub`] also pins pages freed by
//! [`Durability::Deferred`](crate::Durability::Deferred) commits until the
//! log is synced.
//!
//! Readers share the writer's log through the VFS's in-memory shared memory
//! ([`crate::index::toc_vfs`]), and [`Reader::try_clone`] opens another
//! connection. A [`ReadPool`] opens up to `n` readers lazily and lends them
//! across threads. [`Shared`] combines a write mutex with a read pool.
//! Because [`Hub`] tracks active pools,
//! [`Container::close`](crate::Container::close) closes idle pooled readers
//! first and only returns [`Error::ReadersOpen`] if a reader is still in
//! use.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

use rusqlite::Connection;

use crate::container::notify::Commit;
use crate::container::read::ReadOps;
use crate::container::{Container, VfsName};
use crate::error::{Error, Result};
use crate::index::query::ReadCache;
use crate::index::toc;
use crate::pages::{Core, PageSpan, PinId};
use crate::storage::StorageLock;

/// Locks a mutex whose data stays consistent even if a holder panicked.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- the hub -------------------------------------------------------------

/// What every handle on one open container shares.
#[derive(Default)]
pub(crate) struct Hub {
    subscribers: Mutex<Vec<Sender<Commit>>>,
    subscriber_count: AtomicUsize,
    snapshots: Mutex<Snapshots>,
    /// Pins on pages freed by commits whose log is not synced yet
    /// ([`Durability::Deferred`](crate::Durability::Deferred)): if a crash
    /// undid such a commit, its pages would be referenced again, so nothing
    /// may reuse them until the log is synced.
    unsynced: Mutex<Vec<PinId>>,
    pools: Mutex<Vec<Weak<PoolInner>>>,
    closed: AtomicBool,
}

/// Open reader snapshots, and the freed pages they hold back.
#[derive(Default)]
struct Snapshots {
    /// Commits so far. A snapshot that began at `n` sees at least the
    /// first `n`.
    commits: u64,
    /// Open snapshots by the commit count they began at.
    active: BTreeMap<u64, usize>,
    /// Pins on pages freed by commit `n`: released once every open
    /// snapshot began at or after `n`.
    held: Vec<(u64, PinId)>,
}

impl Hub {
    // ---- subscribers ----------------------------------------------------

    pub(crate) fn subscribe(&self) -> Receiver<Commit> {
        let (sender, receiver) = mpsc::channel();
        let mut subscribers = lock(&self.subscribers);
        subscribers.push(sender);
        self.subscriber_count
            .store(subscribers.len(), Ordering::Release);
        receiver
    }

    /// Whether a transaction starting now has to track its changes.
    pub(crate) fn has_subscribers(&self) -> bool {
        self.subscriber_count.load(Ordering::Acquire) > 0
    }

    /// Sends `commit` to every subscriber; drops the ones whose receiver
    /// is gone.
    pub(crate) fn publish(&self, commit: &Commit) {
        let mut subscribers = lock(&self.subscribers);
        subscribers.retain(|sender| sender.send(commit.clone()).is_ok());
        self.subscriber_count
            .store(subscribers.len(), Ordering::Release);
    }

    // ---- snapshots and freed pages --------------------------------------

    /// Registers a reader snapshot about to begin; returns its mark for
    /// [`Self::end_snapshot`].
    pub(crate) fn begin_snapshot(&self) -> u64 {
        let mut snapshots = lock(&self.snapshots);
        let at = snapshots.commits;
        *snapshots.active.entry(at).or_default() += 1;
        at
    }

    pub(crate) fn end_snapshot(&self, core: &Core, at: u64) {
        let released = {
            let mut snapshots = lock(&self.snapshots);
            if let Some(count) = snapshots.active.get_mut(&at) {
                *count -= 1;
                if *count == 0 {
                    snapshots.active.remove(&at);
                }
            }
            let oldest = snapshots.active.keys().next().copied();
            let (keep, release): (Vec<_>, Vec<_>) = snapshots
                .held
                .drain(..)
                .partition(|&(commit, _)| oldest.is_some_and(|oldest| oldest < commit));
            snapshots.held = keep;
            release
        };
        for (_, pin) in released {
            core.unpin(pin);
        }
    }

    /// After a commit: the pages it freed stay pinned while a snapshot
    /// that may not see the commit is open.
    pub(crate) fn committed(&self, core: &Core, freed: &[PageSpan]) {
        let mut snapshots = lock(&self.snapshots);
        snapshots.commits += 1;
        if !snapshots.active.is_empty() && !freed.is_empty() {
            let commit = snapshots.commits;
            snapshots.held.push((commit, core.pin(freed)));
        }
    }

    /// After a commit whose log was not synced: its freed pages stay
    /// pinned until [`Self::synced`].
    pub(crate) fn hold_unsynced(&self, core: &Core, freed: &[PageSpan]) {
        if !freed.is_empty() {
            lock(&self.unsynced).push(core.pin(freed));
        }
    }

    /// The log is synced: every earlier commit is durable.
    pub(crate) fn synced(&self, core: &Core) {
        let pins = std::mem::take(&mut *lock(&self.unsynced));
        for pin in pins {
            core.unpin(pin);
        }
    }

    // ---- read pools -----------------------------------------------------

    fn register_pool(&self, pool: &Arc<PoolInner>) {
        let mut pools = lock(&self.pools);
        pools.retain(|weak| weak.strong_count() > 0);
        pools.push(Arc::downgrade(pool));
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// The container is closing: no new readers, and pooled readers not in
    /// use are closed now (each one returned later closes on return).
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let pools = std::mem::take(&mut *lock(&self.pools));
        for pool in pools.iter().filter_map(Weak::upgrade) {
            pool.close(false);
        }
    }
}

// ---- readers -------------------------------------------------------------

/// What opening a reader takes; held by every reader and read pool.
#[derive(Clone)]
pub(crate) struct ReaderFactory {
    pub(crate) core: Arc<Core>,
    pub(crate) hub: Arc<Hub>,
    vfs: Arc<VfsName>,
    /// Keeps the file locked while any reader is open.
    _lock: Arc<StorageLock>,
}

impl ReaderFactory {
    fn open(&self) -> Result<Reader> {
        if self.hub.is_closed() {
            return Err(Error::Closed);
        }
        let conn = self.vfs.connect(false)?;
        toc::configure_reader(&conn)?;
        self.core.active_readers.fetch_add(1, Ordering::AcqRel);
        Ok(Reader {
            conn: Some(conn),
            factory: self.clone(),
            cache: RefCell::new(None),
        })
    }
}

/// A [`Reader`]'s read cache and what it was checked against.
pub(crate) struct ReaderCache {
    /// `Core::links_generation` when it was last checked; `u64::MAX` to
    /// check again on next use.
    pub(crate) checked: u64,
    /// The index's links generation the cache was loaded at.
    pub(crate) generation: i64,
    pub(crate) cache: ReadCache,
}

/// A concurrent, read-only handle on an open container, from
/// [`Container::reader`], [`Reader::try_clone`], or lent by a
/// [`ReadPool`] or [`Shared`]. Reads come from [`ReadOps`].
///
/// It reads through its own connection to the index, so it never waits on
/// the writer and sees each commit as it lands. It is `Send` but not
/// `Sync`: one thread uses it at a time; [`Self::try_clone`] or a
/// [`ReadPool`] gives each thread its own.
///
/// Each read on its own sees the latest commit; several reads that must
/// agree with each other go in one [`Self::read`].
///
/// Close every reader before [`Container::close`], or the container closes
/// as after a crash ([`Error::ReadersOpen`]). Pooled readers are closed
/// for you.
pub struct Reader {
    conn: Option<Connection>,
    pub(crate) factory: ReaderFactory,
    pub(crate) cache: RefCell<Option<ReaderCache>>,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ReadPool>();
    assert_send_sync::<Shared>();
};

impl Reader {
    pub(crate) fn conn(&self) -> &Connection {
        self.conn
            .as_ref()
            .expect("reader connection is open until drop")
    }

    pub(crate) fn core(&self) -> &Arc<Core> {
        &self.factory.core
    }

    /// Runs `body` on one consistent snapshot of the container, taken when
    /// it starts: every read in it sees the same commits, however many land
    /// meanwhile. Called inside another `read`, it just runs `body` in the
    /// outer snapshot.
    ///
    /// ```no_run
    /// # use nvlhd::prelude::*;
    /// # fn f(r: &Reader, id: &ObjectId) -> nvlhd::Result<()> {
    /// let (info, image) = r.read(|r| {
    ///     Ok((r.object(id)?, r.stream(id, "image").read()?))
    /// })?;
    /// # Ok(()) }
    /// ```
    ///
    /// The snapshot is a read transaction on this reader's connection. It
    /// does not block the writer, but keep it short: while it is open the
    /// index log cannot be checkpointed past it, and pages the writer frees
    /// meanwhile are not reused.
    ///
    /// For a body with its own error type, see [`Self::try_read`].
    ///
    /// # Errors
    ///
    /// Whatever `body` returns; an index error starting the snapshot.
    pub fn read<T>(&self, body: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        self.try_read(body)
    }

    /// [`Self::read`] for a body that returns its own error type `E`; nvlhd
    /// errors convert into it.
    ///
    /// # Errors
    ///
    /// As for [`Self::read`], converted into `E`.
    pub fn try_read<T, E: From<Error>>(
        &self,
        body: impl FnOnce(&Self) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let scope = crate::container::read::Source::parts(self).read_scope()?;
        scope.start_now()?;
        body(self)
    }

    /// Another reader on the same container, with its own connection: for
    /// another thread.
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] once the container closed; an index error opening
    /// the connection.
    pub fn try_clone(&self) -> Result<Reader> {
        self.factory.open()
    }

    /// Whether a [`Self::read`] snapshot is open on this reader.
    pub fn in_snapshot(&self) -> bool {
        !self.conn().is_autocommit()
    }
}

impl fmt::Debug for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("storage", &self.factory.core.storage)
            .field("in_snapshot", &self.in_snapshot())
            .finish_non_exhaustive()
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let _ = conn.close();
        }
        self.factory
            .core
            .active_readers
            .fetch_sub(1, Ordering::AcqRel);
    }
}

// ---- read pools ----------------------------------------------------------

pub(crate) struct PoolInner {
    max: usize,
    state: Mutex<PoolState>,
    /// Signalled whenever a reader comes back or a slot frees up.
    returned: Condvar,
}

struct PoolState {
    /// `None` once the container closed.
    factory: Option<ReaderFactory>,
    idle: Vec<Reader>,
    /// Readers that exist, idle or lent out.
    open: usize,
    /// Readers lent out right now.
    out: usize,
}

thread_local! {
    /// Read pools this thread has a reader of right now (by address), so
    /// [`Shared::close`] inside [`Shared::read`] fails instead of waiting
    /// for itself.
    static LENT: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

impl PoolInner {
    fn checkout(&self) -> Result<Reader> {
        let mut state = lock(&self.state);
        loop {
            if state.factory.is_none() {
                return Err(Error::Closed);
            }
            if let Some(reader) = state.idle.pop() {
                state.out += 1;
                return Ok(reader);
            }
            if state.open < self.max {
                let factory = state.factory.clone().expect("checked above");
                state.open += 1;
                state.out += 1;
                drop(state);
                return factory.open().inspect_err(|_| {
                    let mut state = lock(&self.state);
                    state.open -= 1;
                    state.out -= 1;
                    drop(state);
                    self.returned.notify_all();
                });
            }
            state = self
                .returned
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn checkin(&self, reader: Reader) {
        let mut state = lock(&self.state);
        if state.factory.is_some() {
            state.idle.push(reader);
            state.out -= 1;
        } else {
            // Closed meanwhile: close the reader before saying it is back.
            drop(state);
            drop(reader);
            state = lock(&self.state);
            state.open -= 1;
            state.out -= 1;
        }
        drop(state);
        self.returned.notify_all();
    }

    /// No more readers: closes the idle ones, and with `wait`, waits for
    /// the lent ones to come back (and close).
    fn close(&self, wait: bool) {
        let idle = {
            let mut state = lock(&self.state);
            state.factory = None;
            state.open -= state.idle.len();
            std::mem::take(&mut state.idle)
        };
        drop(idle);
        self.returned.notify_all();
        if wait {
            let mut state = lock(&self.state);
            while state.out > 0 {
                state = self
                    .returned
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    fn lent_here(self: &Arc<Self>) -> bool {
        let me = Arc::as_ptr(self) as usize;
        LENT.with(|lent| lent.borrow().contains(&me))
    }
}

/// A pooled reader lent to one `read`; goes back on drop, even on panic.
struct Lent<'a> {
    pool: &'a Arc<PoolInner>,
    reader: Option<Reader>,
}

impl<'a> Lent<'a> {
    fn new(pool: &'a Arc<PoolInner>) -> Result<Self> {
        let reader = pool.checkout()?;
        LENT.with(|lent| lent.borrow_mut().push(Arc::as_ptr(pool) as usize));
        Ok(Self {
            pool,
            reader: Some(reader),
        })
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        let me = Arc::as_ptr(self.pool) as usize;
        LENT.with(|lent| {
            let mut lent = lent.borrow_mut();
            if let Some(at) = lent.iter().position(|&p| p == me) {
                lent.swap_remove(at);
            }
        });
        if let Some(reader) = self.reader.take() {
            self.pool.checkin(reader);
        }
    }
}

/// Readers for any thread, from [`Container::read_pool`]: `Clone`, `Send`
/// and `Sync`, so every request handler or worker can hold one.
///
/// [`Self::read`] lends a reader for one snapshot read, opening one if
/// none is idle and fewer than the maximum exist, otherwise waiting for one
/// to come back. Readers stay open for the next read until the container
/// closes, which closes the idle ones; one still lent out then makes the
/// close return [`Error::ReadersOpen`]. After the close, reads return
/// [`Error::Closed`].
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # fn f(c: &Container) -> nvlhd::Result<()> {
/// let pool = c.read_pool(4);
/// let worker = {
///     let pool = pool.clone();
///     std::thread::spawn(move || pool.read(|r| r.query().count()))
/// };
/// let total = worker.join().unwrap()?;
/// # Ok(()) }
/// ```
#[derive(Clone)]
pub struct ReadPool {
    inner: Arc<PoolInner>,
}

impl ReadPool {
    /// Runs `body` with a pooled reader, on one consistent snapshot (see
    /// [`Reader::read`]).
    ///
    /// # Errors
    ///
    /// Whatever `body` returns; [`Error::Closed`] once the container
    /// closed; an index error opening a reader or starting the snapshot.
    pub fn read<T>(&self, body: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
        self.try_read(body)
    }

    /// [`Self::read`] for a body that returns its own error type `E`.
    ///
    /// # Errors
    ///
    /// As for [`Self::read`], converted into `E`.
    pub fn try_read<T, E: From<Error>>(
        &self,
        body: impl FnOnce(&Reader) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        let lent = Lent::new(&self.inner)?;
        let reader = lent.reader.as_ref().expect("lent until drop");
        reader.try_read(body)
    }

    /// The most readers it opens.
    #[must_use]
    pub fn max_readers(&self) -> usize {
        self.inner.max
    }
}

impl fmt::Debug for ReadPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.inner.state);
        f.debug_struct("ReadPool")
            .field("max_readers", &self.inner.max)
            .field("open", &state.open)
            .field("lent", &state.out)
            .field("closed", &state.factory.is_none())
            .finish()
    }
}

// ---- shared --------------------------------------------------------------

/// An open container for many threads, from [`Container::into_shared`]:
/// `Clone`, `Send` and `Sync`, in place of a hand-made
/// `Arc<Mutex<Container>>`.
///
/// - [`Self::write`] and [`Self::try_write`] take turns on the one
///   container through a mutex.
/// - [`Self::read`] runs on a pooled [`Reader`], so reads never wait on a
///   write in progress (only on a free reader).
/// - [`Self::lock`] hands out the container itself, e.g. for maintenance.
/// - [`Self::subscribe`] receives a [`Commit`] for every write.
/// - [`Self::close`] closes it cleanly for every clone; dropping the last
///   clone closes it too, ignoring errors.
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # fn f(c: Container) -> nvlhd::Result<()> {
/// let shared = c.into_shared();
/// let importer = {
///     let shared = shared.clone();
///     std::thread::spawn(move || {
///         shared.write(|tx| {
///             let id = tx.create_object("text/plain")?;
///             tx.write_stream(&id, "body").bytes(b"hello", Codec::None)?;
///             Ok(id)
///         })
///     })
/// };
/// let count = shared.read(|r| r.query().count())?; // never waits on the import
/// importer.join().unwrap()?;
/// shared.close()?;
/// # Ok(()) }
/// ```
///
/// Don't call [`Self::write`] or [`Self::lock`] again from inside a write
/// or while holding the lock guard on the same thread: the mutex is not
/// reentrant, so that deadlocks.
#[derive(Clone)]
pub struct Shared {
    inner: Arc<SharedInner>,
}

struct SharedInner {
    writer: Mutex<Option<Container>>,
    pool: ReadPool,
    hub: Arc<Hub>,
    path: Option<PathBuf>,
}

impl Drop for SharedInner {
    fn drop(&mut self) {
        // Readers first, so the container closes cleanly. No `read` is in
        // progress: each borrows a `Shared`, and this was the last.
        self.pool.inner.close(false);
        let writer = self
            .writer
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        drop(writer.take());
    }
}

impl Shared {
    /// Runs `body` in one write transaction on the container, after any
    /// write in progress: see [`Container::write`].
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] after [`Self::close`]; otherwise as for
    /// [`Container::write`].
    pub fn write<T>(&self, body: impl FnOnce(&mut crate::Tx<'_>) -> Result<T>) -> Result<T> {
        self.try_write(body)
    }

    /// [`Self::write`] for a body that returns its own error type `E`: see
    /// [`Container::try_write`].
    ///
    /// # Errors
    ///
    /// As for [`Self::write`], converted into `E`.
    pub fn try_write<T, E: From<Error>>(
        &self,
        body: impl FnOnce(&mut crate::Tx<'_>) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        self.lock()?.try_write(body)
    }

    /// Runs `body` with a pooled reader on one consistent snapshot; never
    /// waits on a write. See [`ReadPool::read`].
    ///
    /// # Errors
    ///
    /// As for [`ReadPool::read`].
    pub fn read<T>(&self, body: impl FnOnce(&Reader) -> Result<T>) -> Result<T> {
        self.inner.pool.read(body)
    }

    /// [`Self::read`] for a body that returns its own error type `E`.
    ///
    /// # Errors
    ///
    /// As for [`Self::read`], converted into `E`.
    pub fn try_read<T, E: From<Error>>(
        &self,
        body: impl FnOnce(&Reader) -> std::result::Result<T, E>,
    ) -> std::result::Result<T, E> {
        self.inner.pool.try_read(body)
    }

    /// The container itself, after any write in progress, until the guard
    /// drops: for maintenance ([`Container::compact`], key slots, backups)
    /// or several writes in a row. Reads through [`Self::read`] go on
    /// meanwhile.
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] after [`Self::close`].
    pub fn lock(&self) -> Result<SharedGuard<'_>> {
        // A panic in a write rolled its transaction back as it unwound;
        // the container itself is fine.
        let guard = lock(&self.inner.writer);
        if guard.is_none() {
            return Err(Error::Closed);
        }
        Ok(SharedGuard(guard))
    }

    /// A receiver of every later commit: see [`Container::subscribe`].
    #[must_use]
    pub fn subscribe(&self) -> Receiver<Commit> {
        self.inner.hub.subscribe()
    }

    /// The container file's path, or `None` for a container that does not
    /// live in a file of its own.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.inner.path.as_deref()
    }

    /// Closes the container for every clone: waits for reads in progress
    /// to finish and for any write or [`Self::lock`] guard, then closes it
    /// as [`Container::close`] does. Later calls on any clone return
    /// [`Error::Closed`].
    ///
    /// Calling it inside [`Self::read`] on the same thread would wait for
    /// itself: it returns [`Error::Invalid`] instead.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] as above; [`Error::Closed`] if another clone
    /// closed it first; otherwise as for [`Container::close`].
    pub fn close(self) -> Result<()> {
        if self.inner.pool.inner.lent_here() {
            return Err(Error::Invalid("Shared::close inside Shared::read"));
        }
        self.inner.pool.inner.close(true);
        let container = lock(&self.inner.writer).take();
        match container {
            Some(container) => container.close(),
            None => Err(Error::Closed),
        }
    }
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("path", &self.inner.path)
            .field("readers", &self.inner.pool)
            .finish_non_exhaustive()
    }
}

/// The container of a [`Shared`], borrowed until dropped: from
/// [`Shared::lock`]. Writes through other clones wait meanwhile; reads
/// don't.
pub struct SharedGuard<'a>(MutexGuard<'a, Option<Container>>);

impl Deref for SharedGuard<'_> {
    type Target = Container;

    fn deref(&self) -> &Container {
        self.0.as_ref().expect("checked open when locked")
    }
}

impl DerefMut for SharedGuard<'_> {
    fn deref_mut(&mut self) -> &mut Container {
        self.0.as_mut().expect("checked open when locked")
    }
}

impl fmt::Debug for SharedGuard<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SharedGuard").field(&**self).finish()
    }
}

// ---- on the container ----------------------------------------------------

/// Readers when [`Container::into_shared`] picks how many.
fn default_readers() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 16)
}

impl Container {
    pub(crate) fn reader_factory(&self) -> ReaderFactory {
        ReaderFactory {
            core: self.core.clone(),
            hub: self.hub.clone(),
            vfs: self.vfs.clone(),
            _lock: self.lock.clone(),
        }
    }

    /// A concurrent read-only handle that can move to another thread. See
    /// [`Reader`]; for many threads, see [`Self::read_pool`] and
    /// [`Self::into_shared`].
    ///
    /// # Errors
    ///
    /// An index error opening the reader's connection.
    pub fn reader(&self) -> Result<Reader> {
        self.reader_factory().open()
    }

    /// A pool of at most `max_readers` readers (at least one) for any
    /// thread: see [`ReadPool`]. Readers open as reads need them.
    pub fn read_pool(&self, max_readers: usize) -> ReadPool {
        let inner = Arc::new(PoolInner {
            max: max_readers.max(1),
            state: Mutex::new(PoolState {
                factory: Some(self.reader_factory()),
                idle: Vec::new(),
                open: 0,
                out: 0,
            }),
            returned: Condvar::new(),
        });
        self.hub.register_pool(&inner);
        ReadPool { inner }
    }

    /// The container for many threads, reading through a pool of one
    /// reader per CPU (2 to 16): see [`Shared`].
    pub fn into_shared(self) -> Shared {
        self.into_shared_with(default_readers())
    }

    /// [`Self::into_shared`] with at most `max_readers` pooled readers.
    pub fn into_shared_with(self, max_readers: usize) -> Shared {
        let pool = self.read_pool(max_readers);
        Shared {
            inner: Arc::new(SharedInner {
                hub: self.hub.clone(),
                path: self.path().map(Path::to_path_buf),
                writer: Mutex::new(Some(self)),
                pool,
            }),
        }
    }

    /// A receiver of a [`Commit`] for every later commit that changes
    /// something, sent right after it commits. Receivers queue commits
    /// until read (the channel is unbounded); drop one to unsubscribe.
    /// Without subscribers, transactions track nothing.
    pub fn subscribe(&self) -> Receiver<Commit> {
        self.hub.subscribe()
    }
}

impl fmt::Debug for Container {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Container")
            .field("storage", &self.core.storage)
            .field("writable", &self.core.writable)
            .field("app_id", &self.header().app_id)
            .field("readers", &self.core.active_readers.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}
