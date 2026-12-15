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
use serde::Deserialize;

use crate::home::Home;
use crate::var;

/// `[cliffs]` — `skipped_after` is the window (`"1d"` by default, the `[updates]` duration syntax):
/// a proof skipped in every run for longer than it is said at the end of a run and in `prova owed`.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Section {
    pub skipped_after: Option<String>,
}

impl Section {
    /// The window, defaulting to [`prova_core::cliffs::DEFAULT_WINDOW_MS`].
    pub fn skipped_after(&self) -> Result<Duration, String> {
        match &self.skipped_after {
            None => Ok(Duration::from_millis(prova_core::cliffs::DEFAULT_WINDOW_MS)),
            Some(s) => crate::manifest::parse_duration_of("cliffs.skipped_after", s),
        }
    }
}

/// The [`StateKind::Last`] key the fold is kept under.
pub const SKIPS_KEY: &str = "skips";

/// Where the fold is kept, as a person reads it: `<var>/last-skips.json`.
fn record_name(store: &dyn StateStore) -> String {
    format!("{}/last-{SKIPS_KEY}.json", store.location(StateKind::Last))
}

/// Why a kept fold could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Unreadable {
    /// The store failed to read it (an interrupted or refused read): the bytes weren't seen, so nothing
    /// shows they are bad (rule 5). Said, left as it is, and no cliff claimed, never started over (L m/64037).
    Unclear(String),
    /// Its bytes were read and are not a fold (torn, hand-edited): ours to start over.
    Broken(String),
    /// A fold of another schema (a newer Prova's): not ours to read, nor to overwrite.
    Foreign(u32),
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unreadable::Unclear(e) | Unreadable::Broken(e) => f.write_str(e),
            Unreadable::Foreign(n) => {
                write!(f, "it is schema {n}, this prova reads schema {}", prova_core::cliffs::STREAKS_SCHEMA)
            }
        }
    }
}

/// The kept fold: empty when there is none, and an [`Unreadable`] when there is one that cannot be
/// read, never an empty fold standing in for history that happened.
fn read(store: &dyn StateStore) -> Result<Streaks, Unreadable> {
    let Some(bytes) = store.get(StateKind::Last, SKIPS_KEY).map_err(|e| Unreadable::Unclear(e.to_string()))? else {
        return Ok(Streaks::default());
    };
    #[derive(serde::Deserialize)]
    struct Schema {
        schema: u32,
    }
    match serde_json::from_slice::<Schema>(&bytes) {
        Ok(Schema { schema }) if schema != prova_core::cliffs::STREAKS_SCHEMA => {
            return Err(Unreadable::Foreign(schema))
        }
        _ => {}
    }
    serde_json::from_slice::<Streaks>(&bytes).map_err(|e| Unreadable::Broken(e.to_string()))
}

/// The kept fold, or why it could not be read (naming it).
pub fn load(home: &Home) -> Result<Streaks, String> {
    let store = var::store(home);
    read(&store).map_err(|e| format!("{} could not be read: {e}", record_name(&store)))
}

/// Fold a finished run's record in, and keep the fold. Best effort, as the record itself is, but never
/// silent: a fold that cannot be read or kept is said once on stderr, by name, and the answer is why this
/// run's cliffs go unsaid, for [`print_for`]: a cliff said from a fold that isn't the whole history could
/// be the false "never ran since" about a node that ran. `None` when the fold was read and kept.
#[must_use]
pub fn observe(home: &Home, record: &prova_core::ledger::Record) -> Option<String> {
    let run = Observation::of(record)?;
    if var::dir(home).is_err() {
        return None;
    }
    let store = var::store(home);
    let name = record_name(&store);
    let streaks = match read(&store) {
        Ok(s) => s,
        Err(e @ (Unreadable::Foreign(_) | Unreadable::Unclear(_))) => {
            prova_core::errln!(
                "prova: could not read the skip fold {name}: {e}; left as it is, and no cliff is said from it"
            );
            return Some(format!("{name} could not be read: {e}"));
        }
        Err(e @ Unreadable::Broken(_)) => {
            // Torn or hand-edited: the history is lost either way, so the fold starts over from this run
            // (its streaks are then this run's, which can claim no cliff yet).
            prova_core::errln!("prova: could not read the skip fold {name}: {e}; it starts over from this run");
            let unread = format!("{name} could not be read: {e}");
            return keep(&store, &name, Streaks::default(), &run).or(Some(unread));
        }
    };
    keep(&store, &name, streaks, &run)
}

/// Fold `run` into `streaks` and keep them; the why when they couldn't be kept (the kept fold is then stale).
fn keep(store: &dyn StateStore, name: &str, mut streaks: Streaks, run: &Observation) -> Option<String> {
    streaks.observe(run);
    let kept = serde_json::to_vec_pretty(&streaks)
        .map_err(|e| e.to_string())
        .and_then(|text| store.put(StateKind::Last, SKIPS_KEY, &text).map_err(|e| e.to_string()));
    let Err(e) = kept else { return None };
    prova_core::errln!("prova: could not keep the skip fold {name}: {e}; this run's skips and runs are not in it");
    Some(format!("this run could not be kept in {name}: {e}"))
}

/// The cliffs as of `now`, for the window; or why the fold could not be read.
pub fn cliffs(home: &Home, now: SystemTime, window: Duration) -> Result<Vec<Cliff>, String> {
    let now_ms = now.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    Ok(load(home)?.cliffs(now_ms, window.as_millis() as u64))
}

/// The line said in place of cliffs when the fold could not be read or kept.
pub fn unread_line(why: &str) -> String {
    format!("cliffs unread: {why}")
}

/// One cliff, as it is said: `<node> never ran since <date> (<runs> runs skipped): <reason>`.
pub fn line(c: &Cliff) -> String {
    let date = humantime::format_rfc3339_seconds(UNIX_EPOCH + Duration::from_millis(c.since_ms));
    format!("{} never ran since {date} ({} runs skipped): {}", c.node, c.runs, c.reason)
}

/// Print this package's cliffs as of now; a run with no home has none. A fold this run could not read
/// or keep (`unread`, [`observe`]'s answer, handed in by value) says why instead of any cliff ([`observe`]
/// said it on stderr already).
pub fn print_for(home: Option<&Home>, window: Duration, unread: Option<String>) {
    let Some(home) = home else { return };
    match unread.map_or_else(|| cliffs(home, SystemTime::now(), window), Err) {
        Ok(cliffs) => print(&cliffs, window),
        Err(why) => {
            prova_core::outln!();
            prova_core::outln!("  {}", unread_line(&why));
        }
    }
}

/// Print the cliffs after the run summary, console only, and nothing when there are none.
pub fn print(cliffs: &[Cliff], window: Duration) {
    if cliffs.is_empty() {
        return;
    }
    prova_core::outln!();
    for c in cliffs {
        prova_core::outln!("  CLIFF  {}", line(c));
    }
    prova_core::outln!();
    let noun = if cliffs.len() == 1 { "proof" } else { "proofs" };
    prova_core::outln!(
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
