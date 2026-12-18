//! The run record — what a run actually executed, and what it did not.
//!
//! `0 failed` is the last thing an *honest* agent can say that is true and worthless. It is true of
//! a run in which every proof skipped for want of a docker daemon, true of a run whose selection
//! matched three tests out of four hundred, and true of a run that collected nothing at all. The
//! failure count answers "did anything go red"; nobody was asking that. They were asking "is this
//! covered", and the negative space — the skipped, the deselected — is where that answer lives.
//!
//! So each run writes down what it did. Counts, and then the individual paths behind the two counts
//! that mean *no evidence was produced*. [`attest`] reads it back and answers the question about one
//! obligation: not "did the suite pass" but "did the proof for THIS claim actually run".
//!
//! ## Deliberately not signed
//!
//! The threat model is a careless agent, not a malicious one. An agent that would forge a record
//! would equally write a falsifier that mutates nothing, and a signature buys ceremony and key
//! management rather than truth. The honest ceiling here is "an agent cannot be wrong by accident".
//!
//! ## Where it lives
//!
//! `<home>/.prova/var/last-run.json` on every run — prova's own self-ignoring state directory, so it
//! costs the user no ignore-file edits and never lands in a tracked tree. `--record <path>` *also*
//! emits it wherever asked for, for CI to keep as an artifact or a bot to post; the var/ copy is for the
//! next command, the emitted one is for a human.
//!
//! Both are read and written through the package's state store (`var::store`, a
//! [`prova_core::StateStore`]): the last run as [`StateKind::Last`] [`LAST_RUN_KEY`], the kept runs as
//! [`StateKind::Runs`] by run id. The file store keeps them at exactly these paths.
//!
//! ## Types
//!
//! The canonical record types live in `prova_core::ledger`; the CLI is one renderer over that
//! ledger, not its owner. This module keeps the CLI-side policy: where the record lives, how to read
//! and write it, and the conversions from engine types into record rows.

use std::path::Path;

use prova_core::state_store::LAST_RUN_KEY;
use prova_core::{StateKind, StateStore};
use sha2::{Digest, Sha256};

use crate::home::Home;
use crate::var;

/// The record's basename in `var/` (the file store's `last-` + [`LAST_RUN_KEY`]). No leading dot: it
/// already sits in a hidden, self-ignoring directory, and a second layer of hiding only makes it
/// harder to read while debugging.
pub const LAST_RUN: &str = "last-run.json";

/// Where a run that was not green keeps its own record, by run id (`runs/<run-id>.json`): the
/// rerun that follows a red overwrites `last-run.json`, and with it the only copy of which case
/// failed and what it said. A flake row names its `failed_run`; this is where that run is read.
pub const KEPT_RUNS: &str = prova_core::state_store::RUNS_DIR;

/// How many not-green records `runs/` keeps, newest first: a count, never an age, so a quiet
/// package keeps its last reds however long ago they were.
pub const KEPT_RUNS_MAX: usize = 32;

// The canonical run-record types live in the core ledger so embeddings can read the same file.
pub use prova_core::ledger::{
    attest, Attested, Counts, DeputedRow, Executed, MeasurementRow, Record, ReminderEntry, ReportRow, Skipped,
    SwitchedOff,
};

/// Convert the engine's evaluated reminders into record rows.
pub fn reminder_entries(outcomes: &[prova_core::ReminderOutcome]) -> Vec<ReminderEntry> {
    use prova_core::ReminderState;
    outcomes
        .iter()
        .map(|o| {
            let (state, why) = match &o.state {
                ReminderState::Watching => ("watching", None),
                ReminderState::Due { why } => ("due", why.clone()),
                ReminderState::Unevaluated { reason } => ("unevaluated", Some(reason.clone())),
            };
            ReminderEntry {
                name: o.name.clone(),
                state: state.to_string(),
                why,
                message: o.message.clone(),
                tags: o.tags.clone(),
                file: o.file.clone(),
                line: o.line,
            }
        })
        .collect()
}

/// Convert the engine's ingested cases into record rows.
pub fn deputed_rows(cases: &[prova_core::DeputedCase]) -> Vec<DeputedRow> {
    cases
        .iter()
        .map(|c| DeputedRow {
            verifier: c.verifier.clone(),
            suite: c.suite.clone(),
            name: c.name.clone(),
            outcome: c.outcome.clone(),
            message: c.message.clone(),
            time_ms: c.time_ms,
            file: c.file.clone(),
            reused_from: c.reused_from.clone(),
            flaky_from: c.flaky_from.clone(),
            output: c.output.clone(),
        })
        .collect()
}

/// Convert the engine's recorded measurements into record rows.
pub fn measurement_rows(measurements: &[prova_core::Measurement]) -> Vec<MeasurementRow> {
    measurements
        .iter()
        .map(|m| MeasurementRow {
            name: m.name.clone(),
            value: m.value,
            // The stable string form lives on the core type, shared with the baseline file.
            direction: m.direction.as_str().to_string(),
            set: m.set.clone(),
        })
        .collect()
}

/// Convert the engine's published reports into record rows.
///
/// Paths render through `emit_path` for the same reason every path-producing API does: the record
/// is read by agents and pasted into shells, and a Windows `\` in JSON is an escape nobody meant.
pub fn report_rows(reports: &[prova_core::Report]) -> Vec<ReportRow> {
    reports
        .iter()
        .map(|r| ReportRow {
            name: r.name.clone(),
            summary: r.summary.clone(),
            explains: r.explains.clone(),
            forms: r.forms.iter().map(|f| (f.kind.clone(), prova_core::emit_path(&f.path))).collect(),
        })
        .collect()
}

/// Which build produced a record.
///
/// A content hash of the executable would be the obvious answer and is the wrong one: prova's own
/// binary is hundreds of megabytes unoptimized, and hashing it on *every* run would put a visible
/// tax on the ordinary path — which is exactly how machinery gets switched off. Version plus the
/// executable's size and mtime distinguishes every build that a developer or CI will actually
/// produce, at the cost of one `stat`.
pub fn binary_fingerprint() -> String {
    let mut hasher = <Sha256 as Digest>::new();
    hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
    if let Ok(exe) = prova_core::current_exe() {
        hasher.update(exe.to_string_lossy().as_bytes());
        if let Ok(meta) = std::fs::metadata(&exe) {
            hasher.update(meta.len().to_le_bytes());
            if let Ok(modified) = meta.modified() {
                if let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH) {
                    hasher.update(since.as_secs().to_le_bytes());
                }
            }
        }
    }
    hex::encode(hasher.finalize())[..12].to_string()
}

/// A leaf's path, qualified by the file it was declared in — the record's key form.
///
/// One definition, in core ([`prova_core::qualify_leaf_path`]), because the deselected are
/// qualified there (they emit no event to carry a file) and the executed and skipped are qualified
/// here. Two spellings of one address would put a proof in the record under a name `attest` could
/// not find.
pub fn qualified(path: &str, file: Option<&str>) -> String {
    prova_core::qualify_leaf_path(path, file.map(Path::new))
}

/// Read the last run's record, if one exists and parses.
pub fn load(home: &Home) -> Option<prova_core::ledger::Record> {
    parse(&var::store(home).get(StateKind::Last, LAST_RUN_KEY).ok()??)
}

/// A record's bytes as a record: `None` for bytes that are not UTF-8 or do not parse.
fn parse(bytes: &[u8]) -> Option<Record> {
    serde_json::from_str(std::str::from_utf8(bytes).ok()?).ok()
}

/// The kept runs whose tree is exactly `tree`, by run id: how `prova tests falsify --patch` finds each
/// of its planted runs, which are kept by id and never become `last-run.json` ([`store`]).
pub fn kept_on_tree(home: &Home, tree: &str) -> std::collections::BTreeMap<String, prova_core::ledger::Record> {
    kept(home).filter(|r| r.tree.as_deref() == Some(tree)).map(|r| (r.run_id.clone(), r)).collect()
}

/// Every record kept by id.
pub fn kept(home: &Home) -> impl Iterator<Item = prova_core::ledger::Record> {
    let store = var::store(home);
    let keys = store.keys(StateKind::Runs).unwrap_or_default();
    keys.into_iter().filter_map(move |id| parse(&store.get(StateKind::Runs, &id).ok()??))
}

/// Write the record into `var/` (materializing it), and to `also` when `--record` asked for a copy.
///
/// Best-effort by construction: a run's verdict must never depend on whether its record could be
/// written. A package with no manifest home has nowhere durable to put one and quietly records
/// nothing, exactly as `--last-failed` does.
/// What a record is joined on, spared by its redaction (prova_core::redact::artifact): its run, tree,
/// commit and binary, every node path it names, and the runs it carries passes from.
fn identity(record: &Record) -> Vec<&str> {
    let mut ids = vec![record.run_id.as_str(), record.binary.as_str()];
    ids.extend(record.tree.as_deref());
    ids.extend(record.commit.as_deref());
    ids.extend(record.executed.keys().map(String::as_str));
    ids.extend(record.failures.keys().map(String::as_str));
    ids.extend(record.reused_from.iter().flat_map(|(k, v)| [k.as_str(), v.as_str()]));
    ids.extend(record.deselected.iter().map(String::as_str));
    ids.extend(record.deputed.iter().flat_map(|d| [d.verifier.as_str(), d.suite.as_str(), d.name.as_str()]));
    ids.extend(record.flakes.iter().flat_map(|f| [f.test.as_str(), f.failed_run.as_str(), f.passed_run.as_str()]));
    ids
}

pub fn store(home: &Option<Home>, record: &Record, also: Option<&Path>, clock: &prova_clock::Clock) {
    let Ok(text) = serde_json::to_string_pretty(record).map(|t| prova_core::redact::artifact(&t, identity(record)))
    else {
        return;
    };
    if let Some(home) = home.as_ref() {
        if var::dir(home).is_ok() {
            let state = var::state(home, clock);
            // A planted run is kept by id whatever its verdict (its green is a killed plant, and
            // `prova tests falsify --patch` names each of its runs for `run show` to read), and never
            // becomes `last-run.json`: its vacuous rows are the plant's, never the clean tree's, so a
            // later `--last-failed` or `run show` of the last run reads the clean tree's own.
            let planted = record.tree.as_deref().is_some_and(crate::plant::is_planted_tree);
            if !planted {
                let _ = state.put(StateKind::Last, LAST_RUN_KEY, text.as_bytes());
            }
            if record.verdict != "green" || planted {
                keep(state.as_ref(), &record.run_id, &text);
            }
            // A run's attachments go when its record does: kept are this run's (the last run) and each kept record's.
            // A planted run never becomes the last run, so it leaves the clean run's attachments as they are.
            if !planted {
                let mut kept: std::collections::BTreeSet<String> =
                    state.keys(StateKind::Runs).unwrap_or_default().into_iter().collect();
                kept.insert(record.run_id.clone());
                prova_core::sweep_attachments(&var::path(home), &kept);
            }
        }
    }
    if let Some(dest) = also {
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(dest, &text) {
            // The var/ copy is a byproduct; an explicitly requested one is an instruction, and
            // silently not honoring it would be its own small lie.
            prova_core::errln!("prova: --record: could not write {}: {e}", dest.display());
        }
    }
}

/// Keep a not-green record by its run id, then prune to the newest [`KEPT_RUNS_MAX`]. Run ids lead
/// with their start in epoch milliseconds (`run-<ms>-<pid>`, or `run-<ms>-<node>-<pid>`), so key order
/// is age order in either shape. Best effort, as `store` is.
fn keep(state: &dyn StateStore, run_id: &str, text: &str) {
    if run_id.is_empty() || run_id.contains(['/', '\\']) {
        return;
    }
    let _ = state.put(StateKind::Runs, run_id, text.as_bytes());
    let Ok(mut ids) = state.keys(StateKind::Runs) else {
        return;
    };
    ids.retain(|id| id.starts_with("run-"));
    ids.sort_by(|a, b| b.cmp(a));
    for stale in ids.iter().skip(KEPT_RUNS_MAX) {
        let _ = state.remove(StateKind::Runs, stale);
    }
}

/// The most bytes `run show` reads of one record: a record is a run's account, never a log, so one this
/// large is not a record and is refused by name rather than read whole.
pub const SHOW_BYTES: u64 = 16 * 1024 * 1024;

/// The shape `run show --format json` prints. A reader refuses a higher one by name, and skips a key it
/// doesn't know (rule 8): keys are added within schema 1, never renamed or retyped.
pub const SHOW_SCHEMA: u32 = 1;

/// Whether `id` is a prova run id, `run-<ms>-<pid>` or `run-<ms>-<node>-<pid>`
/// ([`prova_core::run_id`]): never a path, so `run show` reads one record and nothing else.
pub fn is_run_id(id: &str) -> bool {
    prova_core::run_id::is_run_id(id)
}

/// Where `id`'s record is held in `state` (this package's state, as prova resolves it): kept by id when
/// the run wasn't green, else the last run's while it is still that run's. `None` when neither holds it.
pub fn find_run(state: &dyn StateStore, id: &str) -> Option<(StateKind, String)> {
    // Held but unreadable is still held: `run show` then says why it can't be read, never "no run".
    match state.get(StateKind::Runs, id) {
        Ok(None) => {}
        Err(prova_core::StateError::Refused(_)) => return None,
        Ok(Some(_)) | Err(_) => return Some((StateKind::Runs, id.to_owned())),
    }
    let text = read_bounded(state, StateKind::Last, LAST_RUN_KEY, Path::new(LAST_RUN)).ok()?;
    let run_id = serde_json::from_str::<serde_json::Value>(&text).ok()?.get("run_id")?.as_str()?.to_owned();
    (run_id == id).then(|| (StateKind::Last, LAST_RUN_KEY.to_owned()))
}

/// Record `key` of `kind`, never read past [`SHOW_BYTES`] + 1 (so a record one byte over is refused
/// without holding more than the bound); `path` is where it is said to be.
fn read_bounded(state: &dyn StateStore, kind: StateKind, key: &str, path: &Path) -> Result<String, String> {
    let cannot = |e: prova_core::StateError| format!("cannot read {}: {e}", path.display());
    let bytes = state
        .get_at_most(kind, key, SHOW_BYTES + 1)
        .map_err(cannot)?
        .ok_or_else(|| cannot(std::io::Error::from(std::io::ErrorKind::NotFound).into()))?;
    if bytes.len() as u64 > SHOW_BYTES {
        return Err(format!("{} is larger than {SHOW_BYTES} bytes, so it isn't read as a record", path.display()));
    }
    String::from_utf8(bytes).map_err(|_| format!("cannot read {}: stream did not contain valid UTF-8", path.display()))
}

/// A record as `run show` prints it: its id, verdict, the tree it ran on (prova's fingerprint, the one
/// `prova tree --rev` prints) and every row, its own and those deputed to a verifier, each with its
/// outcome. `commit` is null: a record names the bytes it ran on, never a commit id.
///
/// A planted run's own rows are stored inverted and its adopted cases are not, so `outcome` is no red or
/// green there: `plant` (the run's) says what the whole plant proved and what was planted, and each row's
/// `plant` whether that row was red in every run. Both are null on a run no plant stamped, and a row's is null when it
/// ran only as a dependency (`pulled_in`): the plant judged nothing of it.
pub fn shown(record: &Record, read: &Path) -> serde_json::Value {
    let plant = record.plant.as_ref();
    let mut rows: Vec<serde_json::Value> = record
        .executed
        .iter()
        .map(|(name, outcome)| {
            let failure = record.failures.get(name);
            serde_json::json!({
                "name": name,
                "outcome": serde_json::to_value(outcome).unwrap_or(serde_json::Value::Null),
                "file": null,
                "line": failure.and_then(|f| f.line),
                "message": failure.map(|f| f.message.as_str()),
                "verifier": null,
                "plant": plant.and_then(|p| p.rows.get(name)),
            })
        })
        .collect();
    rows.extend(record.deputed.iter().map(|d| {
        serde_json::json!({
            "name": d.name,
            "outcome": d.outcome,
            "file": d.file,
            "line": null,
            "message": d.message,
            "verifier": d.verifier,
            "suite": d.suite,
            "plant": plant.and_then(|p| p.cases.get(&crate::plant::stamp::case_key(&d.suite, &d.name))),
        })
    }));
    serde_json::json!({
        "schema": SHOW_SCHEMA,
        "id": record.run_id,
        "verdict": record.verdict,
        "tree": record.tree,
        // What narrowed the run (-k, --tags, --node, paths and the like); empty for the whole lane. Added within
        // schema 1: a reader skips a field it doesn't know.
        "selection": record.selection,
        "commit": null,
        "prova": record.version,
        "record": prova_core::emit_path(read),
        "summary": record.summary,
        "plant": plant.map(|p| crate::plant::stamp::shown(p, read)),
        "rows": rows,
    })
}

/// `prova run show <run-id> --format json [--manifest PATH]`: one run's record, read from this package's
/// state directory as prova resolves it (`PROVA_VAR_DIR` too, E m/18306), printed in [`shown`]'s shape. A
/// run prova doesn't hold is refused naming the id and the directory read, with nothing on stdout.
pub(crate) fn show_subcommand(args: Vec<String>) -> std::process::ExitCode {
    let (mut id, mut format, mut manifest_path) = (None, None, None);
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let slot = match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!("usage: prova run show <run-id> --format json [--manifest PATH]");
                return std::process::ExitCode::SUCCESS;
            }
            "--format" => &mut format,
            "--manifest" => &mut manifest_path,
            other if id.is_none() && !other.starts_with('-') => {
                id = Some(other.to_owned());
                continue;
            }
            other => {
                prova_core::errln!("prova run show: unexpected argument {other:?}");
                return crate::exit::config();
            }
        };
        match it.next() {
            Some(v) => *slot = Some(v),
            None => {
                prova_core::errln!("prova run show: {arg} needs a value");
                return crate::exit::config();
            }
        }
    }
    let Some(id) = id else {
        prova_core::errln!("prova run show: name the run, `prova run show <run-id> --format json`");
        return crate::exit::config();
    };
    if format.as_deref().is_some_and(|f| f != "json") {
        prova_core::errln!("prova run show: --format json is the one format");
        return crate::exit::config();
    }
    if !is_run_id(&id) {
        prova_core::errln!("prova run show: {id:?} isn't a prova run id (run-<ms>-<node>-<pid>, or run-<ms>-<pid>)");
        return crate::exit::config();
    }
    if let Err(why) = var::check_env() {
        prova_core::errln!("prova: {why}");
        return crate::exit::config();
    }
    let home = match crate::cmd_topo::resolve_home(manifest_path.as_deref()) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let dir = var::path(&home);
    let state = var::store(&home);
    let Some((kind, key)) = find_run(&state, &id) else {
        prova_core::errln!("prova run show: no run {id} in {}", prova_core::emit_path(&dir));
        return crate::exit::config();
    };
    let path = state.path_of(kind, &key);
    let record = match read_bounded(&state, kind, &key, &path).and_then(|text| {
        serde_json::from_str::<Record>(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))
    }) {
        Ok(r) => r,
        Err(why) => {
            prova_core::errln!("prova run show: {why}");
            return crate::exit::config();
        }
    };
    prova_core::outln!("{}", shown(&record, &path));
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    /// A kept not-green record, by run id (`runs/<run-id>.json`).
    fn kept(home: &Home, run_id: &str) -> Option<prova_core::ledger::Record> {
        prova_core::ledger::read_record(&var::path(home).join(KEPT_RUNS).join(format!("{run_id}.json"))).ok()
    }

    fn tempdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prova-record-ut-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn home_in(dir: &Path) -> Home {
        Home { dir: dir.to_path_buf(), manifest: dir.join("prova.toml") }
    }

    fn minimal_record() -> Record {
        Record {
            schema: 1,
            version: "0.0.0-test".into(),
            binary: "test".into(),
            run_id: "run-test".into(),
            tree: Some("tree-test".into()),
            commit: None,
            reused_from: BTreeMap::new(),
            reused_inputs: BTreeMap::new(),
            selection: vec!["engine".into()],
            duration_ms: 7,
            summary: Counts { passed: 2, ..Counts::default() },
            executed: BTreeMap::from([("f › t".to_string(), Executed::Passed)]),
            failures: BTreeMap::new(),
            executed_ms: Default::default(),
            skipped: vec![],
            deselected: vec!["f › other".into()],
            measurements: vec![],
            attached: vec![],
            dependency_overrides: Vec::new(),
            local_renders: Vec::new(),
            never_seen_red: Vec::new(),
            seen_adopted: None,
            first_green: Vec::new(),
            reports: Vec::new(),
            reminders: vec![],
            deputed: vec![],
            deputed_narrowed: false,
            deputed_elsewhere: BTreeMap::new(),
            deputed_output_unkept: 0,
            build_dir: None,
            plant: None,
            claims: BTreeMap::new(),
            claims_narrowed: false,
            claims_not_run: None,
            pulled_in: Vec::new(),
            switched_off: Vec::new(),
            verdict: "green".into(),
            flakes: vec![],
        }
    }

    /// The record's key form: the declaring file's stem prefixes the path, unless the path
    /// already leads with it — the rule that keeps executed/skipped (qualified here) and
    /// deselected (qualified in core) under ONE spelling per address.
    #[test]
    fn qualified_prefixes_the_file_stem_exactly_once() {
        assert_eq!(qualified("a › b", Some("proofs/x.lua")), "x › a › b");
        assert_eq!(qualified("x › a", Some("proofs/x.lua")), "x › a");
        assert_eq!(qualified("a › b", None), "a › b");
    }

    /// Each mapper carries the engine's fields through by name; the reminder mapper also owns
    /// the state→string spelling, which the record file then freezes.
    #[test]
    fn row_mappers_carry_engine_fields_and_spell_reminder_states() {
        use prova_core::{ReminderOutcome, ReminderState};
        let spell = |state: ReminderState| {
            let rows = reminder_entries(&[ReminderOutcome {
                name: "n".into(),
                message: "do the thing".into(),
                tags: vec!["ops".into()],
                file: Some("r.lua".into()),
                line: Some(3),
                state,
            }]);
            (rows[0].state.clone(), rows[0].why.clone())
        };
        assert_eq!(spell(ReminderState::Watching), ("watching".into(), None));
        assert_eq!(
            spell(ReminderState::Due { why: Some("date passed".into()) }),
            ("due".into(), Some("date passed".into()))
        );
        assert_eq!(
            spell(ReminderState::Unevaluated { reason: "no clock".into() }),
            ("unevaluated".into(), Some("no clock".into()))
        );

        let deputed = deputed_rows(&[prova_core::DeputedCase {
            verifier: "junit".into(),
            suite: "SuiteA".into(),
            name: "case_1".into(),
            outcome: "failed".into(),
            message: Some("boom".into()),
            time_ms: Some(12),
            file: "target/junit.xml".into(),
            reused_from: None,
            flaky_from: None,
            producer: None,
            output: None,
            node: None,
        }]);
        assert_eq!(deputed[0].verifier, "junit");
        assert_eq!(deputed[0].outcome, "failed");
        assert_eq!(deputed[0].time_ms, Some(12));
        assert_eq!(deputed[0].output, None, "a case with no output keeps none");
        let mut red = prova_core::DeputedCase {
            verifier: "junit".into(),
            suite: "s".into(),
            name: "red".into(),
            outcome: "failed".into(),
            message: Some("boom".into()),
            time_ms: None,
            file: "j.xml".into(),
            reused_from: None,
            flaky_from: None,
            producer: None,
            output: Some("thread 'red' panicked: the node stopped".into()),
            node: None,
        };
        let row = deputed_rows(std::slice::from_ref(&red)).remove(0);
        let json = serde_json::to_value(&row).unwrap();
        assert_eq!(json["output"], "thread 'red' panicked: the node stopped", "E m/21943: the record carries it");
        red.output = None;
        let json = serde_json::to_value(deputed_rows(&[red]).remove(0)).unwrap();
        assert!(json.get("output").is_none(), "an older reader's shape when there is none");

        let measured = measurement_rows(&[prova_core::Measurement {
            name: "rust.coverage.unit".into(),
            value: 64.9,
            direction: prova_core::Direction::HigherIsBetter,
            set: "quality".into(),
        }]);
        assert_eq!(measured[0].direction, "higher_is_better");
        assert_eq!(measured[0].set, "quality");
    }

    /// The full lifecycle in a tempdir: store materializes var/, load reads the same record
    /// back, a corrupt file reads as None (never an error), and an explicit `--record` copy
    /// lands even with no home to put the var/ copy in.
    #[test]
    fn store_then_load_round_trips_and_corruption_reads_as_none() {
        let dir = tempdir("roundtrip");
        let home = home_in(&dir);

        assert!(load(&home).is_none(), "a never-run package has no record");

        let record = minimal_record();
        store(&Some(home.clone()), &record, None, &prova_clock::ManualClock::new().clock());
        let back = load(&home).expect("stored record loads");
        assert_eq!(back.summary.passed, 2);
        assert_eq!(back.deselected, vec!["f › other".to_string()]);
        assert!(matches!(back.executed["f › t"], Executed::Passed));

        std::fs::write(var::store(&home).path_of(StateKind::Last, LAST_RUN_KEY), "{ not json").unwrap();
        assert!(load(&home).is_none(), "a corrupt record loads as None");

        let also = dir.join("artifacts").join("run.json");
        store(&None, &record, Some(&also), &prova_clock::ManualClock::new().clock());
        assert!(also.is_file(), "--record writes even with no package home");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A planted run (`prova tests falsify --patch`) is kept by id, never as `last-run.json`: its
    /// vacuous rows are the plant's, so the clean tree's last run (for `--last-failed`) stands.
    #[test]
    fn a_planted_run_is_kept_by_id_and_never_becomes_the_last_run() {
        let dir = tempdir("planted");
        let home = home_in(&dir);
        let mut clean = minimal_record();
        clean.run_id = "run-1000000000010-1".into();
        store(&Some(home.clone()), &clean, None, &prova_clock::ManualClock::new().clock());
        let mut planted = minimal_record();
        planted.run_id = "run-1000000000011-1".into();
        planted.tree = Some("git:abc123+plant:00ff".into());
        store(&Some(home.clone()), &planted, None, &prova_clock::ManualClock::new().clock());
        assert_eq!(load(&home).expect("last").run_id, clean.run_id, "the clean run stays the last run");
        assert!(kept(&home, &planted.run_id).is_some(), "the planted run is kept by id");
    }

    /// A rerun overwrites `last-run.json`; the red it reran stays readable by its run id, a green
    /// run keeps nothing, and `runs/` holds only the newest KEPT_RUNS_MAX.
    #[test]
    fn a_red_run_outlives_the_rerun_that_follows_it() {
        let dir = tempdir("kept");
        let home = home_in(&dir);
        let mut red = minimal_record();
        red.run_id = "run-1000000000001-1".into();
        red.verdict = "red".into();
        red.summary.failed = 1;
        store(&Some(home.clone()), &red, None, &prova_clock::ManualClock::new().clock());
        let mut green = minimal_record();
        green.run_id = "run-1000000000002-1".into();
        store(&Some(home.clone()), &green, None, &prova_clock::ManualClock::new().clock());
        assert_eq!(load(&home).expect("last").run_id, green.run_id, "the rerun is the last run");
        assert_eq!(kept(&home, &red.run_id).expect("the red is kept").summary.failed, 1);
        assert!(kept(&home, &green.run_id).is_none(), "a green run keeps nothing");

        for n in 0..KEPT_RUNS_MAX + 3 {
            let mut r = red.clone();
            r.run_id = format!("run-{}-1", 2000000000000u64 + n as u64);
            store(&Some(home.clone()), &r, None, &prova_clock::ManualClock::new().clock());
        }
        let held = std::fs::read_dir(var::path(&home).join(KEPT_RUNS)).expect("runs/").count();
        assert_eq!(held, KEPT_RUNS_MAX, "pruned to the newest");
        assert!(kept(&home, &red.run_id).is_none(), "the oldest went first");
        assert!(kept(&home, &format!("run-{}-1", 2000000000000u64 + KEPT_RUNS_MAX as u64 + 2)).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Readers first: run ids in both shapes (`run-<ms>-<pid>`, and `run-<ms>-<node>-<pid>` from a
    /// newer prova or another host) are run ids to `run show`, and prune by age together: key order is
    /// the start time's order whichever shape a run was written in.
    #[test]
    fn both_run_id_shapes_are_shown_and_pruned_by_age() {
        let dir = tempdir("both-shapes");
        let home = home_in(&dir);
        let id = |n: usize| match n % 2 {
            0 => format!("run-{}-1", 3000000000000u64 + n as u64),
            _ => format!("run-{}-mac-studio-1", 3000000000000u64 + n as u64),
        };
        for n in 0..KEPT_RUNS_MAX + 4 {
            let mut r = minimal_record();
            r.run_id = id(n);
            r.verdict = "red".into();
            store(&Some(home.clone()), &r, None, &prova_clock::ManualClock::new().clock());
        }
        assert!(is_run_id(&id(1)) && is_run_id(&id(2)), "both shapes are run ids");
        let held = std::fs::read_dir(var::path(&home).join(KEPT_RUNS)).expect("runs/").count();
        assert_eq!(held, KEPT_RUNS_MAX, "pruned to the newest");
        for n in 0..4 {
            assert!(kept(&home, &id(n)).is_none(), "the oldest went first, either shape: {}", id(n));
        }
        let newest = id(KEPT_RUNS_MAX + 3);
        let state = var::store(&home);
        assert_eq!(find_run(&state, &newest).map(|(_, key)| key), Some(newest.clone()), "found by id");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `run show` finds a red run kept by id, and a green one while `last-run.json` is still its own.
    #[test]
    fn show_finds_a_kept_run_and_the_last_green_one_by_id() {
        let dir = tempdir("show-find");
        let home = home_in(&dir);
        let mut red = minimal_record();
        red.run_id = "run-100-1".into();
        red.verdict = "red".into();
        store(&Some(home.clone()), &red, None, &prova_clock::ManualClock::new().clock());
        let mut green = minimal_record();
        green.run_id = "run-200-1".into();
        green.verdict = "green".into();
        store(&Some(home.clone()), &green, None, &prova_clock::ManualClock::new().clock());
        let var = var::path(&home);
        let state = var::store(&home);
        let found = |id: &str| find_run(&state, id).map(|(kind, key)| state.path_of(kind, &key));
        assert_eq!(found("run-100-1"), Some(var.join(KEPT_RUNS).join("run-100-1.json")));
        assert_eq!(found("run-200-1"), Some(var.join(LAST_RUN)));
        assert_eq!(found("run-300-1"), None);
        assert!(is_run_id("run-100-1") && !is_run_id("run-1") && !is_run_id("../run-1-1") && !is_run_id("run-1-1/1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shape carries every row with its outcome, own and deputed, and the tree, under schema 1.
    #[test]
    fn show_carries_the_rows_and_the_tree_under_its_schema() {
        let mut r = minimal_record();
        r.run_id = "run-100-1".into();
        r.tree = Some("git:abc".into());
        r.executed.insert("w › red".into(), Executed::Failed);
        r.deputed.push(DeputedRow {
            verifier: "junit".into(),
            suite: "s".into(),
            name: "mod::case".into(),
            outcome: "failed".into(),
            message: None,
            time_ms: None,
            file: "target/junit.xml".into(),
            reused_from: None,
            flaky_from: None,
            output: None,
        });
        let v = shown(&r, Path::new("/v/runs/run-100-1.json"));
        assert_eq!(v["schema"], 1);
        assert_eq!((v["id"].as_str(), v["tree"].as_str()), (Some("run-100-1"), Some("git:abc")));
        let rows = v["rows"].as_array().unwrap();
        let outcome = |n: &str| rows.iter().find(|r| r["name"] == n).map(|r| r["outcome"].clone());
        assert_eq!(outcome("w › red"), Some(serde_json::json!("failed")));
        assert_eq!(outcome("mod::case"), Some(serde_json::json!("failed")));
        assert!(v["commit"].is_null());
    }

    /// Every file under `dir`, by path relative to it, with its bytes.
    fn tree_of(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, at: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(root, &p, out);
                } else {
                    let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                    out.insert(rel, std::fs::read(&p).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(dir, dir, &mut out);
        out
    }

    /// The pre-refactor writers, verbatim but for their names (b848c67 and before): what step 1 of
    /// INIT-DISTRIBUTED must still write, byte for byte, through the state store.
    mod before {
        use super::*;

        pub(super) fn reuse_record(store: &Path, key: &str, entry: &prova_core::reuse::Entry) -> std::io::Result<()> {
            std::fs::create_dir_all(store)?;
            let text = serde_json::to_string(entry).map_err(std::io::Error::other)?;
            let tmp = store.join(format!(".{key}.{}.tmp", std::process::id()));
            std::fs::write(&tmp, text)?;
            std::fs::rename(&tmp, store.join(format!("{key}.json")))
        }

        pub(super) fn append_flakes(path: &Path, events: &[prova_core::ledger::FlakeEvent]) -> std::io::Result<()> {
            use std::io::Write;
            if events.is_empty() {
                return Ok(());
            }
            let mut text = String::new();
            for e in events {
                text.push_str(&serde_json::to_string(e).map_err(std::io::Error::other)?);
                text.push('\n');
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
            f.write_all(text.as_bytes())
        }

        pub(super) fn store(home: &Home, record: &Record) {
            let Ok(text) = serde_json::to_string_pretty(record) else {
                return;
            };
            if let Ok(dir) = var::dir(home) {
                let planted = record.tree.as_deref().is_some_and(crate::plant::is_planted_tree);
                if !planted {
                    let _ = std::fs::write(dir.join("last-run.json"), &text);
                }
                if record.verdict != "green" || planted {
                    keep(&dir.join("runs"), &record.run_id, &text);
                }
            }
        }

        fn keep(runs: &Path, run_id: &str, text: &str) {
            if run_id.is_empty() || run_id.contains(['/', '\\']) || std::fs::create_dir_all(runs).is_err() {
                return;
            }
            let _ = std::fs::write(runs.join(format!("{run_id}.json")), text);
            let Ok(entries) = std::fs::read_dir(runs) else {
                return;
            };
            let mut names: Vec<String> = entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| n.starts_with("run-") && n.ends_with(".json"))
                .collect();
            names.sort_by(|a, b| b.cmp(a));
            for stale in names.iter().skip(KEPT_RUNS_MAX) {
                let _ = std::fs::remove_file(runs.join(stale));
            }
        }
    }

    /// INIT-DISTRIBUTED step 1's row: a reuse pass, two flake appends and three run records (a red, a
    /// green, a planted) written through the state store land at the same paths with the same bytes as
    /// the pre-refactor writers left, and read back through the store as the readers always read them.
    #[test]
    fn the_state_store_writes_what_the_old_writers_wrote_byte_for_byte() {
        use prova_core::ledger::{FlakeEvent, FLAKE_SCHEMA};
        use prova_core::reuse::{Entry, Reads};

        let (old_dir, new_dir) = (tempdir("row-old"), tempdir("row-new"));
        let (old_home, new_home) = (home_in(&old_dir), home_in(&new_dir));

        // The reuse store: a `+reads` entry, so the optional field is in the bytes too.
        let key = format!("0123abcd{}", prova_core::reuse::READS_SUFFIX);
        let entry = Entry {
            schema: 1,
            path: "f › a".into(),
            run_id: "run-1000000000001-1".into(),
            at: "2026-12-01T00:00:00Z".into(),
            reads: Some(Reads { paths: vec!["src/a.rs".into()], env: vec!["CARGO".into()], digest: "d".into() }),
            adopted: 0,
        };
        before::reuse_record(&old_dir.join("reuse"), &key, &entry).unwrap();
        let reuse = prova_core::FileStore::new(new_dir.join("unused-var"), new_dir.join("reuse"));
        prova_core::reuse::record(&reuse, &key, &entry).unwrap();
        assert_eq!(tree_of(&new_dir.join("reuse")), tree_of(&old_dir.join("reuse")), "the reuse store");
        assert_eq!(prova_core::reuse::lookup(&reuse, &key, "f › a"), Some(entry), "read back the reader's way");

        // The flake ledger, through the CLI's own appender: two runs' events, appended in order.
        let ev = |test: &str, deputed: bool| FlakeEvent {
            schema: FLAKE_SCHEMA,
            kind: "flake".into(),
            test: test.into(),
            deputed: deputed.then(|| prova_core::ledger::DeputedRef {
                verifier: "junit".into(),
                suite: "s".into(),
                name: test.into(),
                producer: None,
                file: None,
            }),
            tree: Some("jj:abc".into()),
            binary: "b".into(),
            failed_run: "run-1".into(),
            passed_run: "run-2".into(),
            first_failure: Some("boom › \"quoted\"".into()),
            source: "rerun".into(),
            at: "2026-12-01T00:00:00Z".into(),
            node: Some("never written".into()),
        };
        let (first, second) = ([ev("f › a", false), ev("s#case", true)], [ev("f › b", false)]);
        let old_ledger = var::dir(&old_home).unwrap().join("flakes.jsonl");
        before::append_flakes(&old_ledger, &first).unwrap();
        before::append_flakes(&old_ledger, &second).unwrap();
        crate::flakes::append_ledger(Some(&new_home), &first, &prova_clock::ManualClock::new().clock());
        crate::flakes::append_ledger(Some(&new_home), &second, &prova_clock::ManualClock::new().clock());

        // The run records: a red (last run and kept), a green (last run only), a planted (kept only).
        let mut red = minimal_record();
        red.run_id = "run-1000000000001-1".into();
        red.verdict = "red".into();
        red.summary.failed = 1;
        let mut green = minimal_record();
        green.run_id = "run-1000000000002-1".into();
        let mut planted = minimal_record();
        planted.run_id = "run-1000000000003-1".into();
        planted.tree = Some("git:abc123+plant:00ff".into());
        for r in [&red, &green, &planted] {
            before::store(&old_home, r);
            store(&Some(new_home.clone()), r, None, &prova_clock::ManualClock::new().clock());
        }

        let (old_tree, new_tree) = (tree_of(&var::path(&old_home)), tree_of(&var::path(&new_home)));
        let names: Vec<&str> = new_tree.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                ".gitignore",
                "flakes.jsonl",
                "last-run.json",
                "runs/run-1000000000001-1.json",
                "runs/run-1000000000003-1.json"
            ]
        );
        assert_eq!(new_tree, old_tree, "every state file at the same path with the same bytes");

        // And the readers read it back through the store.
        let state = var::store(&new_home);
        let log = String::from_utf8(state.read_log(StateKind::Flakes).unwrap()).unwrap();
        let tests: Vec<String> = log.lines().map(|l| serde_json::from_str::<FlakeEvent>(l).unwrap().test).collect();
        assert_eq!(tests, ["f › a", "s#case", "f › b"], "the ledger in append order");
        assert_eq!(load(&new_home).unwrap().run_id, green.run_id);
        let kept_ids: Vec<String> = super::kept(&new_home).map(|r| r.run_id).collect();
        assert_eq!(kept_ids, [red.run_id.clone(), planted.run_id.clone()]);
        let _ = std::fs::remove_dir_all(&old_dir);
        let _ = std::fs::remove_dir_all(&new_dir);
    }
}
