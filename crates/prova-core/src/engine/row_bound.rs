//! What is left of the running row's wall bound, for a body that must fit a wait inside it (prova.cargo's held
//! conduct). The bound is the engine's ([`super::run`]); a body could only guess at it, and a guess that runs long is
//! ended by the row's own timeout and read as the change's red.

use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

tokio::task_local! {
    /// When the row being polled ends, or `None` when nothing bounds it. Scoped to the row's own future, so rows that
    /// run side by side on one thread each read their own.
    static ENDS: Option<Instant>;
}

/// Drive `body` as a row whose wall bound is `wall`, counted from now.
pub(super) async fn within<F: Future>(wall: Option<Duration>, body: F) -> F::Output {
    ENDS.scope(wall.map(|w| Instant::now() + w), body).await
}

/// `prova.time_left()`: the seconds left of the running row's wall bound, never below zero, or `None` when nothing
/// bounds it: no `timeout` on the row, its group or the run, or no row running.
pub(super) fn time_left() -> Option<f64> {
    let ends = ENDS.try_with(|ends| *ends).ok().flatten()?;
    Some(ends.saturating_duration_since(Instant::now()).as_secs_f64())
}
