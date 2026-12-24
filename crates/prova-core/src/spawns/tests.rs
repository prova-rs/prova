use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::*;

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn record(rows: &[(&str, &[&str])]) -> Record {
    Record { schema: SCHEMA, files: rows.iter().map(|(f, p)| ((*f).to_string(), set(p))).collect() }
}

#[test]
fn a_program_is_named_by_its_last_part_less_exe() {
    assert_eq!(program("/opt/fabric/bin/fabricd"), "fabricd");
    assert_eq!(program(r"C:\fabric\fabricd.exe"), "fabricd");
    assert_eq!(program("fabricd"), "fabricd");
}

#[test]
fn a_shell_line_starts_its_first_word_past_assignments() {
    assert_eq!(of_shell_line("RUST_LOG=debug ./bin/fabricd run --root x").as_deref(), Some("fabricd"));
    assert_eq!(of_shell_line("   ").as_deref(), None);
}

#[test]
fn a_judged_file_takes_what_the_run_saw() {
    let committed = record(&[("proofs/a.prova.lua", &["fabricd"])]);
    let seen = BTreeMap::from([("proofs/b.prova.lua".to_string(), set(&["fabricd"]))]);
    let judged = set(&["proofs/a.prova.lua", "proofs/b.prova.lua"]);
    let (now, changes) = judge(&committed, &seen, &judged, |_| true);
    assert_eq!(now, record(&[("proofs/b.prova.lua", &["fabricd"])]));
    assert_eq!(
        changes,
        vec![
            Change::Starts { file: "proofs/b.prova.lua".into(), program: "fabricd".into() },
            Change::NoLonger { file: "proofs/a.prova.lua".into(), program: "fabricd".into() },
        ]
    );
}

#[test]
fn a_file_the_run_didnt_answer_for_keeps_its_row() {
    let committed = record(&[("proofs/live.prova.lua", &["fabricd"])]);
    let (now, changes) = judge(&committed, &BTreeMap::new(), &BTreeSet::new(), |_| true);
    assert_eq!(now, committed);
    assert!(changes.is_empty());
}

#[test]
fn a_row_for_a_proof_no_longer_here_is_dropped() {
    let committed = record(&[("proofs/old.prova.lua", &["fabricd"]), ("fixture swarm", &["fabricd"])]);
    let (now, changes) = judge(&committed, &BTreeMap::new(), &BTreeSet::new(), |_| false);
    assert_eq!(now, record(&[("fixture swarm", &["fabricd"])]));
    assert_eq!(changes, vec![Change::Gone { file: "proofs/old.prova.lua".into() }]);
}

#[test]
fn only_a_file_with_passes_alone_and_nothing_unrun_is_whole() {
    let outcomes = BTreeMap::from([
        ("a".to_string(), (3, 0)),
        ("red".to_string(), (2, 1)),
        ("none".to_string(), (0, 0)),
        ("cut".to_string(), (4, 0)),
    ]);
    assert_eq!(whole(&outcomes, &set(&["cut"])), set(&["a"]));
}

#[test]
fn a_record_that_holds_says_nothing_and_one_that_differs_names_the_fix() {
    assert_eq!(said(&[], true), None);
    let first = said(&[], false).unwrap_or_default();
    assert!(first.contains("isn't committed yet"), "{first}");
    let red = said(&[Change::Starts { file: "proofs/a.prova.lua".into(), program: "fabricd".into() }], true)
        .unwrap_or_default();
    assert!(red.contains("proofs/a.prova.lua starts fabricd"), "{red}");
    assert!(red.contains("Commit that file"), "{red}");
}

#[test]
fn a_path_is_said_relative_to_the_root_with_slashes() {
    assert_eq!(relative("/r/proofs/a.prova.lua", Path::new("/r")), "proofs/a.prova.lua");
    assert_eq!(relative("proofs/a.prova.lua", Path::new("/r")), "proofs/a.prova.lua");
}

#[test]
fn a_record_round_trips_and_a_later_schema_is_refused() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("prova-spawns-{}", uuid::Uuid::new_v4().simple()));
    let root = dir.as_path();
    assert_eq!(load(root)?, None);
    let r = record(&[("proofs/a.prova.lua", &["fabricd"])]);
    store(root, &r)?;
    assert_eq!(load(root)?, Some(r));
    std::fs::write(root.join(FILE), r#"{"schema":2,"files":{}}"#).map_err(|e| e.to_string())?;
    let why = load(root).err().unwrap_or_default();
    assert!(why.contains("schema 2"), "{why}");
    std::fs::remove_dir_all(root).map_err(|e| e.to_string())
}

#[test]
fn a_shell_line_skips_env_and_exec_before_its_program() {
    assert_eq!(of_shell_line("env FOO=1 fabricd run").as_deref(), Some("fabricd"));
    assert_eq!(of_shell_line("exec ./bin/fabricd").as_deref(), Some("fabricd"));
    assert_eq!(of_shell_line("exec env A=b /opt/fabricd").as_deref(), Some("fabricd"));
}

#[test]
fn a_committed_fixture_row_is_judged_only_by_a_run_of_every_file() {
    let committed = record(&[("fixture swarm", &["fabricd"]), ("proofs/a.prova.lua", &["fabricd"])]);
    let seen = BTreeMap::from([("fixture other".to_string(), set(&["fabricd"]))]);
    // Every file, none partial: the fixture the run never saw start one is judged, and so says it no longer does.
    assert_eq!(fixtures_judged(&committed, &seen, true, &BTreeSet::new()), set(&["fixture other", "fixture swarm"]));
    // Some files named, or one left partly unrun: only the fixtures it saw are judged, and the rest keep their rows.
    assert_eq!(fixtures_judged(&committed, &seen, false, &BTreeSet::new()), set(&["fixture other"]));
    assert_eq!(fixtures_judged(&committed, &seen, true, &set(&["proofs/a.prova.lua"])), BTreeSet::new());
    let judged = fixtures_judged(&committed, &seen, true, &BTreeSet::new());
    let (_, changes) = judge(&committed, &seen, &judged, |_| true);
    assert!(
        changes.contains(&Change::NoLonger { file: "fixture swarm".into(), program: "fabricd".into() }),
        "{changes:?}"
    );
}
