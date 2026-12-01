use std::path::PathBuf;

mod common;

/// The resource-vantage proof: a `prova.containerized` resource joined to a network with an alias
/// exposes a second addressing vantage — `resource.network = { url, host, port, alias }` (the
/// alias plus container port an in-network SUT uses) alongside the host vantage (the mapped port
/// the test runner uses). The real bar is a sibling container reaching the resource via `network.host`/`port`
/// over embedded DNS. Runs where docker is present, skips (never fails) where it is absent.
#[test]
fn containerized_network_vantage_runs_or_skips_gracefully() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/containerized_network.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(1);
}
