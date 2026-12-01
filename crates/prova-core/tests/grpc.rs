use std::path::PathBuf;

mod common;

/// The native `grpc` module against a REAL reflection-enabled server (moul/grpcbin) in an ephemeral
/// container — no `grpcurl` binary, no `.proto` files. Runs for real where docker is present, skips
/// (via `requires`) where it is absent. Either way, nothing fails.
#[test]
fn grpc_module_calls_real_server_or_skips() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/grpc.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(3);
}
