//! `prova tests falsify --patch` (RunConfig::planted): the planted defect is the falsifier, so EVERY
//! selected leaf is falsifiable and inverts through the one inversion the Lua falsifiers use — red
//! under the plant is the pass, green is vacuous — and a leaf's own `falsified_by` never runs beside it.

use std::path::PathBuf;

use prova_core::{run_path_with, Event, Outcome, Reporter, RunConfig};

#[derive(Default)]
struct Verdicts(Vec<(String, Outcome, Option<String>)>);

impl Reporter for Verdicts {
    fn event(&mut self, event: &Event) {
        if let Event::NodeFinished { path, outcome, message, .. } = event {
            self.0.push((path.to_string(), *outcome, message.map(str::to_string)));
        }
    }
}

fn run(config: &RunConfig) -> Verdicts {
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/falsify_planted.lua");
    let mut verdicts = Verdicts::default();
    run_path_with(&file, &mut verdicts, config).expect("ran");
    verdicts
}

fn verdict<'a>(v: &'a Verdicts, name: &str) -> &'a (String, Outcome, Option<String>) {
    v.0.iter().find(|(p, ..)| p.contains(name)).unwrap_or_else(|| panic!("{name} ran: {:?}", v.0))
}

#[test]
fn under_a_plant_every_selected_leaf_inverts_and_no_lua_falsifier_runs() {
    let v = run(&RunConfig::default().with_falsify(true).with_planted(true));
    assert_eq!(v.0.len(), 3, "every leaf is falsifiable under a plant: {:?}", v.0);
    assert_eq!(verdict(&v, "goes red").1, Outcome::Passed, "red under the plant is the pass");
    let (_, outcome, message) = verdict(&v, "survives");
    assert_eq!(*outcome, Outcome::Failed);
    assert!(message.as_deref().unwrap_or_default().starts_with("vacuous"), "{message:?}");
    let (_, outcome, message) = verdict(&v, "its own falsifier");
    assert_eq!(*outcome, Outcome::Failed);
    assert!(!message.as_deref().unwrap_or_default().contains("falsifier raised"), "the Lua falsifier ran: {message:?}");
}

#[test]
fn without_a_plant_falsify_still_selects_only_declared_falsifiers() {
    let v = run(&RunConfig::default().with_falsify(true));
    assert_eq!(v.0.len(), 1, "{:?}", v.0);
    assert!(verdict(&v, "its own falsifier").2.as_deref().unwrap_or_default().contains("falsifier raised"));
}
