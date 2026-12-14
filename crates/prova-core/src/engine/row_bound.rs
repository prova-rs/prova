//! What is left of the running row's wall bound, for a body that must fit a wait inside it (prova.cargo's held
//! conduct). The bound is the engine's ([`super::run`]); a body could only guess at it, and a guess that runs long is
//! ended by the row's own timeout and read as the change's red. And which row is running, so a case it adopts from a
//! deputy is filed under it.

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

tokio::task_local! {
    /// When the row being polled ends, or `None` when nothing bounds it. Scoped to the row's own future, so rows that
    /// run side by side on one thread each read their own.
    static ENDS: Option<Instant>;
    /// The row's file-qualified path.
    static LEAF: String;
}

/// Drive `body` as the row at `leaf`, whose wall bound is `wall`, counted from now.
pub(super) async fn within<F: Future>(wall: Option<Duration>, leaf: String, body: F) -> F::Output {
    LEAF.scope(leaf, ENDS.scope(wall.map(|w| Instant::now() + w), body)).await
}

/// The file-qualified path of the row running, or `None` when none is.
pub(crate) fn leaf() -> Option<String> {
    LEAF.try_with(Clone::clone).ok()
}

/// The variable whoever runs prova hands the moment it will end the run, in whole seconds since the Unix epoch: a moment
/// rather than a length, so a run started inside another reads the same one. It is wall time, the one clock any runner can
/// name: a step of the system clock moves it, so a runner that must end a run exactly keeps its own bound as well.
pub const RUN_ENDS_AT: &str = "PROVA_RUN_ENDS_AT";

/// `prova.time_left()`: the seconds left before the running row is ended, never below zero: its own wall bound (its
/// `timeout`, its group's or the run's), or the runner's ([`RUN_ENDS_AT`]), whichever is sooner. `None` when neither
/// bounds it.
pub(super) fn time_left() -> Option<f64> {
    let row = ENDS.try_with(|ends| *ends).ok().flatten();
    let row = row.map(|ends| ends.saturating_duration_since(Instant::now()).as_secs_f64());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs_f64());
    let run = now.and_then(|now| left_until(std::env::var(RUN_ENDS_AT).ok().as_deref(), now));
    match (row, run) {
        (Some(row), Some(run)) => Some(row.min(run)),
        (one, other) => one.or(other),
    }
}

/// The seconds from `now` to the moment `said`, or `None` when none was said or it can't be read. Pure.
fn left_until(said: Option<&str>, now: f64) -> Option<f64> {
    let ends = said?.trim().parse::<u64>().ok()?;
    Some((ends as f64 - now).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::left_until;

    #[test]
    fn a_runs_end_is_counted_from_now_and_never_below_zero() {
        assert_eq!(left_until(Some("1300"), 1000.0), Some(300.0));
        assert_eq!(left_until(Some(" 900 "), 1000.0), Some(0.0), "already past");
        assert_eq!(left_until(None, 1000.0), None);
        assert_eq!(left_until(Some("soon"), 1000.0), None, "one that can't be read is as if unsaid");
    }
}
