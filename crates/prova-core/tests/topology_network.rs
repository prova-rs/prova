use std::path::PathBuf;

mod common;

/// The networked-topology convenience proof: a `prova.topology` factory exposes an ambient managed
/// docker network on `ctx.network` (created lazily, scope-managed), and a `prova.containerized`
/// resource provisioned in that factory auto-joins it aliased by its recipe name — no
/// `docker.network()` call and no `network`/`alias` opts authored. The real bar is a sibling probe
/// reaching the resource by its auto-alias over the auto-network. Runs where docker is present,
/// skips (never fails) where it is absent.
#[test]
fn topology_network_convenience_runs_or_skips_gracefully() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/topology_network.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(1);
}
