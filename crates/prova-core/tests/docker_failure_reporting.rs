use std::path::PathBuf;

mod common;

/// The failure-reporting proof: a container that exits is diagnosed immediately (exit code + its own
/// logs) rather than waited out, while a container that is merely slow still gets its whole budget.
/// Where docker is reachable the proof runs for real; where it is absent it skips. Either way,
/// nothing fails.
#[test]
fn docker_failure_reporting_proof_runs_or_skips_gracefully() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/docker_failure_reporting.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(2);
}
