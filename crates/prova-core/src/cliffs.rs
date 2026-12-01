//! Skip cliffs: a proof skipped in every run for longer than a window is said by name.
//!
//! A skip reads like a pass in a tally that only counts reds. A compat proof that skips in every gate
//! (its gate never handed it a previous build) has never judged anything, and the day it finally runs
//! it may be red. So a node skipped in EVERY run that observed it, for longer than the window, is a
//! cliff: `<node> never ran since <date> (<runs> runs skipped): <its latest skip reason>`.
//!
//! Sans-IO. [`Streaks`] is the fold of a sequence of [`Observation`]s (one per run, in run order), and
//! [`Streaks::cliffs`] reads it against a `now` the caller hands in; [`cliffs_over`] is the two
//! together, a pure function over a run sequence. The host keeps the fold between runs (the CLI keeps
//! it as one record of the state store), so the history is bounded by the nodes on a streak, never by
//! the number of runs.
//!
//! The rules, each a row in the tests below:
//! - a run that EXECUTED the node (passed, failed, flaky, reused, promised) ends its streak;
//! - a run that skipped it extends the streak and takes its reason as the latest;
//! - a run that never mentions it (a narrower profile, a `-k`) says nothing either way;
//! - a cliff needs at least two skipped runs, a first skip at least `window` before `now`, and a skip
//!   within `window` of `now` (every run in the window skipped it, and there was one);
//! - a streak not seen for [`FORGET_AFTER_MS`] is forgotten (the node was likely deleted).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// The default window: a day of skipping every run (`[cliffs] skipped_after`).
pub const DEFAULT_WINDOW_MS: u64 = 86_400_000;

/// A streak whose last skip is this old is dropped from the fold: 30 days.
pub const FORGET_AFTER_MS: u64 = 30 * 86_400_000;

/// The current [`Streaks::schema`].
pub const STREAKS_SCHEMA: u32 = 1;

/// What one run said about its nodes: when it ran, which it executed, and which it skipped and why.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observation {
    /// The run's start, epoch milliseconds.
    pub at_ms: u64,
    /// Nodes the run executed, whatever their outcome.
    pub ran: BTreeSet<String>,
    /// Nodes the run skipped, each with its skip reason verbatim.
    pub skipped: BTreeMap<String, String>,
}

impl Observation {
    /// A run record as an observation: its time from its run id (`run-<ms>-<pid>`), its executed rows
    /// as ran, its skipped rows as skipped. `None` for a record whose run id names no time.
    pub fn of(record: &crate::ledger::Record) -> Option<Observation> {
        let at_ms = run_id_ms(&record.run_id)?;
        Some(Observation {
            at_ms,
            ran: record.executed.keys().cloned().collect(),
            skipped: record.skipped.iter().map(|s| (s.path.clone(), s.reason.clone())).collect(),
        })
    }
}

/// The start time a run id carries: `run-<ms>-<pid>` → `<ms>`.
pub fn run_id_ms(run_id: &str) -> Option<u64> {
    run_id.strip_prefix("run-")?.split('-').next()?.parse().ok()
}

/// One node's current run of skips.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Streak {
    /// The first skipped run of the streak, epoch ms.
    pub since_ms: u64,
    /// The latest skipped run of the streak, epoch ms.
    pub last_ms: u64,
    /// How many runs skipped it in a row.
    pub runs: u64,
    /// The latest run's skip reason.
    pub reason: String,
}

/// The fold: every node currently on a skip streak. Persisted whole between runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Streaks {
    pub schema: u32,
    #[serde(default)]
    pub nodes: BTreeMap<String, Streak>,
}

impl Default for Streaks {
    fn default() -> Streaks {
        Streaks { schema: STREAKS_SCHEMA, nodes: BTreeMap::new() }
    }
}

/// A node said as a cliff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Cliff {
    pub node: String,
    /// The first skipped run of its streak, epoch ms: it never ran since.
    pub since_ms: u64,
    pub runs: u64,
    pub reason: String,
}

impl Streaks {
    /// Fold one run in. A node the run executed ends its streak even when it also appears skipped.
    pub fn observe(&mut self, run: &Observation) {
        for (node, reason) in &run.skipped {
            let s = self.nodes.entry(node.clone()).or_insert_with(|| Streak {
                since_ms: run.at_ms,
                last_ms: run.at_ms,
                runs: 0,
                reason: String::new(),
            });
            s.since_ms = s.since_ms.min(run.at_ms);
            s.last_ms = s.last_ms.max(run.at_ms);
            s.runs += 1;
            s.reason = reason.clone();
        }
        for node in &run.ran {
            self.nodes.remove(node);
        }
        self.nodes.retain(|_, s| run.at_ms.saturating_sub(s.last_ms) < FORGET_AFTER_MS);
    }

    /// The cliffs as of `now_ms`, for a window of `window_ms`, oldest first.
    pub fn cliffs(&self, now_ms: u64, window_ms: u64) -> Vec<Cliff> {
        let mut out: Vec<Cliff> = self
            .nodes
            .iter()
            .filter(|(_, s)| {
                s.runs >= 2
                    && now_ms.saturating_sub(s.since_ms) >= window_ms
                    && now_ms.saturating_sub(s.last_ms) <= window_ms
            })
            .map(|(node, s)| Cliff { node: node.clone(), since_ms: s.since_ms, runs: s.runs, reason: s.reason.clone() })
            .collect();
        out.sort_by(|a, b| a.since_ms.cmp(&b.since_ms).then_with(|| a.node.cmp(&b.node)));
        out
    }
}

/// The cliffs a run sequence (in run order) shows as of `now_ms`.
pub fn cliffs_over(runs: &[Observation], now_ms: u64, window_ms: u64) -> Vec<Cliff> {
    let mut streaks = Streaks::default();
    for run in runs {
        streaks.observe(run);
    }
    streaks.cliffs(now_ms, window_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3_600_000;
    const DAY: u64 = 24 * H;
    const T0: u64 = 1_796_000_000_000;

    fn skipped(at: u64, node: &str, reason: &str) -> Observation {
        Observation { at_ms: at, skipped: [(node.to_string(), reason.to_string())].into(), ..Default::default() }
    }

    fn ran(at: u64, node: &str) -> Observation {
        Observation { at_ms: at, ran: [node.to_string()].into(), ..Default::default() }
    }

    /// The motivating case: skipped in every gate for longer than the window is said, with the
    /// first skip's date, every run counted, and the LATEST reason.
    #[test]
    fn a_node_skipped_in_every_run_past_the_window_is_a_cliff() {
        let mut runs: Vec<Observation> =
            (0..6).map(|i| skipped(T0 + i * 6 * H, "upgrade › compat", "no previous build")).collect();
        runs.push(skipped(T0 + 36 * H, "upgrade › compat", "HORAI_PREVIOUS unset"));
        let cliffs = cliffs_over(&runs, T0 + 36 * H, DAY);
        assert_eq!(
            cliffs,
            [Cliff { node: "upgrade › compat".into(), since_ms: T0, runs: 7, reason: "HORAI_PREVIOUS unset".into() }]
        );
    }

    /// One run that executed it inside the window ends the streak: whatever it said, it was judged.
    #[test]
    fn a_node_that_ran_once_in_the_window_is_not_a_cliff() {
        let runs = [
            skipped(T0, "n", "r"),
            skipped(T0 + 10 * H, "n", "r"),
            ran(T0 + 20 * H, "n"),
            skipped(T0 + 30 * H, "n", "r"),
        ];
        assert_eq!(cliffs_over(&runs, T0 + 30 * H, DAY), [], "ran at +20h, inside the window");
    }

    /// Skipping for less than the window is not yet a cliff, however many runs skipped it.
    #[test]
    fn a_node_skipped_for_less_than_the_window_is_not_a_cliff() {
        let runs: Vec<Observation> = (0..10).map(|i| skipped(T0 + i * 2 * H, "n", "r")).collect();
        assert_eq!(cliffs_over(&runs, T0 + 18 * H, DAY), []);
        assert_eq!(cliffs_over(&runs, T0 + DAY, DAY).len(), 1, "the same history, a day on, is one");
    }

    /// A brand-new node with one skipped run is not a cliff yet, even long after that run.
    #[test]
    fn a_new_node_with_one_skipped_run_is_not_a_cliff_yet() {
        let runs = [skipped(T0, "new", "r")];
        assert_eq!(cliffs_over(&runs, T0 + DAY, DAY), []);
        assert_eq!(cliffs_over(&runs, T0 + 2 * DAY, DAY), []);
    }

    /// A run that never mentions the node (a narrower profile) neither extends nor ends its streak;
    /// a streak with no skip inside the window is not said (no run in the window skipped it).
    #[test]
    fn silence_neither_extends_nor_ends_and_a_stale_streak_is_not_said() {
        let quiet = Observation { at_ms: T0 + 12 * H, ran: ["other".to_string()].into(), ..Default::default() };
        let runs = [skipped(T0, "n", "r"), quiet, skipped(T0 + 25 * H, "n", "r")];
        assert_eq!(cliffs_over(&runs, T0 + 25 * H, DAY).len(), 1);
        assert_eq!(cliffs_over(&runs, T0 + 25 * H + DAY + 1, DAY), [], "its last skip left the window");
    }

    /// A streak unseen for the forget horizon is dropped from the fold, so it stays bounded.
    #[test]
    fn a_long_unseen_streak_is_forgotten() {
        let mut s = Streaks::default();
        s.observe(&skipped(T0, "gone", "r"));
        s.observe(&skipped(T0 + FORGET_AFTER_MS, "other", "r"));
        assert!(!s.nodes.contains_key("gone"));
        assert!(s.nodes.contains_key("other"));
    }

    #[test]
    fn a_run_id_carries_its_start() {
        assert_eq!(run_id_ms("run-1796141090743-11571"), Some(1_796_141_090_743));
        assert_eq!(run_id_ms(""), None);
        assert_eq!(run_id_ms("run-x-1"), None);
    }
}
