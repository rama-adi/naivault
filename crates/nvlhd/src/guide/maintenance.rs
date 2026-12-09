//! Stats, compaction, integrity checks, repair and backups.
//!
//! [`ReadOps::stats`], [`ReadOps::check`] and [`Container::backup`] work on
//! read-only containers. [`Container::compact`], [`Container::trim`],
//! [`Container::repair`], the key-slot methods and
//! [`Container::mark_complete`] need a writable one, and return
//! [`Error::ReadOnly`] otherwise.
//!
//! # Progress and cancellation
//!
//! Compaction, checks and backups all take
//! `FnMut(&Progress) -> ControlFlow<()>`. Each [`Progress`] reports the current
//! [`Phase`] along with `done` and `total` page counts for the whole operation.
//! `total` is fixed at the start and `done` never decreases or exceeds it, so
//! [`Progress::fraction`] can drive a single progress bar.
//!
//! ```rust
//! use std::ops::ControlFlow;
//! use nvlhd::Progress;
//!
//! fn bar(p: &Progress) -> ControlFlow<()> {
//!     eprint!("\r{:<28} {:>3.0}%", p.phase.to_string(), p.fraction() * 100.0);
//!     ControlFlow::Continue(())
//! }
//! ```
//!
//! Returning `ControlFlow::Break(())` stops the operation:
//!
//! | Operation | Result when stopped | What is kept |
//! | --- | --- | --- |
//! | [`Compact::run`] | [`Error::Cancelled`] | Every batch committed so far |
//! | [`Check::run`] | `Ok` with [`CheckReport::complete`] false | The problems found so far |
//! | [`Backup::to`] | [`Error::Cancelled`] | Nothing: the temporary copy is deleted |
//! | [`Backup::to_writer`] | [`Error::Cancelled`] | The bytes already written |
//!
//! # Stats
//!
//! [`ReadOps::stats`] returns [`ContainerStats`]: the file size, arena pages by
//! use, object and stream counts, and un-checkpointed log bytes. Three methods
//! estimate what maintenance would recover:
//!
//! - [`reclaimable_bytes`](ContainerStats::reclaimable_bytes): what
//!   [`compact`](Container::compact) would free now, computed by simulating its
//!   moves on the current layout;
//! - [`trimmable_bytes`](ContainerStats::trimmable_bytes): what
//!   [`trim`](Container::trim) would free without moving anything;
//! - [`fragmentation`](ContainerStats::fragmentation): the share of the used
//!   arena that is holes.
//!
//! ```rust
//! # use nvlhd::prelude::*;
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! if c.stats()?.reclaimable_bytes() > 64 << 20 {
//!     c.compact().run()?;
//! }
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! # Compact and trim
//!
//! [`Container::compact`] moves streams, small-object segments and index
//! extents toward the front of the file, then truncates the free tail. Each
//! batch commits on its own, so the container stays usable between batches and
//! an interrupted run keeps its progress. A [`budget`](Compact::budget) bounds
//! one run, like SQLite's `incremental_vacuum`; the next run continues.
//!
//! ```rust
//! use std::time::Duration;
//!
//! # use nvlhd::prelude::*;
//! # use std::ops::ControlFlow;
//! # fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! let stats = c.compact().progress(bar).run()?;
//! println!("{} bytes back, {} pages moved", stats.reclaimed_bytes(), stats.pages_moved);
//!
//! let slice = c.compact().budget(Duration::from_millis(50)).run()?;
//! if !slice.completed {
//!     // schedule another slice
//! }
//!
//! let file_size = c.trim()?; // truncate the free tail only
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! A budgeted run starts no new batch once its budget runs out, so it can
//! overrun by one batch: up to 64 streams, about 8 MiB of pages (or one larger
//! stream), one small-object segment, or one index extent.
//!
//! # Check and repair
//!
//! [`ReadOps::check`] runs a check at a [`CheckDepth`];
//! [`ReadOps::check_with`] returns a [`Check`] that takes a progress callback.
//! Neither changes the file, and finding problems is not an error: they are in
//! the [`CheckReport`].
//!
//! ```rust
//! use nvlhd::CheckDepth;
//!
//! # use nvlhd::prelude::*;
//! # use std::ops::ControlFlow;
//! # fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
//! # let dir = tempfile::tempdir()?;
//! # let mut c = Container::options().unprotected().create(dir.path().join("c.nvlhd"))?;
//! // Index integrity and the page layout: every range inside the file, none
//! // overlapping, none leaked.
//! let report = c.check(CheckDepth::Quick)?;
//!
//! // Also reads every stream, checking pages, seal and digest.
//! let report = c.check_with(CheckDepth::Deep).progress(bar).run()?;
//! for problem in &report.problems {
//!     eprintln!("{problem} (repair fixes it: {})", problem.fixed_by_repair());
//! }
//! if report.needs_repair() {
//!     c.repair()?; // rebuild the free lists from what the index uses, and trim
//! }
//! for (object, stream) in report.damaged_streams() {
//!     eprintln!("damaged: {object}/{stream}: restore it from a backup or delete it");
//! }
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`CheckReport::is_clean`] is `true` only when the check finished and found
//! no problems. Call [`Problem::fixed_by_repair`] to see what
//! [`Container::repair`] can fix: leaked pages and free ranges that are empty,
//! misplaced or overlapping. Repair does not fix index corruption, overlapping
//! data ranges or damaged streams; [`CheckReport::damaged_streams`] lists the
//! affected streams.
//!
//! Leaked pages are only checked when every page can be accounted for: on a
//! [`Container`] outside a transaction, or on a read-only container with no
//! writer. A [`Reader`] on a writable container, or a [`Tx`], skips leak
//! detection.
//!
//! # Backups
//!
//! [`Container::backup`] returns a [`Backup`]: a consistent, clean,
//! standalone copy, written while the container stays open.
//!
//! ```rust,no_run
//! # use nvlhd::prelude::*;
//! # use std::ops::ControlFlow;
//! # fn bar(_: &nvlhd::Progress) -> ControlFlow<()> { ControlFlow::Continue(()) }
//! # let c = Container::options().open("photos.nvlhd")?;
//! # let mut upload = Vec::new();
//! // Written beside the destination, synced, then linked into place.
//! let bytes = c.backup().progress(bar).to("photos.backup.nvlhd")?;
//!
//! // Front to back into any io::Write, such as an upload.
//! let bytes = c.backup().to_writer(&mut upload)?;
//! # Ok::<(), nvlhd::Error>(())
//! ```
//!
//! [`Backup::to`] works with any storage, refuses to overwrite an existing
//! file ([`Error::Io`] of kind `AlreadyExists`), and never leaves a
//! partial file behind. If a read-only container still has an un-replayed
//! write-ahead log from a crash, backup returns [`Error::ReadOnly`]; open it
//! writable once to replay the log first.
//!
//! When backing up a container with an embedded write-ahead log,
//! [`Backup::to_writer`] marks the copy unclean so its first writable open
//! reclaims the log's pages ([`Backup::to`] reclaims them automatically). For a
//! rekeyed copy, see [`keys`](super::keys#revocation).

// Brings the crate's items into scope for the intra-doc links above.
#[allow(unused_imports)]
use crate::*;
