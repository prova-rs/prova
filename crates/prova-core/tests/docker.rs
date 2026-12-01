use std::path::PathBuf;

mod common;

/// The `docker` module + `requires` gating together. Where docker is reachable, the two tests run
/// a real container (traefik/whoami), map a random host port, wait for readiness, and probe it over
/// HTTP. Where docker is absent, `requires = { "docker" }` skips them — and the container fixture,
/// being lazy, never starts. Either way, nothing fails: graceful degradation.
#[test]
fn docker_module_runs_a_container_or_skips_gracefully() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/docker.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(4);
}
