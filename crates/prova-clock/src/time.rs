//! The two readings, with no public constructor from a reading of the system: only a [`crate::Clock`]
//! makes a [`Mono`]; a [`Wall`] is made by a clock or read back from the wire.

use std::ops::{Add, Sub};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// An instant on a clock's monotonic timeline, for bounds and elapsed times. Compare it only with
/// instants from the same clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Mono(Duration);

impl Mono {
    pub(crate) fn from_offset(offset: Duration) -> Mono {
        Mono(offset)
    }

    /// How far this is past the clock's own origin.
    pub(crate) fn offset(self) -> Duration {
        self.0
    }

    /// How long after `earlier` this is, or zero if it isn't after it.
    pub fn saturating_since(self, earlier: Mono) -> Duration {
        self.0.saturating_sub(earlier.0)
    }

    /// How long after `earlier` this is, if it is.
    pub fn checked_since(self, earlier: Mono) -> Option<Duration> {
        self.0.checked_sub(earlier.0)
    }

    /// This instant moved back by `duration`, if the clock had started by then.
    pub fn checked_sub(self, duration: Duration) -> Option<Mono> {
        self.0.checked_sub(duration).map(Mono)
    }
}

impl Add<Duration> for Mono {
    type Output = Mono;
    fn add(self, rhs: Duration) -> Mono {
        Mono(self.0 + rhs)
    }
}

impl Sub<Mono> for Mono {
    type Output = Duration;
    /// How long after `rhs` this is, or zero if it isn't after it.
    fn sub(self, rhs: Mono) -> Duration {
        self.saturating_since(rhs)
    }
}

/// A wall-clock instant: nanoseconds since the Unix epoch, negative before it. What a record is stamped
/// with, never what a bound is measured on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Wall(i128);

impl Wall {
    pub(crate) fn from_system_time(t: SystemTime) -> Wall {
        match t.duration_since(UNIX_EPOCH) {
            Ok(after) => Wall(after.as_nanos() as i128),
            Err(before) => Wall(-(before.duration().as_nanos() as i128)),
        }
    }

    /// A wall instant read back from its nanoseconds since the epoch.
    pub fn from_wire_nanos(nanos: i128) -> Wall {
        Wall(nanos)
    }

    /// A wall instant read back from its milliseconds since the epoch.
    pub fn from_wire_millis(millis: i64) -> Wall {
        Wall(i128::from(millis) * 1_000_000)
    }

    /// Nanoseconds since the epoch.
    pub fn unix_nanos(self) -> i128 {
        self.0
    }

    /// Whole milliseconds since the epoch, rounded toward negative infinity.
    pub fn unix_millis(self) -> i64 {
        self.0.div_euclid(1_000_000) as i64
    }

    /// Whole seconds since the epoch, rounded toward negative infinity.
    pub fn unix_secs(self) -> i64 {
        self.0.div_euclid(1_000_000_000) as i64
    }

    /// This instant moved forward by `duration`.
    pub fn plus(self, duration: Duration) -> Wall {
        Wall(self.0 + duration.as_nanos() as i128)
    }

    /// This instant as the standard library's [`SystemTime`].
    pub fn to_system_time(self) -> SystemTime {
        if self.0 >= 0 {
            UNIX_EPOCH + Duration::from_nanos(self.0 as u64)
        } else {
            UNIX_EPOCH - Duration::from_nanos(self.0.unsigned_abs() as u64)
        }
    }
}
