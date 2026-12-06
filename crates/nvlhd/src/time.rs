//! [`Timestamp`]: a point in time, stored as whole Unix seconds, and the
//! [`Clock`] a container reads it from.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, ValueRef};

/// A point in time with one-second precision, as the container stores it:
/// when an object, tag or collection was created, or a stream written.
///
/// It exists so seconds and milliseconds cannot be mixed up; convert at
/// the edges with [`Self::from_unix_secs`] / [`Self::from_unix_millis`] and
/// [`Self::unix_secs`] / [`Self::unix_millis`], or through [`SystemTime`].
///
/// ```
/// use nvlhd::Timestamp;
/// let t = Timestamp::from_unix_millis(1_700_000_000_123);
/// assert_eq!(t.unix_secs(), 1_700_000_000);
/// assert_eq!(t, Timestamp::from_unix_secs(1_700_000_000));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Timestamp(i64);

impl Timestamp {
    /// 1970-01-01T00:00:00Z.
    pub const UNIX_EPOCH: Self = Self(0);

    /// The current time (the epoch if the clock is before it).
    #[must_use]
    pub fn now() -> Self {
        SystemTime::now().into()
    }

    /// Seconds since the Unix epoch.
    #[must_use]
    pub const fn from_unix_secs(secs: i64) -> Self {
        Self(secs)
    }

    /// Truncates to whole seconds, toward the past.
    #[must_use]
    pub const fn from_unix_millis(millis: i64) -> Self {
        Self(millis.div_euclid(1000))
    }

    /// Seconds since the Unix epoch.
    #[must_use]
    pub const fn unix_secs(self) -> i64 {
        self.0
    }

    /// Milliseconds since the Unix epoch, always a whole second.
    #[must_use]
    pub const fn unix_millis(self) -> i64 {
        self.0.saturating_mul(1000)
    }
}

impl From<SystemTime> for Timestamp {
    fn from(time: SystemTime) -> Self {
        match time.duration_since(UNIX_EPOCH) {
            Ok(after) => Self(i64::try_from(after.as_secs()).unwrap_or(i64::MAX)),
            Err(before) => {
                let before = before.duration();
                let secs = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
                // -1.5 s is in second -2.
                Self(-secs - i64::from(before.subsec_nanos() > 0))
            }
        }
    }
}

impl From<Timestamp> for SystemTime {
    fn from(time: Timestamp) -> Self {
        let secs = Duration::from_secs(time.0.unsigned_abs());
        if time.0 >= 0 {
            UNIX_EPOCH + secs
        } else {
            UNIX_EPOCH - secs
        }
    }
}

impl fmt::Display for Timestamp {
    /// Unix seconds.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Where a container gets the time it records when the caller gives none:
/// an object's, tag's or collection's `created_at` and a stream's
/// `written_at`. Set it with [`Options::clock`](crate::Options::clock).
///
/// The default is [`SystemClock`]. Swap it for a [`ManualClock`] in tests,
/// or for a trusted or monotonic time source in an application that has
/// one. Nothing in the file format or the encryption depends on the clock;
/// it only fills in those fields.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current time.
    fn now(&self) -> Timestamp;
}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now(&self) -> Timestamp {
        (**self).now()
    }
}

impl<C: Clock + ?Sized> Clock for &'static C {
    fn now(&self) -> Timestamp {
        (**self).now()
    }
}

/// The operating system's wall clock, [`Timestamp::now`]. The default
/// [`Clock`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

/// A [`Clock`] that says what it is told: for tests, and for replaying
/// writes at their original times. Clones share one time, so keep a clone
/// to move the time of a container it was given to.
///
/// ```
/// use nvlhd::{Clock, ManualClock, Timestamp};
/// let clock = ManualClock::new(Timestamp::from_unix_secs(1_000));
/// let handle = clock.clone();
/// handle.advance(std::time::Duration::from_secs(60));
/// assert_eq!(clock.now(), Timestamp::from_unix_secs(1_060));
/// ```
#[derive(Debug, Clone, Default)]
pub struct ManualClock(Arc<AtomicI64>);

impl ManualClock {
    /// A clock stopped at `at`.
    #[must_use]
    pub fn new(at: Timestamp) -> Self {
        Self(Arc::new(AtomicI64::new(at.0)))
    }

    /// Moves the clock to `at`, which may be in the past.
    pub fn set(&self, at: Timestamp) {
        self.0.store(at.0, Ordering::Relaxed);
    }

    /// Moves the clock forward by whole seconds of `by` (saturating).
    pub fn advance(&self, by: Duration) {
        let secs = i64::try_from(by.as_secs()).unwrap_or(i64::MAX);
        let mut now = self.0.load(Ordering::Relaxed);
        while let Err(seen) = self.0.compare_exchange_weak(
            now,
            now.saturating_add(secs),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            now = seen;
        }
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.load(Ordering::Relaxed))
    }
}

impl ToSql for Timestamp {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.0))
    }
}

impl FromSql for Timestamp {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        i64::column_result(value).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions() {
        assert_eq!(Timestamp::from_unix_millis(-1).unix_secs(), -1);
        assert_eq!(Timestamp::from_unix_millis(1999).unix_secs(), 1);
        let t = Timestamp::from_unix_secs(-5);
        assert_eq!(Timestamp::from(SystemTime::from(t)), t);
        let before = UNIX_EPOCH - Duration::from_millis(1500);
        assert_eq!(Timestamp::from(before).unix_secs(), -2);
    }
}
