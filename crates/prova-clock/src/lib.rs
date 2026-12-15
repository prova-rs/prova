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
mod wait;

pub use time::{Mono, Wall};
pub use wait::Sleep;

use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// A source of time, handed to whatever reads it. Cloning shares the source: a clock and its clones always
/// agree.
#[derive(Clone, Debug)]
pub struct Clock(Arc<Source>);

#[derive(Debug)]
enum Source {
    System,
    /// Its state, and the wake every [`ManualClock::advance`] gives a sleeper ([`Clock::sleep_until`]).
    Manual(Mutex<Moved>, Condvar),
}

/// A manual clock's state: its wall time at the start, and how far it has been moved since.
#[derive(Debug)]
struct Moved {
    wall_origin: Wall,
    by: Duration,
    /// How many threads and tasks sleep on it now ([`Clock::sleep_until`], [`Clock::sleep_until_async`]), so the hand can
    /// wait for one to park.
    sleepers: usize,
    /// How many moves the hand has made, so a sleeper knows whether it has looked at the latest.
    moves: u64,
    /// How many sleepers have yet to look at the latest move ([`ManualClock::settle`]).
    unseen: usize,
    /// The tasks sleeping on it ([`Clock::sleep_until_async`]), each by its own id: woken by every move.
    wakers: Vec<(u64, std::task::Waker)>,
    /// The next id a task's sleep takes.
    next_waiter: u64,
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
            Source::Manual(moved, _) => Mono::from_offset(moved.lock().unwrap_or_else(PoisonError::into_inner).by),
        }
    }

    /// The wall-clock now: what a record is stamped with. Never what a bound is measured on.
    pub fn now_wall(&self) -> Wall {
        match &*self.0 {
            Source::System => Wall::from_system_time(SystemTime::now()),
            Source::Manual(moved, _) => {
                let m = moved.lock().unwrap_or_else(PoisonError::into_inner);
                m.wall_origin.plus(m.by)
            }
        }
    }

    /// Block this thread until the monotonic now reaches `at`, and return the now it woke at (at once when it
    /// already has). On the system's clock, a sleep; on a manual one, a wait the hand wakes: each
    /// [`ManualClock::advance`] wakes every sleeper, and one whose `at` has come returns. So a bounded wait moves
    /// onto the handed-in clock and its test passes the bound by moving the hand, never by sleeping it out.
    pub fn sleep_until(&self, at: Mono) -> Mono {
        match &*self.0 {
            Source::System => loop {
                let now = self.now_mono();
                match at.checked_since(now) {
                    Some(left) if !left.is_zero() => std::thread::sleep(left),
                    _ => return now,
                }
            },
            Source::Manual(moved, woken) => {
                let mut m = moved.lock().unwrap_or_else(PoisonError::into_inner);
                if Mono::from_offset(m.by) < at {
                    m.sleepers += 1;
                    // The hand may be waiting for this sleeper to park ([`ManualClock::wait_for_sleepers`]).
                    woken.notify_all();
                    let mut seen = m.moves;
                    while Mono::from_offset(m.by) < at {
                        m = woken.wait(m).unwrap_or_else(PoisonError::into_inner);
                        if m.moves != seen {
                            // This sleeper has looked at the latest move: the hand may be settling.
                            seen = m.moves;
                            m.unseen = m.unseen.saturating_sub(1);
                            woken.notify_all();
                        }
                    }
                    m.sleepers -= 1;
                }
                Mono::from_offset(m.by)
            }
        }
    }

    /// [`Clock::sleep_until`] `duration` from now.
    pub fn sleep(&self, duration: Duration) -> Mono {
        self.sleep_until(self.now_mono() + duration)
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
        let moved = Moved {
            wall_origin: Wall::from_wire_nanos(i128::from(secs) * 1_000_000_000),
            by: Duration::ZERO,
            sleepers: 0,
            moves: 0,
            unseen: 0,
            wakers: Vec::new(),
            next_waiter: 0,
        };
        ManualClock { clock: Clock(Arc::new(Source::Manual(Mutex::new(moved), Condvar::new()))) }
    }

    /// The clock this hand moves, to hand to the code under test.
    pub fn clock(&self) -> Clock {
        self.clock.clone()
    }

    /// The monotonic now of the clock this hand moves.
    pub fn now(&self) -> Mono {
        self.clock.now_mono()
    }

    /// Block until at least `n` threads sleep on this clock ([`Clock::sleep_until`]), woken as each parks, never by
    /// polling: so a test moves the hand only once the code under test is waiting, and a wait that never began is
    /// never passed by a move that came first.
    pub fn wait_for_sleepers(&self, n: usize) {
        if let Source::Manual(moved, woken) = &*self.clock.0 {
            let mut m = moved.lock().unwrap_or_else(PoisonError::into_inner);
            while m.sleepers < n {
                m = woken.wait(m).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    /// Block until every thread that slept on this clock at its last move has looked at it: each has woken and
    /// either slept again, short of its deadline, or returned. So a test that moves the hand twice knows the code
    /// under test saw the first move before the second, never both at once.
    pub fn settle(&self) {
        if let Source::Manual(moved, woken) = &*self.clock.0 {
            let mut m = moved.lock().unwrap_or_else(PoisonError::into_inner);
            while m.unseen > 0 {
                m = woken.wait(m).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    /// Move the clock forward by `duration`, on both readings at once.
    pub fn advance(&self, duration: Duration) {
        if let Source::Manual(moved, woken) = &*self.clock.0 {
            let mut m = moved.lock().unwrap_or_else(PoisonError::into_inner);
            m.by += duration;
            m.moves += 1;
            m.unseen = m.sleepers;
            woken.notify_all();
            // A task's sleep is woken as a thread's is; its runtime polls it, and the poll looks at the move.
            m.wakers.iter().for_each(|(_, waker)| waker.wake_by_ref());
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
