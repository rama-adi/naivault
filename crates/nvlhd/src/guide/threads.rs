//! Readers, pools, [`Shared`], snapshots and change notifications.
//!
//! One [`Container`] writes. Any number of readers read at the same time, on
//! other threads, without waiting for it. Pick the handle by how many threads
//! you have:
//!
//! - [`Container::reader`] returns a [`Reader`]: `Send`, read-only, and owning
//!   its handle, with no borrow of the container. It reads through its own
//!   connection, sees every commit as it lands (read cache included) and never
//!   waits on the writer. [`Reader::try_clone`] opens another. Drop every
//!   `Reader` before [`Container::close`].
//! - [`Container::read_pool`] returns a [`ReadPool`] (`Clone + Send + Sync`).
//!   [`ReadPool::read`] lends a reader for one body, opening one when none is
//!   idle and the pool is below its size, and waiting otherwise.
//! - [`Container::into_shared`] returns a [`Shared`] (`Clone + Send + Sync`) for
//!   many threads that read and write, in place of an
//!   `Arc<Mutex<Container>>`.
//!
//! ```rust,no_run
//! # use nvlhd::prelude::*;
//! let shared = Container::options().open("photos.nvlhd")?.into_shared();
//!
//! // Writes take turns through a mutex.
//! let writer = shared.clone();
//! std::thread::spawn(move || {
//!     writer.write(|tx| {
//!         let id = tx.create_object("text/plain")?;
//!         tx.write_stream(&id, "body").bytes(b"hello", Codec::None)?;
//!         Ok(id)
//!     })
//! });
//!
//! // Reads come from a pool and never wait on a write in progress.
//! let count = shared.read(|r| r.query().count())?;
//!
//! // The container itself, for maintenance: writes wait, reads go on.
//! shared.lock()?.compact().run()?;
//!
//! shared.close()?; // waits for reads in progress, then closes cleanly
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`Shared::try_write`] and [`Shared::try_read`] take bodies with your own
//! error type. After [`Shared::close`], every clone returns [`Error::Closed`];
//! dropping the last clone also closes cleanly. The mutex is not reentrant:
//! calling `write` or `lock` from inside a write on the same thread deadlocks.
//!
//! # Snapshots
//!
//! Each read is consistent on its own, but two reads can straddle a commit.
//! [`Reader::read`] runs its body on one snapshot, so every read inside sees the
//! same commits:
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! # let id = c.write(|tx| tx.create_object("image/png"))?;
//! # let reader = c.reader()?;
//! let (total, first_page, image) = reader.read(|r| {
//!     let total = r.query().count()?;
//!     let first_page = r.query().limit(50).fetch()?;
//!     let image = r.stream(&id, "image").read()?;
//!     Ok((total, first_page, image))
//! })?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`ReadPool::read`] and [`Shared::read`] wrap their closures in a snapshot
//! the same way. Multi-statement reads ([`Query::page`], text queries,
//! [`ReadOps::objects`] and whole-stream reads) also take a snapshot
//! automatically, so counts and rows always agree. Nested reads join the outer
//! snapshot.
//!
//! A snapshot never blocks the writer, but keep it short: the write-ahead log
//! cannot checkpoint past an open snapshot, and freed pages are not reused
//! until it ends. That same pinning is what keeps a stream readable inside your
//! snapshot even if the writer deletes it.
//!
//! # Change notifications
//!
//! [`Container::subscribe`] and [`Shared::subscribe`] return a
//! `std::sync::mpsc::Receiver<Commit>`. After each commit that changes
//! something, every receiver gets a [`Commit`]: the objects created, deleted,
//! or with changed streams, metadata or links, and flags for tags,
//! collections, settings and application tables.
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let shared = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?.into_shared();
//! let commits = shared.subscribe();
//! std::thread::spawn(move || {
//!     for commit in commits {
//!         for id in &commit.created { /* add a tile */ }
//!         for id in &commit.deleted { /* remove it */ }
//!         if commit.tags { /* refresh the tag list */ }
//!     }
//! });
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! Rolled-back transactions and savepoints send nothing. Drop the receiver to
//! unsubscribe. With no subscribers, transactions track nothing.
//!
//! # Streams across threads
//!
//! A [`StreamReader`] from [`StreamRef::open`] is `Send + Sync + 'static`. Move
//! it to an HTTP or media worker, or share one in an `Arc` and serve range
//! requests with [`StreamReader::read_at`]. Its pages stay pinned until it
//! drops, so concurrent writes and compaction never overwrite them.
//!
//! Writes through a [`Shared`] take turns, so keep them short: encode with
//! [`Encoded::compress`] before [`Shared::write`], and batch many objects into
//! one transaction rather than committing each.

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
