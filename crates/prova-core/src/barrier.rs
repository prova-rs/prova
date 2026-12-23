//! `prova.barrier(token, parties, opts?)` — proving two things were in flight AT ONCE.
//!
//! **Why this is a primitive and not a recipe.** A proof that asserts concurrency had exactly three
//! tools before this: `prova.sleep`, `prova.retry`, and the locks — and the locks SERIALIZE, which
//! is the opposite. So "my service handles two concurrent requests" was written by starting both,
//! sleeping, and comparing timestamps. That assertion is a vacuous-proof generator in both
//! directions: it fails when a loaded host simply did not schedule the second unit inside the
//! sleep window (measured twice in one night on prova's own suite), and it PASSES when the sleeps
//! are long enough to overlap even though the system serialized. Either way what is being measured
//! is timing luck, not the property.
//!
//! **A barrier turns the observation into a precondition.** Reaching the far side is itself proof
//! that `parties` participants were simultaneously inside it — there is no window to get lucky
//! with, and nothing to compare afterwards. That is the same move as making a decoded array carry
//! its own array-ness: the wrong state stops being representable rather than being detected.
//!
//! **Its participants are one run's, so it is kept in the process.** The workers of a run are threads of one process,
//! each with its own Lua state. The barriers open now are one table under one mutex: a run that died left nothing for the
//! next to read, and it is the same on every platform. (It was a file beside the locks, named by the process's id, so
//! never shared with another process either; on Windows, where a file lock does nothing yet, two arrivals at once could
//! lose one.)
//!
//! **A barrier makes its participants one atomic selection unit.** Selecting some of them — `-k`,
//! `--node`, `--last-failed` — leaves the rest waiting for parties that were never going to run.
//! That is not a defect to design away (the runtime cannot know who will call a barrier until they
//! do), but it IS the most likely cause in practice, so the timeout says so first. It is also the
//! reason to reach for a barrier only when concurrency is the property under proof: it couples
//! units that `prova.group` otherwise keeps independent by design.
//!
//! **Failure is loud and names the shortfall.** A barrier that times out reports how many arrived
//! of how many expected, because the two reasons it happens want different fixes: the system under
//! test serialized when it should not have, or the suite cannot run them concurrently at all
//! (`-j 1`, or both units holding one exclusive lock). A hang would report neither.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a participant waits for the others before calling it serialized.
///
/// A default rather than a required argument, matching `prova.retry` and `http.wait_for`: the
/// number is a patience, and every caller having to invent one adds ceremony without adding
/// judgement. What matters for safety is that it is BOUNDED — there is no spelling of `barrier`
/// that waits forever, so a missing participant costs a bounded failure rather than a hung run.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// The round waiting on a token now. A token is used again and again, and a round that ended says nothing of the next, so
/// each has a name of its own.
#[derive(Clone, Copy, Debug)]
struct Round {
    id: u64,
    inside: u64,
}

/// Every token with somebody inside, and the id the next round takes.
#[derive(Debug, Default)]
struct Open {
    rounds: HashMap<String, Round>,
    next: u64,
}

impl Open {
    /// Count one in: its round, and its position there. The last party ends the round as it comes, so the next arrival
    /// starts a round of its own and one still waiting finds its round gone.
    fn enter(&mut self, token: &str, parties: u64) -> (u64, u64) {
        let (id, position) = match self.rounds.get(token) {
            Some(round) => (round.id, round.inside + 1),
            None => {
                self.next += 1;
                (self.next, 1)
            }
        };
        if position < parties {
            self.rounds.insert(token.to_owned(), Round { id, inside: position });
        } else {
            self.rounds.remove(token);
        }
        (id, position)
    }

    /// Is round `id` still waiting for a party?
    fn waits(&self, token: &str, id: u64) -> bool {
        self.rounds.get(token).is_some_and(|round| round.id == id)
    }

    /// Take one arrival of round `id` back, saying how many were inside, that one included. `None`: the round has ended,
    /// so its participants met, and whatever waits on the token now is another round's.
    fn leave(&mut self, token: &str, id: u64) -> Option<u64> {
        let round = self.rounds.get_mut(token).filter(|round| round.id == id)?;
        let inside = round.inside;
        round.inside -= 1;
        if round.inside == 0 {
            self.rounds.remove(token);
        }
        Some(inside)
    }
}

static OPEN: LazyLock<Mutex<Open>> = LazyLock::new(Mutex::default);

/// The table, whole whatever a thread that held it did: each change above is one step, with nothing that can panic in it.
fn open() -> MutexGuard<'static, Open> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a completed wait reports back.
#[derive(Debug)]
pub struct Arrival {
    /// This participant's 1-based arrival order among those inside as it came — so a proof can assert on WHO
    /// got there first when that matters, and so the first arrival can do one-time setup.
    pub position: u64,
    /// How long this participant waited for the rest.
    pub waited: Duration,
}

/// One participant inside a barrier: counted from [`join`] until the barrier completes or it leaves.
///
/// **Leaving takes its arrival back, however it leaves.** A participant that gave up is not there to be met, so one
/// left in the count let a late arrival pass alone: "2 of 2", with nobody else inside, the vacuous pass this primitive
/// exists to make impossible (prova-core's port row, 2026-12-13: a lock held the second reader out until the first had
/// timed out, and the second then passed). Its own bound ([`Inside::give_up`]), a test cancelled at its timeout and an
/// error all end here, through [`Drop`].
#[derive(Debug)]
pub struct Inside {
    token: String,
    round: u64,
    /// Where this participant stood as it arrived, itself included.
    pub position: u64,
}

impl Inside {
    /// Has everyone arrived? Its round ends as the last party comes, so it has once its round no longer waits, whatever
    /// another round on the token does.
    #[must_use]
    pub fn met(&self) -> bool {
        !open().waits(&self.token, self.round)
    }

    /// This participant's bound passed: its arrival is taken back, and how many were inside, itself included, is said.
    /// `None` when the last party arrived before it could leave: they met, so it passes.
    #[must_use]
    pub fn give_up(self) -> Option<u64> {
        let mut inside = self;
        let left = open().leave(&inside.token, inside.round);
        // Left already: the drop that follows takes nothing back a second time (no round has this id).
        inside.round = 0;
        left
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        open().leave(&self.token, self.round);
    }
}

/// Register this participant's arrival: it is [`Inside`] until the barrier completes or it leaves.
///
/// Separate from the waiting so the CALLER chooses how to idle. That is not a style preference:
/// prova's per-worker concurrency is COOPERATIVE — many Lua coroutines on one current-thread
/// runtime — so a barrier that blocks the thread starves the very sibling it is waiting for and
/// deadlocks itself. The Lua binding awaits; a Rust thread blocks. Both drive the same state.
pub fn join(token: &str, parties: u64) -> Result<Inside, String> {
    if parties == 0 {
        return Err("barrier: `parties` must be at least 1".to_string());
    }
    let (round, position) = open().enter(token, parties);
    Ok(Inside { token: token.to_owned(), round, position })
}

/// The message a timed-out participant reports. The two reasons want different fixes, so both are
/// named: the system serialized when it should not have, or this suite cannot run them at once.
pub fn timeout_message(token: &str, parties: u64, arrived: u64, waited: Duration) -> String {
    format!(
        "barrier {token:?}: waited {waited:?} for {parties} participants, {arrived} arrived. \
         Three reasons, and they want different fixes: (1) the other participants were not \
         SELECTED — a barrier makes its participants one atomic unit, so `-k`, `--node` or \
         `--last-failed` that picks some of them leaves the rest waiting alone, and nothing is \
         wrong; (2) this suite cannot run them at once (`-j 1`, a group with `parallel = false`, \
         or both units holding one exclusive lock); (3) the units genuinely did not run \
         concurrently — which IS the finding, if concurrency is what you meant to assert."
    )
}

/// Arrive at `token` and BLOCK until `parties` participants have — for callers on their own
/// thread. Async callers use [`join`] + [`Inside::met`] so they yield instead.
pub fn arrive(token: &str, parties: u64, timeout: Duration) -> Result<Arrival, String> {
    let started = Instant::now();
    let inside = join(token, parties)?;
    let position = inside.position;
    while !inside.met() {
        if started.elapsed() >= timeout {
            return match inside.give_up() {
                None => Ok(Arrival { position, waited: started.elapsed() }),
                Some(n) => Err(timeout_message(token, parties, n, started.elapsed())),
            };
        }
        // Short enough that a barrier costs little once the last party lands, long enough not to
        // spin a core while waiting on a slow neighbour.
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(Arrival { position, waited: started.elapsed() })
}

#[cfg(test)]
mod tests {
    //! The table is the process's and `cargo test` runs these as threads of one, so each row has a token of its own.
    use super::*;

    /// One party is already everyone: the barrier must not block waiting for a second.
    ///
    /// Judged by its bound, never by a clock: with no time to wait, one that had to wait fails, however busy the host.
    #[test]
    fn a_single_party_passes_immediately() {
        assert!(join("solo-met", 1).unwrap().met(), "met as it joins");
        let a = arrive("solo", 1, Duration::ZERO).unwrap();
        assert_eq!(a.position, 1);
    }

    /// The failure that matters: nobody else came. The message has to distinguish the two reasons
    /// — the SUT serialized, or the suite cannot run them at once — because they want different
    /// fixes and a bare timeout points at neither.
    #[test]
    fn a_lone_participant_times_out_and_says_how_many_arrived() {
        let err = arrive("lonely", 2, Duration::from_millis(120)).unwrap_err();
        assert!(err.contains("1 arrived"), "names the shortfall: {err}");
        assert!(err.contains("did not run concurrently"), "names the finding: {err}");
        assert!(err.contains("-j 1"), "…and the other explanation: {err}");
    }

    /// Two real threads, which is the case the primitive exists for: neither can pass until both
    /// are inside, so reaching the far side IS the proof they overlapped.
    #[test]
    fn two_participants_release_each_other() {
        let other = std::thread::spawn(|| arrive("pair", 2, Duration::from_secs(10)).map(|a| a.position));
        let mine = arrive("pair", 2, Duration::from_secs(10)).unwrap();
        let theirs = other.join().unwrap().unwrap();
        let mut seen = [mine.position, theirs];
        seen.sort_unstable();
        assert_eq!(seen, [1, 2], "each got a distinct position");
    }

    /// The bug this primitive nearly shipped WITH: arrivals that outlive their round make every later barrier pass
    /// without anything overlapping — a vacuous pass, from the very thing built to make vacuous passes impossible.
    #[test]
    fn a_completed_barrier_leaves_no_state_to_satisfy_the_next_one() {
        let other = std::thread::spawn(|| arrive("reused", 2, Duration::from_secs(10)));
        arrive("reused", 2, Duration::from_secs(10)).unwrap();
        other.join().unwrap().unwrap();
        assert!(!open().rounds.contains_key("reused"), "completion leaves nothing");
        let err = arrive("reused", 2, Duration::from_millis(120)).unwrap_err();
        assert!(err.contains("1 arrived"), "the next barrier really counts again: {err}");
        assert!(!open().rounds.contains_key("reused"), "nor does one that gave up");
    }

    /// One that gave up is no longer there, so it can't be who the next one met: the late one waits for a party that
    /// comes, and times out alone. RED with the arrival left in the count: the late one passes a barrier nobody else is
    /// in (prova-core's own port row, 2026-12-13: three of its four tests passed).
    #[test]
    fn a_participant_that_gave_up_is_never_who_a_late_one_met() {
        let first = arrive("late", 2, Duration::from_millis(60)).unwrap_err();
        assert!(first.contains("1 arrived"), "{first}");
        let late = arrive("late", 2, Duration::from_millis(60)).expect_err("nobody is there to meet");
        assert!(late.contains("1 arrived"), "only itself: {late}");

        // And the token still works: two that are there together meet.
        let other = std::thread::spawn(|| arrive("late", 2, Duration::from_secs(10)));
        arrive("late", 2, Duration::from_secs(10)).unwrap();
        other.join().unwrap().unwrap();
    }

    /// A wait that is dropped rather than timed out, a test cancelled at its own bound, leaves as one that gave up.
    #[test]
    fn a_participant_dropped_mid_wait_takes_its_arrival_with_it() {
        drop(join("dropped", 2).unwrap());
        let late = arrive("dropped", 2, Duration::from_millis(60)).expect_err("nobody is there to meet");
        assert!(late.contains("1 arrived"), "only itself: {late}");
    }

    /// One of three leaves: the two that stay still wait for a third, and only for one.
    #[test]
    fn the_rest_of_a_round_waits_on_when_one_leaves() {
        let join = || join("three", 3).unwrap();
        let (one, two) = (join(), join());
        assert_eq!(two.give_up(), Some(2), "both were inside");
        let (two, three) = (join(), join());
        assert_eq!((two.position, three.position), (2, 3));
        assert!(one.met() && two.met() && three.met());
    }

    /// The last party came as this one's bound passed: they were inside together, so it passes and takes nothing back.
    #[test]
    fn one_whose_bound_passes_as_the_last_party_comes_has_met_it() {
        let (first, last) = (join("close", 2).unwrap(), join("close", 2).unwrap());
        assert_eq!(first.give_up(), None, "both were inside");
        assert!(last.met(), "and the last one passes");
    }

    /// A round ends as its last party comes, whenever the others look. RED with a count and no round: the token is joined
    /// again before the first one looked, so it read the new round's count as its own, waited on, and took the new
    /// round's arrival away as it gave up.
    #[test]
    fn a_token_joined_again_never_holds_the_round_before() {
        let join = || join("again", 2).unwrap();
        let (slow, last) = (join(), join());
        assert_eq!((slow.position, last.position), (1, 2));
        let next = join();
        assert_eq!(next.position, 1, "a round of its own");
        assert!(slow.met(), "the round it was in ended");
        assert!(!next.met(), "and the next one still waits");
        assert_eq!(slow.give_up(), None, "it met its party, so it takes nothing back");
        drop(last);
        assert_eq!(join().position, 2, "the next round still counts the one waiting in it");
        assert!(next.met());
    }

    /// Many rounds on one token, with every party on a thread of its own: each round lets its own two out, and none is
    /// ever left waiting by another round's arrivals.
    #[test]
    fn rounds_on_one_token_follow_each_other() {
        let run =
            || std::thread::spawn(|| (0..200).try_for_each(|_| arrive("rounds", 2, Duration::from_secs(20)).map(drop)));
        let (one, two) = (run(), run());
        assert_eq!((one.join().unwrap(), two.join().unwrap()), (Ok(()), Ok(())));
    }

    #[test]
    fn zero_parties_is_refused_rather_than_hanging() {
        assert!(arrive("nobody", 0, Duration::from_millis(50)).unwrap_err().contains("at least 1"));
    }
}
