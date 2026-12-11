//! What a plant proved, stamped on its runs' records: the one place a planted record says which of its
//! rows went red, so no reader undoes the inversion (an own row red under the plant is stored `passed`, an
//! adopted case is stored as it came out) or guesses at a build that failed (stored `passed` too).
//!
//! Stamped once, when the plant has ended and its tree is restored, over every run: a row is `red` only
//! if it was red in each. A plant stopped before that, or whose tree is not back, leaves no stamp, and a
//! planted record without one proves nothing.
//!
//! A red proves only what the defect broke, and a hash cannot show which, so the stamp names the files
//! planted and the patch is kept beside the runs, under its sha256.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use prova_core::ledger::{PlantStamp, PlantedFile};

use super::verdict::{self, Kind, RunVerdict};
use super::{journal, patch, PLANT_MARK};
use crate::home::Home;
use crate::record::{Executed, Record, KEPT_RUNS};
use crate::var;

/// The largest patch a plant takes: one it keeps and `run show` reads whole.
pub(crate) const PATCH_BYTES: usize = 1024 * 1024;

/// What became of one row (or case) under the plant.
pub(crate) const RED: &str = "red";
const SURVIVED: &str = "survived";
const HUNG: &str = "hung";
/// It did not run there, could not be executed, or nothing was built to judge.
const UNJUDGED: &str = "unjudged";

/// One planted run: the record it left, and what it proved.
pub(super) struct Judged {
    pub record: Record,
    pub verdict: RunVerdict,
}

/// How a case is keyed in a stamp.
pub(crate) fn case_key(suite: &str, name: &str) -> String {
    format!("{suite}#{name}")
}

/// The stamp `runs` earn beside the clean tree's run. Pure.
pub(super) fn of(
    id: &str,
    patch_sha256: String,
    changes: &[patch::Change],
    runs: &[Judged],
    clean: &Record,
) -> PlantStamp {
    let any = |kind: Kind| runs.iter().any(|r| r.verdict.kind == kind);
    let said = [(Kind::NoBuild, "no-build"), (Kind::Hang, "hang"), (Kind::Vacuous, "vacuous")]
        .into_iter()
        .find(|(kind, _)| any(*kind))
        .map_or(RED, |(_, word)| word);
    // A row pulled in only as a dependency was not judged, so the stamp says nothing of it.
    let rows = clean
        .executed
        .keys()
        .filter(|row| !clean.dependencies.contains(*row))
        .map(|row| (row.clone(), over(runs, |r| own(&r.record, row))))
        .collect();
    let cases = clean.deputed.iter().map(|case| {
        let key = case_key(&case.suite, &case.name);
        // A case that was not green on the clean tree proves nothing by failing under the plant.
        let green = named(clean, &key).all(|outcome| outcome == "passed");
        let said = if green { over(runs, |r| deputed(&r.record, &key)) } else { UNJUDGED.into() };
        (key, said)
    });
    let files = changes.iter().map(|c| PlantedFile { path: c.path.display().to_string(), change: change(c).into() });
    PlantStamp {
        id: id.into(),
        verdict: said.into(),
        runs: runs.iter().map(|r| r.record.run_id.clone()).collect(),
        red_on: runs.iter().filter(|r| r.verdict.kind == Kind::Red).count(),
        of: runs.len(),
        restored: true,
        patch_sha256,
        files: files.collect(),
        rows,
        cases: cases.collect(),
    }
}

/// One row's verdict over every run: red only if red in each, and nothing at all where nothing was built.
fn over(runs: &[Judged], each: impl Fn(&Judged) -> &'static str) -> String {
    let said: BTreeSet<&str> =
        runs.iter().map(|r| if r.verdict.kind == Kind::NoBuild { UNJUDGED } else { each(r) }).collect();
    let worst = [HUNG, SURVIVED, UNJUDGED].into_iter().find(|s| said.contains(s));
    worst.unwrap_or(if said.is_empty() { UNJUDGED } else { RED }).into()
}

/// An own row, as the engine stored it: inverted, but for a hang.
fn own(record: &Record, row: &str) -> &'static str {
    let hung = || record.failures.get(row).is_some_and(|f| f.message.contains("VACUOUS-HANG"));
    match record.executed.get(row) {
        Some(Executed::Passed) => RED,
        Some(Executed::Failed) if verdict::infra(record, row) => UNJUDGED,
        Some(Executed::Failed) if hung() => HUNG,
        Some(Executed::Failed) => SURVIVED,
        _ => UNJUDGED,
    }
}

/// The outcomes `record` adopted under `key`: one, unless two accounts name a case alike.
fn named<'a>(record: &'a Record, key: &'a str) -> impl Iterator<Item = &'a str> {
    record.deputed.iter().filter(move |d| case_key(&d.suite, &d.name) == key).map(|d| d.outcome.as_str())
}

/// An adopted case, stored as its deputy said it; red only if every account that names it says so.
fn deputed(record: &Record, key: &str) -> &'static str {
    let said: BTreeSet<&str> = named(record, key)
        .map(|outcome| match outcome {
            "failed" | "error" => RED,
            "passed" | "flaky" => SURVIVED,
            _ => UNJUDGED,
        })
        .collect();
    let worst = [SURVIVED, UNJUDGED].into_iter().find(|s| said.contains(s));
    worst.unwrap_or(if said.is_empty() { UNJUDGED } else { RED })
}

fn change(c: &patch::Change) -> &'static str {
    match (&c.before, &c.after) {
        (None, _) => "created",
        (_, None) => "deleted",
        _ => "modified",
    }
}

/// Where `home` keeps the patches its kept runs were planted with.
fn patches(var: &Path) -> PathBuf {
    var.join(KEPT_RUNS).join("patches")
}

/// Where the patch with `sha256` is kept under `var`.
pub(crate) fn patch_path(var: &Path, sha256: &str) -> PathBuf {
    patches(var).join(format!("{sha256}.diff"))
}

/// Keep the patch, then stamp every run's record, each written whole. The patch first: a stamp never
/// names one that is not there.
pub(super) fn write(home: &Home, patch: &[u8], stamp: &PlantStamp, runs: Vec<Judged>) -> Result<(), String> {
    let var = var::dir(home).map_err(|e| format!("the package's state: {e}"))?;
    let at = patch_path(&var, &stamp.patch_sha256);
    whole(&at, patch)?;
    for run in runs {
        let record = Record { plant: Some(stamp.clone()), ..run.record };
        let text = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
        whole(&var.join(KEPT_RUNS).join(format!("{}.json", record.run_id)), &text)?;
    }
    prune(&var, home);
    Ok(())
}

fn whole(at: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = at.file_name().unwrap_or_default().to_string_lossy();
    let tmp = at.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    journal::write_whole(at, &tmp, bytes, None).map_err(|e| format!("{}: {e}", at.display()))
}

/// Keep only the patches a kept run was planted with: as bounded as the runs are.
fn prune(var: &Path, home: &Home) {
    let used: BTreeSet<String> = crate::record::kept(home)
        .filter_map(|r| r.tree.as_deref().and_then(|t| t.split_once(PLANT_MARK)).map(|(_, sha)| sha.to_string()))
        .collect();
    for entry in std::fs::read_dir(patches(var)).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.strip_suffix(".diff").is_some_and(|sha| !used.contains(sha)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The stamp as `run show` says it, with the patch read back and held to its own digest: `text` is null,
/// and `why` says so, where it is gone, changed or not text.
pub(crate) fn shown(stamp: &PlantStamp, record: &Path) -> serde_json::Value {
    let at = record.parent().and_then(Path::parent).map(|var| patch_path(var, &stamp.patch_sha256));
    let read = at.as_deref().map_or(Err("its place is unknown".to_string()), |at| read_patch(at, &stamp.patch_sha256));
    let (text, why) = match read {
        Ok(text) => (Some(text), None),
        Err(why) => (None, Some(why)),
    };
    serde_json::json!({
        "id": stamp.id, "verdict": stamp.verdict, "runs": stamp.runs, "red_on": stamp.red_on, "of": stamp.of,
        "restored": stamp.restored, "files": stamp.files,
        "patch": {
            "sha256": stamp.patch_sha256, "path": at.as_deref().map(prova_core::emit_path), "text": text, "why": why,
        },
    })
}

fn read_patch(at: &Path, sha256: &str) -> Result<String, String> {
    use std::io::Read;
    let file = std::fs::File::open(at).map_err(|e| format!("the kept patch cannot be read: {e}"))?;
    let mut bytes = Vec::new();
    file.take(PATCH_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| format!("the kept patch: {e}"))?;
    if journal::sha256_hex(&bytes) != sha256 {
        return Err("the kept patch is not the one planted (its sha256 differs)".into());
    }
    String::from_utf8(bytes).map_err(|_| "the kept patch is not UTF-8 text".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plant::verdict::tests::{record, Row};
    use crate::plant::verdict::{judge, tests};

    const HANG: &str = "VACUOUS-HANG — the body did not FAIL";

    /// One planted run: its own rows, and the cases it adopted.
    type Run<'a> = (&'a [Row<'a>], &'a [(&'a str, &'a str)]);

    fn stamped(clean: &Record, planted: &[Run]) -> PlantStamp {
        let runs: Vec<Judged> = planted
            .iter()
            .enumerate()
            .map(|(n, (rows, cases))| {
                let record = record(&format!("run-{n}-1"), rows, cases);
                let verdict = judge(&record, clean, &[]);
                Judged { record, verdict }
            })
            .collect();
        let change = patch::Change { path: "a.rs".into(), before: Some(b"x".to_vec()), after: None };
        of("plant-1-1", "ab".into(), &[change], &runs, clean)
    }

    /// E m/55849: the stamp is the plant's, over every run; a row is red only if it was red in each.
    #[test]
    fn a_row_is_red_only_if_it_was_red_in_every_run() {
        let clean = record("run-9-1", &[("a", Executed::Passed, None), ("b", Executed::Passed, None)], &[]);
        let both: &[Row] = &[("a", Executed::Passed, None), ("b", Executed::Passed, None)];
        let one: &[Row] = &[("a", Executed::Passed, None), ("b", Executed::Failed, Some("vacuous"))];
        let s = stamped(&clean, &[(both, &[]), (one, &[]), (both, &[])]);
        assert_eq!((s.verdict.as_str(), s.red_on, s.of), ("vacuous", 2, 3));
        assert_eq!((s.rows["a"].as_str(), s.rows["b"].as_str()), (RED, SURVIVED));
        assert_eq!(s.runs, vec!["run-0-1", "run-1-1", "run-2-1"]);
        assert_eq!((s.files[0].path.as_str(), s.files[0].change.as_str()), ("a.rs", "deleted"));
        let all = stamped(&clean, &[(both, &[]), (both, &[])]);
        assert_eq!((all.verdict.as_str(), all.red_on, all.of, all.restored), (RED, 2, 2, true));
    }

    #[test]
    fn a_hang_a_skip_and_a_row_not_there_are_never_red() {
        let clean = record("run-9-1", &[("a", Executed::Passed, None), ("b", Executed::Passed, None)], &[]);
        let hung = stamped(&clean, &[(&[("a", Executed::Failed, Some(HANG)), ("b", Executed::Passed, None)], &[])]);
        assert_eq!((hung.verdict.as_str(), hung.rows["a"].as_str(), hung.rows["b"].as_str()), ("hang", HUNG, RED));
        let gone = stamped(&clean, &[(&[("a", Executed::Passed, None)], &[])]);
        assert_eq!(
            (gone.verdict.as_str(), gone.rows["a"].as_str(), gone.rows["b"].as_str()),
            ("vacuous", RED, UNJUDGED)
        );
        assert!(stamped(&clean, &[]).rows.values().all(|said| said == UNJUDGED), "no run proves nothing");
    }

    /// A conduct's row is stored `passed` when its build failed too: nothing there was judged.
    #[test]
    fn a_plant_that_does_not_build_judged_nothing() {
        let row: &[Row] = &[("ut", Executed::Passed, None)];
        let clean = record("run-9-1", row, &[("t::a", "passed"), ("t::b", "passed")]);
        let s = stamped(&clean, &[(row, &[])]);
        assert_eq!((s.verdict.as_str(), s.rows["ut"].as_str()), ("no-build", UNJUDGED));
        assert!(s.cases.values().all(|said| said == UNJUDGED), "{:?}", s.cases);
        let mixed = stamped(&clean, &[(row, &[("t::a", "failed"), ("t::b", "passed")]), (row, &[])]);
        assert!(mixed.cases.values().all(|said| said != RED), "built in one run of two: {:?}", mixed.cases);
    }

    /// An adopted case is stored as it came out, never inverted, and is red only if it was green before.
    #[test]
    fn a_case_is_read_as_its_deputy_said_it() {
        let row: &[Row] = &[("ut", Executed::Passed, None)];
        let clean =
            record("run-9-1", row, &[("t::a", "passed"), ("t::b", "passed"), ("t::c", "failed"), ("t::d", "passed")]);
        let planted: &[(&str, &str)] = &[("t::a", "failed"), ("t::b", "passed"), ("t::c", "failed"), ("t::d", "infra")];
        let s = stamped(&clean, &[(row, planted)]);
        let said = |name: &str| s.cases[&case_key(tests::SUITE, name)].as_str();
        assert_eq!((said("t::a"), said("t::b")), (RED, SURVIVED));
        assert_eq!((said("t::c"), said("t::d")), (UNJUDGED, UNJUDGED), "red before the plant; never ran under it");
    }
}
