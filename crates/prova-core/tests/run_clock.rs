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

/// The runner's bound (`PROVA_RUN_ENDS_AT`, a wall moment) is read on the handed clock's wall: the hand starts at a
/// known wall and the runner ends the run 10 s after it, so the row's time left is 10, sooner than its own 30. A hand
/// at the epoch couldn't say this (any real moment is decades past it, so never the sooner). RED with the runner's
/// bound read on the system's wall: that moment is long past, so its time left is 0.
#[test]
fn the_runners_bound_is_read_on_the_handed_clocks_wall() {
    const STARTS: i64 = 1_000_000;
    // SAFETY of the process environment: nextest runs each test in its own process.
    std::env::set_var("PROVA_RUN_ENDS_AT", (STARTS + 10).to_string());
    let hand = ManualClock::starting_at_unix_secs(STARTS);
    let config = RunConfig::new(1).with_clock(hand.clock());
    let summary =
        run_path_with(&testdata("run_clock_runner.lua"), &mut NullReporter, &config).expect("run run_clock_runner.lua");
    assert_eq!((summary.passed, summary.failed), (1, 0), "the runner's bound was read on the handed wall");
}
