use std::path::PathBuf;

mod common;

/// The image-build primitive proof: `docker.build{ context, dockerfile?, tag?, buildargs? }` turns a
/// Dockerfile into a real local image that `docker.run{ image = … }` then runs like any pulled one.
/// The bar is that the built image RUNS and carries what the Dockerfile put in it (the context was
/// sent; build args were applied), that a nested dockerfile path resolves `COPY` against the context
/// root, and that a failing build RAISES with the builder's own log rather than handing back a ref to
/// an image that does not exist. Runs where docker is present, skips (never fails) where it is absent.
#[test]
fn docker_build_proof_runs_or_skips_gracefully() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/docker_build.lua");
    common::run_docker_proof(&path).assert_ran_or_skipped(3);
}
