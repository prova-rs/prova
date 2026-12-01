use std::path::PathBuf;

mod common;

/// The networked-topologies proof: a user-defined Docker network, a container joined to it with a
/// stable alias while staying dual-homed on a published host port, and — the real bar — a sibling
/// container reaching it by that alias over the network's embedded DNS. Where docker is reachable
/// the proof runs for real; where it is absent, `requires = { "docker" }` skips it. Either way,
/// nothing fails: graceful degradation.
#[test]
fn docker_network_proof_runs_or_skips_gracefully() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/docker_network.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(1);
}
