use std::path::PathBuf;

use prova_core::ledger::Infra;
use prova_core::model::event_to_json;
use prova_core::{run_path, Event, Outcome, Reporter};

mod common;

fn docker_available() -> bool {
    prova_core::docker_runs_linux_containers()
}

/// One node's finish, as the engine emitted it and as the gate JSON spells it.
struct Finish {
    path: String,
    outcome: Outcome,
    message: Option<String>,
    infra: Option<Infra>,
    json: serde_json::Value,
}

#[derive(Default)]
struct Finishes(Vec<Finish>);

impl Reporter for Finishes {
    fn event(&mut self, event: &Event) {
        if let Event::NodeFinished { path, outcome, message, infra, .. } = event {
            self.0.push(Finish {
                path: path.to_string(),
                outcome: *outcome,
                message: message.map(str::to_string),
                infra: infra.cloned(),
                json: event_to_json(event),
            });
        }
    }
}

/// A container docker answered for but that never readied within its bound is INFRA, by type: its node
/// carries prova's infra cause (kind `docker-not-ready`), the gate JSON says `cause: "infra"`, and the
/// message names the container, the image and the bound. A container that readies passes as ever.
/// Skips where docker is absent (the engine's own probe decides).
#[test]
fn a_readiness_timeout_is_infra_and_a_ready_container_passes() {
    let _docker = common::docker_guard();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/docker_not_ready_infra.lua");
    let mut seen = Finishes::default();
    let summary = run_path(&path, &mut seen).unwrap_or_else(|e| panic!("run {}: {e}", path.display()));

    if !docker_available() {
        assert_eq!((summary.skipped, summary.passed, summary.failed), (2, 0, 0));
        return;
    }
    let node = |suffix: &str| -> &Finish {
        seen.0.iter().find(|f| f.path.ends_with(suffix)).unwrap_or_else(|| {
            panic!("no node ending {suffix:?} among {:?}", seen.0.iter().map(|f| &f.path).collect::<Vec<_>>())
        })
    };

    // (a) never ready: the node's cause is infra, by type, with its kind; never an unexplained red.
    let never = node("never ready within its bound");
    let message = never.message.as_deref().unwrap_or_default();
    let Some(infra) = never.infra.as_ref() else {
        panic!("a readiness timeout must carry the infra cause; got {:?}: {message}", never.outcome)
    };
    assert_eq!(infra.kind.as_deref(), Some("docker-not-ready"), "{infra:?}");
    assert!(infra.line.contains("docker.run: container "), "names the container: {infra:?}");
    assert!(infra.line.contains("alpine:3.20"), "names the image: {infra:?}");
    assert!(infra.line.contains("not ready within 3s"), "names the bound: {infra:?}");
    assert!(message.contains("still starting"), "still tails the container's logs: {message}");

    // (c) the gate JSON for that node says infra, by value.
    assert_eq!(never.json["cause"], "infra", "{}", never.json);
    assert_eq!(never.json["infra_kind"], "docker-not-ready", "{}", never.json);

    // (b) a container that readies passes, with no cause.
    let ready = node("readies within its bound");
    assert_eq!(ready.outcome, Outcome::Passed, "{:?}", ready.message);
    assert!(ready.infra.is_none() && ready.json["cause"].is_null(), "{}", ready.json);

    // Counted the way prova counts every infra node (a failure whose cause is infra): it is the only one.
    assert_eq!((summary.passed, summary.failed, summary.skipped), (1, 1, 0));
}
