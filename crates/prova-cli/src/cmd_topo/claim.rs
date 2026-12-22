//! A topology holder leaves with its claim (docs/design/agent-ergonomics.md#a-holder-leaves-with-its-claim).
//!
//! A holder used to stop only on a signal. Its starter is often a test whose drop guard runs `prova down`,
//! and a killed test runs no drop: the holder, detached and reparented to launchd or init, held its
//! topology for days with its project directory deleted under it and nothing left to signal it. The run
//! record IS the claim, so the holder reads it: once it has seen its own, a record gone releases it and
//! it tears down, and one naming another holder yields: it leaves the topology, its record and its
//! resources to that holder, since a factory names what it makes after its topology. An unreadable record
//! keeps it holding, the fail-open reading every guard here takes (something may be held), and a claim
//! never seen (its write failed) never releases.

use std::time::Duration;

use prova_core::Released;

use crate::home::Home;
use crate::runstate::{self, Held};

/// How often the holder reads its record. A release is a cleanup, never a race against a user.
pub(super) const EVERY: Duration = Duration::from_secs(5);

/// What one read of the record decides. Pure.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Hold,
    /// Its claim is gone: tear down, as a signal would.
    Release(String),
    /// Another holder holds the name now: leave its record and the resources named for it to that holder.
    Yield(String),
}

/// The holder's knowledge of its claim: whether it has seen its own record yet. Pure: each read is
/// handed in.
#[derive(Debug, Default)]
pub(super) struct Claim {
    seen: bool,
}

impl Claim {
    /// Judge one read of the record, for the holder whose pid is `ours`.
    pub(super) fn read(&mut self, held: &Held, ours: u32) -> Step {
        match held {
            Held::Record(rec) if rec.pid == ours => {
                self.seen = true;
                Step::Hold
            }
            Held::Record(rec) if self.seen => Step::Yield(format!("its run record now names pid {}", rec.pid)),
            Held::Absent if self.seen => Step::Release("its run record is gone".to_string()),
            Held::Record(_) | Held::Absent | Held::Unreadable(_) => Step::Hold,
        }
    }
}

/// Resolves when this holder's claim on `name` is gone, saying why and whether its teardown is still its
/// own: the record read every [`EVERY`] on the run's clock.
pub(super) async fn released(clock: prova_clock::Clock, home: Home, name: String) -> Released {
    let ours = std::process::id();
    let mut claim = Claim::default();
    loop {
        match claim.read(&runstate::read(&home, &name), ours) {
            Step::Hold => {}
            Step::Release(why) => return Released { why, teardown: true },
            Step::Yield(why) => return Released { why, teardown: false },
        }
        clock.sleep_async(EVERY).await;
    }
}

/// Whether the record at `held` is this holder's, so its leaving may remove it: only one naming `ours`.
/// Another holder's is left, or its next read finds its claim gone and it leaves too; an unreadable one
/// is left as every guard here leaves it. Pure.
pub(super) fn ours_to_remove(held: &Held, ours: u32) -> bool {
    matches!(held, Held::Record(rec) if rec.pid == ours)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(pid: u32) -> Held {
        Held::Record(Box::new(runstate::Record {
            name: "t".into(),
            pid,
            started_at: 0,
            status: runstate::Status::Ready,
            endpoints: Vec::new(),
            value: serde_json::Value::Null,
            shown: serde_json::Value::Null,
        }))
    }

    #[test]
    fn a_holder_releases_once_the_record_it_saw_is_gone() {
        let mut claim = Claim::default();
        assert_eq!(claim.read(&rec(7), 7), Step::Hold);
        assert_eq!(claim.read(&Held::Absent, 7), Step::Release("its run record is gone".into()));
    }

    #[test]
    fn a_holder_yields_when_its_record_names_another() {
        let mut claim = Claim::default();
        assert_eq!(claim.read(&rec(7), 7), Step::Hold);
        assert_eq!(claim.read(&rec(9), 7), Step::Yield("its run record now names pid 9".into()));
    }

    /// A holder leaving removes only its own record: another holder's, removed, would read as its claim
    /// gone and take it down too. Red with an unconditional remove.
    #[test]
    fn a_holder_removes_only_its_own_record() {
        assert!(ours_to_remove(&rec(7), 7));
        assert!(!ours_to_remove(&rec(9), 7), "another holder's record stays");
        assert!(!ours_to_remove(&Held::Absent, 7));
        assert!(!ours_to_remove(&Held::Unreadable("torn".into()), 7), "an unreadable one is left");
    }

    #[test]
    fn a_claim_never_seen_never_releases() {
        let mut claim = Claim::default();
        assert_eq!(claim.read(&Held::Absent, 7), Step::Hold);
        assert_eq!(claim.read(&rec(9), 7), Step::Hold);
    }

    #[test]
    fn an_unreadable_record_keeps_the_holder_holding() {
        let mut claim = Claim::default();
        assert_eq!(claim.read(&rec(7), 7), Step::Hold);
        assert_eq!(claim.read(&Held::Unreadable("torn".into()), 7), Step::Hold);
    }
}
