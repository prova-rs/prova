//! A topology holder leaves with its claim (docs/design/agent-ergonomics.md#a-holder-leaves-with-its-claim).
//!
//! A holder used to stop only on a signal. Its starter is often a test whose drop guard runs `prova down`,
//! and a killed test runs no drop: the holder, detached and reparented to launchd or init, held its
//! topology for days with its project directory deleted under it and nothing left to signal it. The run
//! record IS the claim, so the holder reads it: once it has seen its own, a record gone, or one naming
//! another holder, releases it. An unreadable record keeps it holding, the fail-open reading every guard
//! here takes (something may be held), and a claim never seen (its write failed) never releases.

use std::time::Duration;

use crate::home::Home;
use crate::runstate::{self, Held};

/// How often the holder reads its record. A release is a cleanup, never a race against a user.
pub(super) const EVERY: Duration = Duration::from_secs(5);

/// What one read of the record decides. Pure.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Step {
    Hold,
    Release(String),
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
            Held::Record(rec) if self.seen => Step::Release(format!("its run record now names pid {}", rec.pid)),
            Held::Absent if self.seen => Step::Release("its run record is gone".to_string()),
            Held::Record(_) | Held::Absent | Held::Unreadable(_) => Step::Hold,
        }
    }
}

/// Resolves when this holder's claim on `name` is gone, saying why: the record read every [`EVERY`]
/// on the run's clock.
pub(super) async fn released(clock: prova_clock::Clock, home: Home, name: String) -> String {
    let ours = std::process::id();
    let mut claim = Claim::default();
    loop {
        if let Step::Release(why) = claim.read(&runstate::read(&home, &name), ours) {
            return why;
        }
        clock.sleep_async(EVERY).await;
    }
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
    fn a_holder_releases_when_its_record_names_another() {
        let mut claim = Claim::default();
        assert_eq!(claim.read(&rec(7), 7), Step::Hold);
        assert_eq!(claim.read(&rec(9), 7), Step::Release("its run record now names pid 9".into()));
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
