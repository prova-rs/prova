//! The state wire's time seam: the only place [`crate::state_wire`]'s host reads a clock or waits
//! on one, so its rows advance a [`ManualTime`] instead of sleeping (the house's "inject clocks, not
//! sleeps"). Prova depends on no closed clock crate, so the seam is this small trait.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Milliseconds.
pub type Millis = u64;

/// A source of time for the state wire's host.
pub trait StateTime: std::fmt::Debug + Send + Sync {
    /// Monotonic milliseconds since this source began: what the client machine is handed.
    fn mono_ms(&self) -> Millis;
    /// Wall-clock milliseconds since the Unix epoch: the write-order prefix of an outbox key.
    fn wall_ms(&self) -> Millis;
    /// Wait until [`StateTime::mono_ms`] reaches `mono` (at once when it already has).
    fn wait_until(&self, mono: Millis);
}

/// Time from a handed-in [`prova_clock::Clock`]: its monotonic now since this source began, its wall now, and its
/// sleep to wait (a sleep on the system's clock, a wait the hand wakes on a manual one). The binary hands the clock
/// it made once in `main` (docs/design/clock.md), never one of its own.
#[derive(Debug, Clone)]
pub struct ClockTime {
    clock: prova_clock::Clock,
    start: prova_clock::Mono,
}

impl ClockTime {
    /// Time on `clock`, starting at its now.
    pub fn new(clock: &prova_clock::Clock) -> ClockTime {
        ClockTime { clock: clock.clone(), start: clock.now_mono() }
    }
}

impl StateTime for ClockTime {
    fn mono_ms(&self) -> Millis {
        u64::try_from(self.clock.now_mono().saturating_since(self.start).as_millis()).unwrap_or(u64::MAX)
    }

    fn wall_ms(&self) -> Millis {
        u64::try_from(self.clock.now_wall().unix_millis()).unwrap_or(0)
    }

    fn wait_until(&self, mono: Millis) {
        self.clock.sleep_until(self.start + Duration::from_millis(mono));
    }
}

/// Time that moves only when told to: waiting advances it, so nothing ever sleeps. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct ManualTime {
    mono: Arc<AtomicU64>,
    wall: Arc<AtomicU64>,
}

impl ManualTime {
    /// Manual time at monotonic 0 and wall-clock `wall_ms`.
    pub fn at(wall_ms: Millis) -> ManualTime {
        let t = ManualTime::default();
        t.wall.store(wall_ms, Ordering::SeqCst);
        t
    }

    /// Move both clocks forward by `ms`.
    pub fn advance(&self, ms: Millis) {
        self.mono.fetch_add(ms, Ordering::SeqCst);
        self.wall.fetch_add(ms, Ordering::SeqCst);
    }
}

impl StateTime for ManualTime {
    fn mono_ms(&self) -> Millis {
        self.mono.load(Ordering::SeqCst)
    }

    fn wall_ms(&self) -> Millis {
        self.wall.load(Ordering::SeqCst)
    }

    fn wait_until(&self, mono: Millis) {
        let now = self.mono_ms();
        if mono > now {
            self.advance(mono - now);
        }
    }
}
