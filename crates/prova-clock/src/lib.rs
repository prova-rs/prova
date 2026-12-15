//! prova's one clock (docs/design/clock.md).
//!
//! Every read of time in prova goes through a [`Clock`] handed in by its caller. The binary makes the
//! system's clock once, in `main`, and hands it down; a test makes a [`ManualClock`] and moves it by hand,
//! so a bound passes when the test says so and never by waiting it out. Both are one type, [`Clock`]: code
//! that takes a clock never knows, and never asks, which one it holds.
//!
//! It answers two readings and nothing more: [`Mono`], the monotonic now that bounds and elapsed times are
//! measured on, and [`Wall`], the wall-clock now a record is stamped with.
//!
//! This crate is the one place in prova that reads the system's time directly.

mod time;

pub use time::{Mono, Wall};

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// A source of time, handed to whatever reads it. Cloning shares the source: a clock and its clones always
/// agree.
#[derive(Clone, Debug)]
pub struct Clock(Arc<Source>);

#[derive(Debug)]
enum Source {
    System,
    Manual(Mutex<Moved>),
}

/// A manual clock's state: its wall time at the start, and how far it has been moved since.
#[derive(Debug)]
struct Moved {
    wall_origin: Wall,
    by: Duration,
}

/// The process's own origin for the system clock's monotonic readings: the first reading made.
fn origin() -> Instant {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    *ORIGIN.get_or_init(Instant::now)
}

impl Clock {
    /// The system's clock. Made once, by the binary's `main`, and handed down from there.
    pub fn system() -> Clock {
        Clock(Arc::new(Source::System))
    }

    /// The monotonic now: what a bound or an elapsed time is measured on.
    pub fn now_mono(&self) -> Mono {
        match &*self.0 {
            Source::System => {
                let origin = origin();
                Mono::from_offset(Instant::now().saturating_duration_since(origin))
            }
            Source::Manual(moved) => Mono::from_offset(moved.lock().unwrap_or_else(PoisonError::into_inner).by),
        }
    }

    /// The wall-clock now: what a record is stamped with. Never what a bound is measured on.
    pub fn now_wall(&self) -> Wall {
        match &*self.0 {
            Source::System => Wall::from_system_time(SystemTime::now()),
            Source::Manual(moved) => {
                let m = moved.lock().unwrap_or_else(PoisonError::into_inner);
                m.wall_origin.plus(m.by)
            }
        }
    }
}

/// The hand that moves a manual [`Clock`]. Only a test holds one; the [`Clock`] it gives out is what the
/// code under test takes, the same type the binary hands down.
#[derive(Debug)]
pub struct ManualClock {
    clock: Clock,
}

impl ManualClock {
    /// A manual clock whose wall time starts at the Unix epoch and which moves only by
    /// [`ManualClock::advance`].
    pub fn new() -> ManualClock {
        ManualClock::starting_at_unix_secs(0)
    }

    /// A manual clock whose wall time starts `secs` seconds after the Unix epoch.
    pub fn starting_at_unix_secs(secs: i64) -> ManualClock {
        let moved = Moved { wall_origin: Wall::from_wire_nanos(i128::from(secs) * 1_000_000_000), by: Duration::ZERO };
        ManualClock { clock: Clock(Arc::new(Source::Manual(Mutex::new(moved)))) }
    }

    /// The clock this hand moves, to hand to the code under test.
    pub fn clock(&self) -> Clock {
        self.clock.clone()
    }

    /// The monotonic now of the clock this hand moves.
    pub fn now(&self) -> Mono {
        self.clock.now_mono()
    }

    /// Move the clock forward by `duration`, on both readings at once.
    pub fn advance(&self, duration: Duration) {
        if let Source::Manual(moved) = &*self.clock.0 {
            moved.lock().unwrap_or_else(PoisonError::into_inner).by += duration;
        }
    }
}

impl Default for ManualClock {
    fn default() -> Self {
        ManualClock::new()
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
