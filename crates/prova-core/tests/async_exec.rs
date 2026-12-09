use std::path::PathBuf;

use prova_core::{run_path_with, NullReporter, RunConfig};

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name)
}

#[test]
fn async_bodies_run_concurrently_and_time_out() {
    let mut reporter = NullReporter;
    let summary = run_path_with(&testdata("async.lua"), &mut reporter, &RunConfig::new(8)).expect("run async.lua");

    // The two sleepers meet at a barrier, so both passing proves they overlapped (a sequential
    // schedule leaves the first waiting alone until its barrier times out); the over-budget test is
    // cancelled → failed. Nothing here reads the wall clock (rule 3).
    assert_eq!(summary.passed, 2, "passed: the two bodies met at the barrier");
    assert_eq!(summary.failed, 1, "failed (timeout)");
    assert_eq!(summary.skipped, 0, "skipped");
}
