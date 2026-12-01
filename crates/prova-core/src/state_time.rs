//! The state wire's time seam: the only place [`crate::state_wire`]'s host reads a clock or waits
//! on one, so its rows advance a [`ManualTime`] instead of sleeping (the house's "inject clocks, not
//! sleeps"). Prova depends on no closed clock crate, so the seam is this small trait.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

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

/// The real clocks: [`Instant`] since construction, [`SystemTime`], and a real sleep to wait.
#[derive(Debug, Clone, Copy)]
pub struct RealTime {
    start: Instant,
}

impl RealTime {
    /// Real time, starting now.
    pub fn new() -> RealTime {
        RealTime { start: Instant::now() }
    }
}

impl Default for RealTime {
    fn default() -> RealTime {
        RealTime::new()
    }
}

impl StateTime for RealTime {
    fn mono_ms(&self) -> Millis {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn wall_ms(&self) -> Millis {
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
    }

    fn wait_until(&self, mono: Millis) {
        let left = mono.saturating_sub(self.mono_ms());
        if left > 0 {
            std::thread::sleep(Duration::from_millis(left));
        }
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
