//! Judging a planted run from its record, and the line the plant leaves.
//!
//! The engine already inverted every leaf (red under the plant is `passed`, green is a `vacuous`
//! failure, a hang is a `VACUOUS-HANG` failure that was never inverted), so a run is red exactly when
//! every row it executed reads `passed`. A deputed conduct (`cargo.verify`) runs its whole module, so
//! `--case` names the adopted junit cases the plant must turn red, judged one by one from the record's
//! deputed account: a named case that FAILED under the plant is red, one that passed is vacuous.

use crate::record::{Executed, Record};

/// What one planted run proved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Every row (and every named case) went red under the plant.
    Red,
    /// Something survived the plant: the rows (or cases) named.
    Vacuous,
    /// Something never answered under the plant: no verdict to invert.
    Hang,
    /// A conduct that adopted cases on the clean tree adopted none: nothing was judged.
    NoBuild,
}

impl Kind {
    /// The word a job's record and the MCP face say it with.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Kind::Red => "red",
            Kind::Vacuous => "vacuous",
            Kind::Hang => "vacuous-hang",
            Kind::NoBuild => "no-build",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunVerdict {
    pub run_id: String,
    pub kind: Kind,
    /// The rows and cases that were not red, each with why.
    pub not_red: Vec<String>,
    pub hung: Vec<String>,
    /// The conducts that adopted no case, by the suites they adopt on the clean tree.
    pub unbuilt: Vec<String>,
}

/// Whether `path` is in `record`'s run only because a selected row depends on it: not under judgement.
fn dependency(record: &Record, path: &str) -> bool {
    record.dependencies.iter().any(|d| d == path)
}

/// Why the clean tree's run `clean` cannot be planted on: every selected row (and every case a `--case`
/// names) that is not green there, by name. A row red before the plant proves nothing by being red under it.
/// A row pulled in only as a dependency is not judged, so it is not asked to be green: if it is not, the rows
/// it gates skip, and those are named.
pub(crate) fn not_green(clean: &Record, cases: &[String]) -> Vec<String> {
    let mut out: Vec<String> = clean
        .executed
        .iter()
        .filter(|(path, e)| **e != Executed::Passed && !dependency(clean, path))
        .map(|(path, e)| format!("{path} is {}", format!("{e:?}").to_lowercase()))
        .collect();
    out.extend(
        clean
            .skipped
            .iter()
            .filter(|s| !dependency(clean, &s.path))
            .map(|s| format!("{} is skipped ({})", s.path, s.reason)),
    );
    if clean.executed.is_empty() && out.is_empty() {
        out.push("the selection runs no row".into());
    }
    out.extend(cases.iter().flat_map(|c| cases_not(clean, c, &["passed"], "on the clean tree")));
    out
}

/// The conducts `clean` adopted cases from and `record` did not: nextest wrote no account, so its module
/// was never judged, and its row's red is the build's. Matched by the account's file, or by any of its
/// suites (a conduct whose account is a fresh temp file each run).
fn unbuilt(record: &Record, clean: &Record) -> Vec<String> {
    let mut accounts: std::collections::BTreeMap<&str, std::collections::BTreeSet<&str>> = Default::default();
    for d in clean.deputed.iter().filter(|d| d.verifier == "junit") {
        accounts.entry(&d.file).or_default().insert(&d.suite);
    }
    accounts
        .into_iter()
        .filter(|(file, suites)| !record.deputed.iter().any(|d| d.file == *file || suites.contains(d.suite.as_str())))
        .map(|(_, suites)| format!("{} adopted no case", suites.into_iter().collect::<Vec<_>>().join(", ")))
        .collect()
}

/// The rows that ran on the clean tree and not under the plant, each with why (a skip's reason): a row the
/// plant made skip was never judged, so the others' red is no proof of it.
fn vanished(record: &Record, clean: &Record) -> Vec<String> {
    let why = |path: &str| record.skipped.iter().find(|s| s.path == path).map(|s| format!(" (skipped: {})", s.reason));
    clean
        .executed
        .keys()
        .filter(|path| !record.executed.contains_key(*path) && !dependency(clean, path))
        .map(|path| format!("{path} did not run under the plant{}", why(path).unwrap_or_default()))
        .collect()
}

/// Judge one planted run's record, beside the clean tree's, against the `--case` patterns.
pub(crate) fn judge(record: &Record, clean: &Record, cases: &[String]) -> RunVerdict {
    let mut not_red = Vec::new();
    let mut hung = Vec::new();
    for (path, executed) in &record.executed {
        let message = record.failures.get(path).map(|f| f.message.as_str()).unwrap_or_default();
        if dependency(record, path) {
            // Not judged: it ran uninverted for its dependents. Failing, it left them unjudged, which is said here
            // by name beside them, never read as a survival.
            if *executed != Executed::Passed {
                not_red.push(format!("{path}, a dependency, failed under the plant"));
            }
            continue;
        }
        match executed {
            Executed::Passed => {}
            Executed::Failed if infra(record, path) => {
                let line = message.lines().next().unwrap_or_default();
                not_red.push(format!("{path} could not be judged under the plant ({line})"));
            }
            Executed::Failed if message.contains("VACUOUS-HANG") => hung.push(path.clone()),
            Executed::Failed => not_red.push(format!("{path} survived the plant")),
            other => not_red.push(format!("{path} is {other:?}, not red")),
        }
    }
    if record.executed.keys().all(|path| dependency(record, path)) {
        not_red.push("no row ran under the plant".into());
    }
    not_red.extend(vanished(record, clean));
    not_red.extend(cases.iter().flat_map(|c| cases_not(record, c, &["failed", "error"], "under the plant")));
    // A case its deputy could not execute (nextest's `execution failure`) judged nothing either way.
    let never_ran = record.deputed.iter().filter(|d| d.outcome == "infra");
    not_red.extend(never_ran.map(|d| format!("case {}#{} never ran under the plant", d.suite, d.name)));
    let unbuilt = unbuilt(record, clean);
    let kind = if !unbuilt.is_empty() {
        Kind::NoBuild
    } else if !hung.is_empty() {
        Kind::Hang
    } else if not_red.is_empty() {
        Kind::Red
    } else {
        Kind::Vacuous
    };
    RunVerdict { run_id: record.run_id.clone(), kind, not_red, hung, unbuilt }
}

/// Whether `path` failed for a cause in the environment (`prova.infra`): never its assertion, so never a red.
pub(super) fn infra(record: &Record, path: &str) -> bool {
    record.failures.get(path).is_some_and(|f| f.cause.as_deref() == Some(prova_core::ledger::CAUSE_INFRA))
}

/// The accounts that held cases on the clean tree and, read again in the planted run, held none: their
/// conduct's build broke, so whatever read them judged nothing, adopting or not.
pub(super) fn emptied(clean: &Accounts, planted: &Accounts) -> Vec<String> {
    let gone = clean.iter().filter(|(at, cases)| **cases > 0 && planted.get(*at) == Some(&0));
    gone.map(|(at, _)| format!("the account {at} held no case")).collect()
}

/// How many cases each account a run loaded held.
pub(super) type Accounts = std::collections::BTreeMap<String, usize>;

impl RunVerdict {
    /// This verdict, of a run whose `accounts` were empty: nothing that read them was judged.
    pub(super) fn without(mut self, accounts: Vec<String>) -> RunVerdict {
        if !accounts.is_empty() {
            self.kind = Kind::NoBuild;
            self.unbuilt.extend(accounts);
        }
        self
    }
}

/// The adopted cases `pattern` names whose outcome is none of `want`ed, each said; a pattern matching
/// no case is itself one.
fn cases_not(record: &Record, pattern: &str, wanted: &[&str], when: &str) -> Vec<String> {
    let want = pattern.to_lowercase();
    let matched: Vec<_> =
        record.deputed.iter().filter(|d| format!("{}#{}", d.suite, d.name).to_lowercase().contains(&want)).collect();
    if matched.is_empty() {
        return vec![format!("--case {pattern:?} matched no adopted case {when}")];
    }
    matched
        .into_iter()
        .filter(|d| !wanted.contains(&d.outcome.as_str()))
        .map(|d| format!("case {}#{} {} {when}", d.suite, d.name, d.outcome))
        .collect()
}

/// The command's last line: what the plant left, run by run.
pub(crate) fn last_line(id: &str, verdicts: &[RunVerdict], restored: &Result<(), String>, journal: &str) -> String {
    let red: Vec<&str> = verdicts.iter().filter(|v| v.kind == Kind::Red).map(|v| v.run_id.as_str()).collect();
    let mut line = format!("plant {id}: red on {} of {} run{}", red.len(), verdicts.len(), plural(verdicts.len()));
    if !red.is_empty() {
        line.push_str(&format!(" ({})", red.join(", ")));
    }
    for v in verdicts.iter().filter(|v| v.kind != Kind::Red) {
        let (word, rows) = match v.kind {
            Kind::Hang => ("VACUOUS-HANG", v.hung.join(", ")),
            Kind::NoBuild => ("the plant does not build", v.unbuilt.join("; ")),
            _ => ("VACUOUS", v.not_red.join("; ")),
        };
        line.push_str(&format!("; {word} on {} ({rows})", v.run_id));
    }
    match restored {
        Ok(()) => line.push_str("; tree restored"),
        Err(why) => line.push_str(&format!("; tree NOT restored: {why} (journal kept at {journal})")),
    }
    line
}

fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::record::DeputedRow;

    /// A row, what became of it, and its failure's words.
    pub(crate) type Row<'a> = (&'a str, Executed, Option<&'a str>);
    /// The suite every case below is adopted under.
    pub(crate) const SUITE: &str = "prova-core::lib";

    pub(crate) fn record(run_id: &str, rows: &[Row], deputed: &[(&str, &str)]) -> Record {
        let mut r: Record = serde_json::from_value(serde_json::json!({
            "schema": 5, "version": "t", "binary": "b", "run_id": run_id, "selection": [], "duration_ms": 0,
            "summary": { "passed": 0, "failed": 0, "skipped": 0 }, "executed": {}, "skipped": [], "deselected": [],
        }))
        .unwrap();
        for (path, ex, msg) in rows {
            r.executed.insert(path.to_string(), *ex);
            if let Some(m) = msg {
                r.failures
                    .insert(path.to_string(), serde_json::from_value(serde_json::json!({ "message": m })).unwrap());
            }
        }
        r.deputed = deputed
            .iter()
            .map(|(name, outcome)| DeputedRow {
                verifier: "junit".into(),
                suite: SUITE.into(),
                name: name.to_string(),
                outcome: outcome.to_string(),
                message: None,
                time_ms: None,
                file: "j.xml".into(),
                reused_from: None,
                flaky_from: None,
                output: None,
            })
            .collect();
        r
    }

    /// A clean run that adopted nothing: the runs below are judged on their own rows.
    fn clean() -> Record {
        record("run-0-1", &[], &[])
    }

    #[test]
    fn a_conduct_that_adopted_cases_clean_and_none_planted_does_not_build() {
        let clean = record("run-0-1", &[("ut", Executed::Passed, None)], &[("tests::parses", "passed")]);
        let empty = record("run-1-1", &[("ut", Executed::Passed, None)], &[]);
        for cases in [&[][..], &["parses".to_string()][..]] {
            let v = judge(&empty, &clean, cases);
            assert_eq!(
                (v.kind, v.unbuilt.as_slice()),
                (Kind::NoBuild, &["prova-core::lib adopted no case".into()][..])
            );
        }
        let built = record("run-2-1", &[("ut", Executed::Passed, None)], &[("tests::parses", "failed")]);
        assert_eq!(judge(&built, &clean, &[]).kind, Kind::Red);
        let never = record("run-3-1", &[("ut", Executed::Passed, None)], &[("tests::parses", "infra")]);
        assert_eq!(judge(&never, &clean, &[]).kind, Kind::Vacuous, "a case that never ran judged nothing");
    }

    #[test]
    fn a_row_or_case_that_is_not_green_on_the_clean_tree_is_named() {
        let mut r = record(
            "run-0-1",
            &[("a", Executed::Passed, None), ("b", Executed::Failed, None), ("c", Executed::Promised, None)],
            &[("tests::parses", "passed"), ("tests::other", "skipped")],
        );
        r.skipped.push(crate::record::Skipped { path: "d".into(), reason: "no docker".into() });
        assert_eq!(not_green(&r, &["parses".into()]), vec!["b is failed", "c is promised", "d is skipped (no docker)"]);
        assert_eq!(not_green(&r, &["other".into(), "absent".into()]).len(), 5, "a case not green, and one not there");
        assert_eq!(not_green(&clean(), &[]), vec!["the selection runs no row"]);
    }

    #[test]
    fn a_run_is_red_only_when_every_row_went_red() {
        let red = record("run-1-1", &[("a", Executed::Passed, None), ("b", Executed::Passed, None)], &[]);
        assert_eq!(judge(&red, &clean(), &[]).kind, Kind::Red);
        let vacuous =
            record("run-2-1", &[("a", Executed::Passed, None), ("b", Executed::Failed, Some("vacuous — …"))], &[]);
        let v = judge(&vacuous, &clean(), &[]);
        assert_eq!(v.kind, Kind::Vacuous);
        assert_eq!(v.not_red, vec!["b survived the plant".to_string()]);
        assert_eq!(judge(&record("run-3-1", &[], &[]), &clean(), &[]).kind, Kind::Vacuous, "nothing ran is no proof");
    }

    /// E m/55684: a row green on the clean tree that skips under the plant was never judged, so the other
    /// rows' red is no proof of it; it is named, with its skip's reason.
    #[test]
    fn a_row_that_vanished_under_the_plant_is_named_never_red() {
        let clean = record("run-0-1", &[("a", Executed::Passed, None), ("b", Executed::Passed, None)], &[]);
        let mut planted = record("run-1-1", &[("a", Executed::Passed, None)], &[]);
        planted.skipped.push(crate::record::Skipped { path: "b".into(), reason: "needs x".into() });
        let v = judge(&planted, &clean, &[]);
        assert_eq!(v.kind, Kind::Vacuous);
        assert_eq!(v.not_red, vec!["b did not run under the plant (skipped: needs x)".to_string()]);
        let gone = record("run-2-1", &[("a", Executed::Passed, None)], &[]);
        assert_eq!(judge(&gone, &clean, &[]).not_red, vec!["b did not run under the plant".to_string()]);
    }

    #[test]
    fn a_hang_is_its_own_verdict_never_red() {
        let hung = record("run-1-1", &[("a", Executed::Failed, Some("VACUOUS-HANG — the body did not FAIL"))], &[]);
        let v = judge(&hung, &clean(), &[]);
        assert_eq!(v.kind, Kind::Hang);
        assert_eq!(v.hung, vec!["a".to_string()]);
    }

    #[test]
    fn a_named_case_is_judged_one_by_one_from_the_deputed_account() {
        let r = record(
            "run-1-1",
            &[("ut", Executed::Passed, None)],
            &[("tests::parses", "failed"), ("tests::other", "passed")],
        );
        assert_eq!(judge(&r, &clean(), &["parses".into()]).kind, Kind::Red, "the named case failed under the plant");
        let v = judge(&r, &clean(), &["other".into()]);
        assert_eq!(v.kind, Kind::Vacuous);
        assert!(v.not_red[0].contains("tests::other passed"), "{:?}", v.not_red);
        let v = judge(&r, &clean(), &["absent".into()]);
        assert!(v.not_red[0].contains("matched no adopted case"), "{:?}", v.not_red);
    }

    #[test]
    fn the_last_line_says_what_the_plant_left() {
        let red = |id: &str| RunVerdict {
            run_id: id.into(),
            kind: Kind::Red,
            not_red: vec![],
            hung: vec![],
            unbuilt: vec![],
        };
        let line = last_line("plant-1-2", &[red("run-a"), red("run-b"), red("run-c")], &Ok(()), "j");
        assert_eq!(line, "plant plant-1-2: red on 3 of 3 runs (run-a, run-b, run-c); tree restored");
        let hang = RunVerdict {
            run_id: "run-d".into(),
            kind: Kind::Hang,
            not_red: vec![],
            hung: vec!["x".into()],
            unbuilt: vec![],
        };
        let line = last_line("p", &[red("run-a"), hang], &Err("a.txt changed".into()), "/t/.prova/plant/p.json");
        assert_eq!(
            line,
            "plant p: red on 1 of 2 runs (run-a); VACUOUS-HANG on run-d (x); tree NOT restored: a.txt changed (journal kept at /t/.prova/plant/p.json)"
        );
    }

    /// prova-rs/prova#9: a row pulled in only as a dependency is not judged. Passing, it says nothing; failing, it is
    /// named as the dependency that left its dependents unjudged, never as a survival; and green-first does not ask it.
    #[test]
    fn a_dependency_is_not_judged_and_its_failure_is_said_as_such() {
        let with_dep = |mut r: Record| {
            r.dependencies = vec!["setup".into()];
            r
        };
        let clean = with_dep(record("run-0-1", &[("setup", Executed::Passed, None), ("b", Executed::Passed, None)], &[]));
        let red = with_dep(record("run-a", &[("setup", Executed::Passed, None), ("b", Executed::Passed, None)], &[]));
        assert_eq!(judge(&red, &clean, &[]).kind, Kind::Red, "a passing dependency is no survival");

        let broke = with_dep(record("run-b", &[("setup", Executed::Failed, Some("expected 1"))], &[]));
        let v = judge(&broke, &clean, &[]);
        assert_eq!(v.kind, Kind::Vacuous);
        assert!(v.not_red.contains(&"setup, a dependency, failed under the plant".to_string()), "{:?}", v.not_red);
        assert!(v.not_red.contains(&"no row ran under the plant".to_string()), "{:?}", v.not_red);
        assert!(!v.not_red.iter().any(|l| l.contains("setup survived") || l.contains("setup did not run")), "{:?}", v.not_red);

        let red_dep = with_dep(record("run-0-2", &[("setup", Executed::Failed, None), ("b", Executed::Passed, None)], &[]));
        assert!(not_green(&red_dep, &[]).is_empty(), "green-first asks only the judged rows");
    }
}
