//! [`Progress`]: how far a long maintenance operation is, for the one
//! progress-and-cancel callback that compaction, checks and backups take.

use std::fmt;
use std::ops::ControlFlow;
use std::time::Instant;

use crate::error::{Error, Result};

/// What a long operation is doing, in [`Progress::phase`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Phase {
    /// Compaction: sliding extent-placed streams toward the front.
    MovingStreams,
    /// Compaction: moving whole small-object segments toward the front.
    MovingSegments,
    /// Compaction: moving index extents toward the front.
    MovingIndex,
    /// Compaction: handing free space at the end of the file back to the OS.
    Trimming,
    /// Check: SQLite's integrity and foreign key checks of the index.
    CheckingIndex,
    /// Check: every page range inside the file, none overlapping, none
    /// leaked.
    CheckingLayout,
    /// Deep check: reading and authenticating every stream.
    ReadingStreams,
    /// Backup: copying (or re-encrypting) pages.
    Copying,
    /// Backup: fixing up the copy's index, syncing and moving it into place.
    Finishing,
}

impl fmt::Display for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MovingStreams => "moving streams",
            Self::MovingSegments => "moving small-object segments",
            Self::MovingIndex => "moving the index",
            Self::Trimming => "trimming",
            Self::CheckingIndex => "checking the index",
            Self::CheckingLayout => "checking the page layout",
            Self::ReadingStreams => "reading streams",
            Self::Copying => "copying",
            Self::Finishing => "finishing",
        })
    }
}

/// How far a long operation is: passed to the callback of
/// [`Compact::progress`](crate::Compact::progress),
/// [`Check::progress`](crate::Check::progress) and
/// [`Backup::progress`](crate::Backup::progress).
///
/// `done` and `total` count the whole operation's work in pages, across
/// all its phases, so one progress bar covers it: `done` never goes down
/// and never passes `total`, and `total` is fixed when the operation
/// starts.
///
/// The callback returns [`ControlFlow::Continue`] to go on or
/// [`ControlFlow::Break`] to stop. Stopping keeps what was already done:
/// see each operation for what that means.
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # use std::ops::ControlFlow;
/// # fn main() -> nvlhd::Result<()> {
/// # let mut c = Container::options().open("photos.nvlhd")?;
/// c.compact()
///     .progress(|p| {
///         eprint!("\r{}: {:>3.0}%", p.phase, p.fraction() * 100.0);
///         ControlFlow::Continue(())
///     })
///     .run()?;
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Progress {
    /// What the operation is doing now.
    pub phase: Phase,
    /// Pages of work done so far, across every phase.
    pub done: u64,
    /// Pages of work the whole operation has, fixed when it starts.
    pub total: u64,
}

impl Progress {
    /// `done / total`, in `0.0..=1.0`; `1.0` when there is no work at all.
    #[must_use]
    pub fn fraction(&self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            (self.done.min(self.total) as f64 / self.total as f64).clamp(0.0, 1.0)
        }
    }
}

/// A progress callback, as the builders keep it.
pub(crate) type ProgressFn<'a> = Box<dyn FnMut(&Progress) -> ControlFlow<()> + 'a>;

/// Tracks an operation's progress and asks its callback whether to go on.
pub(crate) struct Reporter<'a> {
    callback: Option<ProgressFn<'a>>,
    phase: Phase,
    done: u64,
    total: u64,
    deadline: Option<Instant>,
}

impl<'a> Reporter<'a> {
    pub(crate) fn new(callback: Option<ProgressFn<'a>>, phase: Phase, total: u64) -> Self {
        Self {
            callback,
            phase,
            done: 0,
            total,
            deadline: None,
        }
    }

    pub(crate) fn with_deadline(mut self, deadline: Option<Instant>) -> Self {
        self.deadline = deadline;
        self
    }

    /// Moves on to `phase` (reported with the next [`Self::advance`]).
    pub(crate) fn phase(&mut self, phase: Phase) {
        self.phase = phase;
    }

    /// Counts `pages` more pages done and asks the callback whether to go
    /// on: [`Error::Cancelled`] if it says stop.
    pub(crate) fn advance(&mut self, pages: u64) -> Result<()> {
        self.done = self.done.saturating_add(pages).min(self.total);
        let Some(callback) = self.callback.as_mut() else {
            return Ok(());
        };
        let progress = Progress {
            phase: self.phase,
            done: self.done,
            total: self.total,
        };
        match callback(&progress) {
            ControlFlow::Continue(()) => Ok(()),
            ControlFlow::Break(()) => Err(Error::Cancelled),
        }
    }

    /// Reports the end of the work: `done` reaches `total`.
    pub(crate) fn finish(&mut self) -> Result<()> {
        let left = self.total - self.done;
        self.advance(left)
    }

    /// Whether the time budget, if any, is used up.
    pub(crate) fn out_of_time(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }
}

/// How builders show a callback in their `Debug` output.
pub(crate) fn debug_callback(callback: &Option<ProgressFn<'_>>) -> &'static str {
    if callback.is_some() {
        "Some(..)"
    } else {
        "None"
    }
}
