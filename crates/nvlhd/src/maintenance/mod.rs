//! Keeping a container healthy: checks, compaction, repair, statistics
//! and backups, with one progress-and-cancel callback.

pub(crate) mod backup;
pub(crate) mod check;
pub(crate) mod compact;
pub(crate) mod progress;
pub(crate) mod recover;
pub(crate) mod stats;
