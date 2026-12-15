use std::path::PathBuf;
use std::time::Duration;

use prova_clock::ManualClock;
use prova_core::{run_path_with, NullReporter, RunConfig};

fn testdata(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata").join(name)
}

/// A run handed a manual clock reads every time from it: the row's time left is its whole bound after a real
/// sleep, and the run's duration is none, because the hand never moved.
#[test]
fn a_run_reads_its_time_from_the_clock_it_was_handed() {
    let hand = ManualClock::new();
    let config = RunConfig::new(1).with_clock(hand.clock());
    let summary = run_path_with(&testdata("run_clock.lua"), &mut NullReporter, &config).expect("run run_clock.lua");
    assert_eq!((summary.passed, summary.failed), (1, 0), "the row read its bound on the handed clock");
    assert_eq!(summary.duration, Duration::ZERO, "the run is timed on the handed clock");
}
