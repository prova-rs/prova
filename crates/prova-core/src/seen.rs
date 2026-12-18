//! Never seen red (docs/design/agent-ergonomics.md#never-seen-red): which leaves have ever failed by their own
//! assertion. A proof that has never been red has never shown it can tell a broken system from a working one, so a
//! run names the leaves it ran that never have, as a note: the exit is unchanged.
//!
//! THE FACT lives in the flake ledger (`var/flakes.jsonl`) as rows of kind [`SEEN_KIND`], beside the flake and
//! classed rows, read by the same reader ([`crate::ledger::FlakeLedger::read`]) and appended by the same one-write
//! append. A row is appended only when a leaf's state changes: first sight, first red, or first green after it.
//! Folding takes the greatest state per test ([`Seen`]'s order), so the fold is the same in any order and concurrent
//! runs' appends lose nothing: red is never undone.
//!
//! FIRST GREEN (docs/design/agent-ergonomics.md#first-green): a red test that passes for the first time since is the
//! moment to ask what broken system would still pass it, once. `green` keeps that it was asked, so a later green or
//! red asks nothing. A reader that predates `green` skips its row and reads the test as red, as it was.
//!
//! WHAT COUNTS AS RED: only a leaf whose own assertion failed (`asserted_red` on its `NodeFinished`): a matcher or
//! `expect_all`, including a promise's body and a body red under its falsifier. A load, setup or runtime error, a
//! hang, an infra cause or a falsifier that raised says nothing about the assertion, so it counts for nothing, and
//! a leaf that only failed that way gets no row.
//!
//! NEW OR ADOPTED: a leaf first seen passing is `new` (and owed a red) only when it is being written now: the
//! ledger already holds seen rows, and the branch adds it: its file changed since the branch left the default
//! branch, committed or not, and its name is new to that file ([`added`]). Every other first sight is `adopted`: a
//! test the default branch holds that a narrowed run had not reached, a sibling of an edited test, the first run in
//! a home or a CI checkout (and that run says how many), a gate (`CI` set), or a home with no repository to tell. A suite that predates the
//! ledger is not a suite of unproven tests. An adopted leaf is not reported; a falsify run that turns it red
//! upgrades it.
//!
//! The ledger is never aged (state_store: "a log is never aged"). A compaction, if one ever comes, keeps the
//! greatest seen row per test, or a red test reads as never seen again and a trimmed ledger adopts from empty.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The record kind of a [`SeenRow`] in the flake ledger.
pub const SEEN_KIND: &str = "seen";

/// What the ledger knows of one leaf, in the order a fold takes the greatest: red is final.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Seen {
    /// Seen, never red by its own assertion: reported until it is.
    New,
    /// Seen first on a fresh ledger and not red then: grandfathered, not reported.
    Adopted,
    /// Failed by its own assertion at least once.
    Red,
    /// Red, then passed: its first green asked what broken system would still pass it. Red too, for every reader.
    Green,
}

/// One change of a leaf's [`Seen`] state, as the flake ledger carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenRow {
    pub schema: u32,
    /// Always [`SEEN_KIND`].
    pub kind: String,
    /// The leaf's record key: its file-qualified path.
    pub test: String,
    pub state: Seen,
    /// RFC 3339, when the run that saw it ended.
    pub at: String,
    /// The run that saw it.
    pub run: String,
}

/// A leaf this run settled, as the seen account reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    /// The leaf's record key.
    pub test: String,
    /// It passed (or, under falsify, inverted to a pass).
    pub passed: bool,
    /// Its own assertion failed.
    pub asserted_red: bool,
    /// The branch adds it ([`added`], in a file the branch changed): it is being written now. Set by the host.
    pub changed: bool,
    /// The file it is declared in (absolute), so the host can tell `changed`.
    pub file: Option<String>,
}

/// What a run adds to the seen account, and what it says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// The rows to append: each a change of state.
    pub rows: Vec<SeenRow>,
    /// The leaves this run ran whose state is still [`Seen::New`], sorted.
    pub never_seen_red: Vec<String>,
    /// On a fresh ledger, how many leaves this run adopted.
    pub adopted_fresh: Option<usize>,
    /// The leaves this run turned from [`Seen::Red`] to [`Seen::Green`]: their first green since red, sorted.
    pub first_green: Vec<String>,
}

/// Fold `seen` rows into `into`: the greatest state per test.
pub fn fold(into: &mut BTreeMap<String, Seen>, row: &SeenRow) {
    let state = into.entry(row.test.clone()).or_insert(row.state);
    *state = (*state).max(row.state);
}

/// The seen account's change for one run: `prior` is the ledger's folded state, `ran` the leaves this run settled.
/// Pure: the host reads the ledger and the clock, and appends the rows.
pub fn plan(prior: &BTreeMap<String, Seen>, ran: &[Ran], schema: u32, run: &str, at: &str) -> Plan {
    plan_judging(prior, ran, false, schema, run, at)
}

/// [`plan`], for a run that may be judging mutants (falsify, plant): there a pass is the mutant's verdict, no test's
/// own, so it turns no red test green; and a test red there was red under a broken system it was handed, which is
/// the first green's answer already, so it goes straight to [`Seen::Green`] and is asked nothing.
pub fn plan_judging(
    prior: &BTreeMap<String, Seen>,
    ran: &[Ran],
    judging_mutants: bool,
    schema: u32,
    run: &str,
    at: &str,
) -> Plan {
    let fresh = prior.is_empty();
    // A leaf that ran twice (a re-run step) is judged once: red if either went red.
    let mut judged: BTreeMap<&str, (bool, bool, bool)> = BTreeMap::new();
    for r in ran {
        let j = judged.entry(r.test.as_str()).or_insert((false, false, false));
        j.0 |= r.passed;
        j.1 |= r.asserted_red;
        j.2 |= r.changed;
    }
    let mut out = Plan::default();
    let mut adopted = 0;
    for (test, (passed, red, changed)) in judged {
        let was = prior.get(test).copied();
        let now = match (was, red) {
            (Some(Seen::Green), _) => Seen::Green,
            (_, true) if judging_mutants => Seen::Green,
            (_, true) => Seen::Red,
            (Some(Seen::Red), false) if passed && !judging_mutants => Seen::Green,
            (Some(state), false) => state,
            // Failed, but not by its own assertion: nothing learnt of it. A fresh ledger adopts it all the same,
            // since it was there before the ledger; a kept one waits until it passes or goes red.
            (None, false) if !passed && !fresh => continue,
            (None, false) if !fresh && changed => Seen::New,
            (None, false) => Seen::Adopted,
        };
        if was != Some(now) {
            adopted += usize::from(now == Seen::Adopted);
            let row = |state| SeenRow {
                schema,
                kind: SEEN_KIND.to_owned(),
                test: test.to_owned(),
                state,
                at: at.to_owned(),
                run: run.to_owned(),
            };
            // A reader from before Green skips a `green` row: a `red` under it keeps the leaf red for that reader.
            if now == Seen::Green && was < Some(Seen::Red) {
                out.rows.push(row(Seen::Red));
            }
            out.rows.push(row(now));
        }
        if now == Seen::New {
            out.never_seen_red.push(test.to_owned());
        }
        if now == Seen::Green && was == Some(Seen::Red) {
            out.first_green.push(test.to_owned());
        }
    }
    if fresh && adopted > 0 {
        out.adopted_fresh = Some(adopted);
    }
    out
}

/// Whether a leaf in a file the branch changed is one the branch adds, and so owed a red: its own name (the key's
/// last ` › ` segment) is a string literal in its file now (`current`) and not in the file the base holds (`base`,
/// `None` when the base has no such file). A sibling the branch only shares a file with is in both, so adopted. A
/// leaf whose name is built at run time is a literal in neither, and the rule can't tell what the branch wrote, so it
/// adopts: a test is never failed on a guess.
pub fn added(test: &str, current: &str, base: Option<&str>) -> bool {
    let name = test.rsplit(" › ").next().unwrap_or(test);
    declares(current, name) && !base.is_some_and(|b| declares(b, name))
}

/// `text` holds `name` as a Lua string literal: in double or single quotes, escaped as Lua would, or long brackets.
fn declares(text: &str, name: &str) -> bool {
    let escaped = |q: char| name.replace('\\', "\\\\").replace(q, &format!("\\{q}"));
    text.contains(&format!("\"{}\"", escaped('"')))
        || text.contains(&format!("'{}'", escaped('\'')))
        || text.contains(&format!("[[{name}]]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(test: &str, passed: bool, asserted_red: bool) -> Ran {
        Ran { test: test.into(), passed, asserted_red, changed: true, file: None }
    }

    fn states(p: &Plan) -> Vec<(String, Seen)> {
        p.rows.iter().map(|r| (r.test.clone(), r.state)).collect()
    }

    #[test]
    fn a_fresh_ledger_adopts_what_was_not_red_and_says_how_many() {
        let p = plan(
            &BTreeMap::new(),
            &[ran("a", true, false), ran("b", false, true), ran("c", false, false)],
            1,
            "r1",
            "t",
        );
        assert_eq!(states(&p), vec![("a".into(), Seen::Adopted), ("b".into(), Seen::Red), ("c".into(), Seen::Adopted)]);
        assert_eq!(p.adopted_fresh, Some(2));
        assert!(p.never_seen_red.is_empty(), "an adopted leaf is not reported");
    }

    #[test]
    fn a_new_leaf_on_a_kept_ledger_is_reported_until_it_goes_red() {
        let mut prior = BTreeMap::from([("old".to_string(), Seen::Adopted)]);
        let p = plan(&prior, &[ran("old", true, false), ran("fresh", true, false)], 1, "r2", "t");
        assert_eq!(states(&p), vec![("fresh".into(), Seen::New)], "only a change is a row");
        assert_eq!(p.never_seen_red, vec!["fresh".to_string()]);
        assert_eq!(p.adopted_fresh, None);
        for row in &p.rows {
            fold(&mut prior, row);
        }
        let p = plan(&prior, &[ran("fresh", true, false)], 1, "r3", "t");
        assert!(p.rows.is_empty(), "a still-new leaf writes nothing");
        assert_eq!(p.never_seen_red, vec!["fresh".to_string()]);
        let p = plan(&prior, &[ran("fresh", false, true)], 1, "r4", "t");
        assert_eq!(states(&p), vec![("fresh".into(), Seen::Red)]);
        assert!(p.never_seen_red.is_empty());
    }

    #[test]
    fn a_committed_test_first_seen_on_a_kept_ledger_is_adopted_not_new() {
        let prior = BTreeMap::from([("old".to_string(), Seen::Adopted)]);
        let committed = Ran { changed: false, ..ran("reached-late", true, false) };
        let p = plan(&prior, &[committed, ran("written-now", true, false)], 1, "r", "t");
        assert_eq!(states(&p), vec![("reached-late".into(), Seen::Adopted), ("written-now".into(), Seen::New)]);
        assert_eq!(p.never_seen_red, vec!["written-now".to_string()]);
        assert_eq!(p.adopted_fresh, None, "only a fresh ledger says how many it adopted");
    }

    #[test]
    fn a_fresh_ledger_adopts_a_test_that_failed_for_another_cause() {
        let p = plan(&BTreeMap::new(), &[ran("host-busy", false, false)], 1, "r", "t");
        assert_eq!(states(&p), vec![("host-busy".into(), Seen::Adopted)]);
    }

    #[test]
    fn a_failure_that_is_not_the_leafs_own_assertion_counts_for_nothing() {
        let prior = BTreeMap::from([("x".to_string(), Seen::New)]);
        let p = plan(&prior, &[ran("x", false, false), ran("y", false, false)], 1, "r", "t");
        assert!(p.rows.is_empty());
        assert_eq!(p.never_seen_red, vec!["x".to_string()]);
    }

    #[test]
    fn red_is_final_in_any_fold_order() {
        let row = |state| SeenRow {
            schema: 1,
            kind: SEEN_KIND.into(),
            test: "t".into(),
            state,
            at: "t".into(),
            run: "r".into(),
        };
        for order in [[Seen::Red, Seen::New, Seen::Adopted], [Seen::New, Seen::Adopted, Seen::Red]] {
            let mut m = BTreeMap::new();
            for s in order {
                fold(&mut m, &row(s));
            }
            assert_eq!(m["t"], Seen::Red);
        }
        let prior = BTreeMap::from([("t".to_string(), Seen::Red)]);
        let p = plan(&prior, &[ran("t", false, true)], 1, "r", "t");
        assert!(p.rows.is_empty() && p.never_seen_red.is_empty(), "a red leaf red again stays red");
    }

    #[test]
    fn a_red_leafs_first_green_is_said_once_and_kept() {
        let mut prior = BTreeMap::from([("t".to_string(), Seen::Red), ("u".to_string(), Seen::Adopted)]);
        let p = plan(&prior, &[ran("t", true, false), ran("u", true, false)], 1, "r", "t");
        assert_eq!(states(&p), vec![("t".into(), Seen::Green)]);
        assert_eq!(p.first_green, vec!["t".to_string()], "an adopted leaf's pass is no first green");
        for row in &p.rows {
            fold(&mut prior, row);
        }
        for again in [ran("t", true, false), ran("t", false, true)] {
            let p = plan(&prior, &[again], 1, "r", "t");
            assert!(p.rows.is_empty() && p.first_green.is_empty(), "said once: neither a green nor a red undoes it");
        }
        let judged =
            plan_judging(&BTreeMap::from([("t".to_string(), Seen::Red)]), &[ran("t", true, false)], true, 1, "r", "t");
        assert!(judged.rows.is_empty() && judged.first_green.is_empty(), "a mutant's verdict is no first green");
        let new = BTreeMap::from([("t".to_string(), Seen::New)]);
        let falsified = plan_judging(&new, &[ran("t", true, true)], true, 1, "r", "t");
        assert_eq!(
            states(&falsified),
            vec![("t".into(), Seen::Red), ("t".into(), Seen::Green)],
            "red under its falsifier: already answered, over a red row for a reader that skips green"
        );
        assert!(falsified.first_green.is_empty(), "and asked nothing");
        let both = plan(&BTreeMap::from([("t".to_string(), Seen::Red)]), &[ran("t", true, true)], 1, "r", "t");
        assert!(both.first_green.is_empty(), "a run that also saw it red is no first green");
    }

    #[test]
    fn a_reader_that_skips_green_still_reads_a_falsify_greened_leaf_as_red() {
        // A prova from before Green skips a `green` row it can't parse and folds the rest: under it must lie a `red`.
        for was in [None, Some(Seen::New), Some(Seen::Adopted)] {
            let prior: BTreeMap<String, Seen> = was.map(|s| ("t".to_string(), s)).into_iter().collect();
            let p = plan_judging(&prior, &[ran("t", true, true), ran("k", true, false)], true, 1, "r", "t");
            let mut older = prior.clone();
            for row in p.rows.iter().filter(|r| r.state != Seen::Green) {
                fold(&mut older, row);
            }
            assert_eq!(older.get("t"), Some(&Seen::Red), "from {was:?}: an older reader folds it red");
            let mut now = prior.clone();
            for row in &p.rows {
                fold(&mut now, row);
            }
            assert_eq!(now.get("t"), Some(&Seen::Green), "from {was:?}: this reader folds it green");
        }
    }

    #[test]
    fn a_leaf_is_added_only_when_its_name_is_new_to_its_file() {
        let base = "describe(\"orders\", function()\n  it(\"creates\", f)\nend)";
        let now = "describe(\"orders\", function()\n  it(\"creates\", f)\n  it('cancels', f)\nend)";
        assert!(added("orders › cancels", now, Some(base)), "a leaf the branch adds");
        assert!(!added("orders › creates", now, Some(base)), "a sibling the base holds");
        assert!(added("orders › creates", now, None), "a file the base doesn't hold: every literal leaf is added");
        assert!(!added("orders › case 1", now, None), "a name built at run time is adopted, never guessed");
        assert!(!added("orders › creates", "it(\"creates more\", f)", None), "a prefix is not its name");
        assert!(added("q › say \"hi\"", "it(\"say \\\"hi\\\"\", f)", None), "escaped as Lua writes it");
        assert!(!added("q › it's", "it(\"it's\", f)", Some("it('it\\'s', g)")), "either quote style");
        assert!(added("long", "test([[long]], f)", None));
    }
}
