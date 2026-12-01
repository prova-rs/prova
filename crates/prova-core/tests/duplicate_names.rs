//! A test's full name is its identity — selection (`--node`), reuse, the flake ledger and every
//! report key on it — so a second test with the same full name in ONE collection is refused at
//! registration, never silently collected beside the first (ergon:E/prova-duplicate-test-name).

use std::path::PathBuf;

use prova_core::{hold_topology, run_path, NullReporter, RunConfig, Selection};

fn testdata(file: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata").join(file)
}

/// Two `prova.test("totals the cart")` under one `describe`: the second is refused, by its full
/// name, naming the parent and BOTH declaration sites, with the fix.
#[test]
fn a_second_test_with_the_same_full_name_under_one_parent_is_refused() {
    let err = run_path(&testdata("duplicate_same_parent.lua"), &mut NullReporter)
        .expect_err("a duplicate full name must fail collection");
    let msg = err.to_string();
    assert!(
        msg.contains("test \"duplicate_same_parent › checkout › totals the cart\" is already registered"),
        "the refusal names the full name, got: {msg}"
    );
    assert!(msg.contains("under \"duplicate_same_parent › checkout\""), "…and the parent, got: {msg}");
    assert!(msg.contains("duplicate_same_parent.lua:3"), "…and where the first was declared, got: {msg}");
    assert!(msg.contains("duplicate_same_parent.lua:4"), "…and where this one is, got: {msg}");
    assert!(msg.contains("give it a distinct title"), "…and the fix, got: {msg}");
}

/// The same title under different parents (root, a `describe`, a `group`, a builder `describe`)
/// is four distinct full names — collected and run, never refused.
#[test]
fn the_same_title_under_different_parents_is_not_a_duplicate() {
    let summary = run_path(&testdata("duplicate_different_parents.lua"), &mut NullReporter)
        .expect("distinct parents make distinct full names");
    assert_eq!(summary.passed, 4, "all four run");
    assert_eq!(summary.failed, 0);
}

/// A `test_each` whose template names two cases alike collides with itself; the refusal says how
/// a case's name is made, so the fix (a placeholder that differs per case) is one edit.
#[test]
fn a_test_each_naming_two_cases_alike_is_refused_with_its_teaching() {
    let err = run_path(&testdata("duplicate_test_each.lua"), &mut NullReporter)
        .expect_err("two test_each cases with one rendered name must fail collection");
    let msg = err.to_string();
    assert!(
        msg.contains("test \"duplicate_test_each › parses csv\" is already registered"),
        "the refusal names the rendered case name, got: {msg}"
    );
    assert!(msg.contains("test_each names each case"), "…and teaches how case names are made, got: {msg}");
}

/// A warm re-run re-collects the same file into the SAME Lua state, run after run. The registry
/// lives in the collection being built, so the second collection never sees the first's names.
#[test]
fn a_warm_re_collection_of_the_same_file_is_not_refused() {
    let files = vec![testdata("duplicate_warm.lua")];
    let held = hold_topology(&files, "dupwarm", &RunConfig::default()).expect("the topology holds");
    for round in 1..=3 {
        let summary = held
            .run_warm(&files, &Selection::default(), &mut NullReporter)
            .unwrap_or_else(|e| panic!("warm round {round} re-collects without a duplicate refusal: {e}"));
        assert_eq!(summary.passed, 1, "round {round} runs the one test");
    }
    held.teardown();
}
