//! Ending what a run left (docs/design/manifest.md#a-run-ends-what-it-started): the decision, from each look at the host
//! and the time handed in. Its host ([`super::end_line`]) reads, signals and sleeps.
//!
//! - **Asked first, then ended.** Each survivor is sent TERM once, so it may run its own teardown. Whatever still runs
//!   [`KILL_AFTER`] later is sent KILL, and whatever runs [`GIVE_UP_AFTER`] after the first look is said by name, never
//!   waited on for good.
//! - **Each look is the whole line again.** A survivor's child born since the last look is of the line too and is asked
//!   in turn, so a parent that forks as it dies leaves nothing behind it.
//! - **Each signal is for one identity.** An act names the pid and the [`super::Proc::id`] it was found under; the host
//!   sends it only while that pid is still that process, so a pid given to a stranger is never signalled (rule 16).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use prova_clock::Mono;

use super::Survivor;

/// How long a survivor has to end once it is asked (TERM) before it is ended (KILL).
pub(crate) const KILL_AFTER: Duration = Duration::from_secs(5);
/// How long after the first look whatever still runs is said by name: past a KILL, only a process the kernel can't
/// end yet (one in uninterruptible I/O) is left.
pub(crate) const GIVE_UP_AFTER: Duration = Duration::from_secs(8);

/// A signal for one process, by its pid and the identity it was found under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Term { pid: i32, id: u64 },
    Kill { pid: i32, id: u64 },
}

/// What one look comes to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// Send these (perhaps none), then look again.
    Signal(Vec<Act>),
    /// Nothing of the line runs: `ended` were asked or ended by this run's end, in the order first found.
    Ended { ended: Vec<Survivor> },
    /// These still ran at the bound, beside those that ended.
    Left { ended: Vec<Survivor>, left: Vec<Survivor> },
    /// The host wouldn't say, so whether anything is left isn't known: never "nothing".
    Unread { ended: Vec<Survivor>, why: String },
}

/// The end of one line, from its first look.
#[derive(Debug)]
pub(crate) struct Ending {
    began: Mono,
    /// Each survivor asked, by identity, with when it was asked.
    asked: BTreeMap<u64, (Survivor, Mono)>,
    /// The order each was first found in, so what is said reads as it happened.
    order: Vec<u64>,
    killed: BTreeSet<u64>,
}

impl Ending {
    pub(crate) fn new(now: Mono) -> Self {
        Ending { began: now, asked: BTreeMap::new(), order: Vec::new(), killed: BTreeSet::new() }
    }

    fn gone(&self, found: &[Survivor]) -> Vec<Survivor> {
        let still: BTreeSet<u64> = found.iter().map(|s| s.id).collect();
        self.order
            .iter()
            .filter(|id| !still.contains(id))
            .filter_map(|id| Some(self.asked.get(id)?.0.clone()))
            .collect()
    }

    /// Decide from `found`, the line as the host read it now.
    pub(crate) fn look(&mut self, found: Result<Vec<Survivor>, String>, now: Mono) -> Then {
        let found = match found {
            Ok(found) => found,
            Err(why) => return Then::Unread { ended: self.gone(&[]), why },
        };
        if found.is_empty() {
            return Then::Ended { ended: self.gone(&[]) };
        }
        if now.saturating_since(self.began) >= GIVE_UP_AFTER {
            return Then::Left { ended: self.gone(&found), left: found };
        }
        let mut acts = Vec::new();
        for s in &found {
            match self.asked.get(&s.id) {
                None => {
                    self.asked.insert(s.id, (s.clone(), now));
                    self.order.push(s.id);
                    acts.push(Act::Term { pid: s.pid, id: s.id });
                }
                Some((_, at)) if now.saturating_since(*at) >= KILL_AFTER && self.killed.insert(s.id) => {
                    acts.push(Act::Kill { pid: s.pid, id: s.id });
                }
                Some(_) => {}
            }
        }
        Then::Signal(acts)
    }
}

#[cfg(test)]
#[path = "end_tests.rs"]
mod tests;
