//! Skip cliffs, kept and said (the machine is [`prova_core::cliffs`]).
//!
//! The fold of every run's skips is kept as one record of the package's state store,
//! [`StateKind::Last`] [`SKIPS_KEY`] (`<var>/last-skips.json`): a run folds itself in as it ends, and
//! the end of the run and `prova owed` read it back. It is bounded by the nodes on a skip streak, not
//! by the number of runs, and it lives where the run records do: under a gate's `PROVA_VAR_DIR` it
//! carries across that host's gates of one repository, and each host keeps its own until the state
//! service shares them (docs/plans/INIT-DISTRIBUTED.md, step 4).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prova_core::cliffs::{Cliff, Observation, Streaks};
use prova_core::{StateKind, StateStore};

use crate::home::Home;
use crate::var;

/// The [`StateKind::Last`] key the fold is kept under.
pub const SKIPS_KEY: &str = "skips";

/// The kept fold; empty when there is none or it does not parse (a torn or foreign record costs the
/// history, never a false cliff).
pub fn load(home: &Home) -> Streaks {
    var::store(home)
        .get(StateKind::Last, SKIPS_KEY)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Streaks>(&bytes).ok())
        .filter(|s| s.schema == prova_core::cliffs::STREAKS_SCHEMA)
        .unwrap_or_default()
}

/// Fold a finished run's record in, and keep the fold. Best effort, as the record itself is.
pub fn observe(home: &Home, record: &prova_core::ledger::Record) {
    let Some(run) = Observation::of(record) else { return };
    if var::dir(home).is_err() {
        return;
    }
    let mut streaks = load(home);
    streaks.observe(&run);
    if let Ok(text) = serde_json::to_vec_pretty(&streaks) {
        let _ = var::store(home).put(StateKind::Last, SKIPS_KEY, &text);
    }
}

/// The cliffs as of `now`, for the window.
pub fn cliffs(home: &Home, now: SystemTime, window: Duration) -> Vec<Cliff> {
    let now_ms = now.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    load(home).cliffs(now_ms, window.as_millis() as u64)
}

/// One cliff, as it is said: `<node> never ran since <date> (<runs> runs skipped): <reason>`.
pub fn line(c: &Cliff) -> String {
    let date = humantime::format_rfc3339_seconds(UNIX_EPOCH + Duration::from_millis(c.since_ms));
    format!("{} never ran since {date} ({} runs skipped): {}", c.node, c.runs, c.reason)
}

/// Print this package's cliffs as of now; a run with no home has none.
pub fn print_for(home: Option<&Home>, window: Duration) {
    if let Some(home) = home {
        print(&cliffs(home, SystemTime::now(), window), window);
    }
}

/// Print the cliffs after the run summary, console only, and nothing when there are none.
pub fn print(cliffs: &[Cliff], window: Duration) {
    if cliffs.is_empty() {
        return;
    }
    println!();
    for c in cliffs {
        println!("  CLIFF  {}", line(c));
    }
    println!();
    let noun = if cliffs.len() == 1 { "proof" } else { "proofs" };
    println!(
        "  {} {noun} skipped in every run for {} or more — a skip is no verdict ([cliffs] skipped_after)",
        cliffs.len(),
        spelled(window)
    );
}

/// A window in the manifest's own duration syntax: `1d`, `12h`, `30m`, `90s`.
fn spelled(window: Duration) -> String {
    let secs = window.as_secs();
    match secs {
        s if s > 0 && s % 86_400 == 0 => format!("{}d", s / 86_400),
        s if s > 0 && s % 3600 == 0 => format!("{}h", s / 3600),
        s if s > 0 && s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}
