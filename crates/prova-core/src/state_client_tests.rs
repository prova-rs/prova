//! Rows for the client machine ([`super::Machine`]): the walk over event orders, rule 5's read back,
//! the outage outbox, and the unconfigured machine.

use std::collections::{BTreeSet, VecDeque};

use super::*;

const B: Bounds = Bounds { reply: 10, probe: 5, probe_max: 40 };

fn id(s: &str) -> Id {
    s.to_string()
}

/// A machine dialled and following, with nothing queued.
fn following() -> Machine {
    let mut m = Machine::new(0, B);
    assert!(m.handle(0, Event::Opened).is_empty());
    m
}

/// A configured service that went unanswered at the dial: `Local`, said once.
fn local() -> Machine {
    let mut m = Machine::new(0, B);
    assert_eq!(m.handle(1, Event::ServiceDown), [Action::SayLocal]);
    m
}

/// An unanswered append is read back by value: its own bytes there mean it landed.
#[test]
fn an_unanswered_append_that_reads_back_own_bytes_landed() {
    let mut m = following();
    assert_eq!(m.handle(1, Event::Queued { id: id("a"), unsent: false }), [Action::Send(id("a"))]);
    assert_eq!(m.handle(2, Event::AppendUnanswered), [Action::ReadBack(id("a"))]);
    assert!(matches!(m.state(), State::Unclear { .. }));
    assert_eq!(m.handle(3, Event::ReadBack(Found::Own)), [Action::MarkSent(id("a"))]);
    assert_eq!(m.state(), &State::Following { in_flight: None });
    assert!(m.owed().is_empty());
}

/// An unanswered append that reads back absent is sent again, and only then.
#[test]
fn an_unanswered_append_that_reads_back_absent_is_resent() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    // The reply deadline passing is the same as no answer.
    assert_eq!(m.deadline(), Some(1 + B.reply));
    assert_eq!(m.handle(1 + B.reply, Event::Due), [Action::ReadBack(id("a"))]);
    assert_eq!(m.handle(12, Event::ReadBack(Found::Absent)), [Action::Resend(id("a"))]);
    assert_eq!(m.handle(13, Event::Appended { ok: true }), [Action::MarkSent(id("a"))]);
    assert!(m.owed().is_empty());
}

/// An unanswered append whose key holds another writer's bytes is lost, by name, and the next write
/// goes on.
#[test]
fn an_unanswered_append_that_reads_back_another_record_is_lost_by_name() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    m.handle(2, Event::Queued { id: id("b"), unsent: false });
    m.handle(3, Event::AppendUnanswered);
    assert_eq!(m.handle(4, Event::ReadBack(Found::Other)), [Action::Lost(id("a")), Action::Send(id("b"))]);
    // A read back that is never answered settles nothing: the write stays owed.
    m.handle(5, Event::AppendUnanswered);
    let acts = m.handle(5 + B.reply, Event::Due);
    assert!(acts.contains(&Action::MarkUnsent(id("b"))), "{acts:?}");
    assert_eq!(m.owed(), [id("b")]);
}

/// Put-once: a send answered "another record holds this key" (ALREADY_EXISTS) is read back by value,
/// never sent again: the write's own bytes there settle it as sent, other bytes are a conflict, said by
/// name, and the next write goes on.
#[test]
fn a_conflict_answer_is_read_back_and_settled_never_resent() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    m.handle(2, Event::Queued { id: id("b"), unsent: false });
    assert_eq!(m.handle(3, Event::Conflict), [Action::ReadBack(id("a"))]);
    assert!(matches!(m.state(), State::Unclear { .. }));
    assert_eq!(m.handle(4, Event::ReadBack(Found::Other)), [Action::Lost(id("a")), Action::Send(id("b"))]);
    assert_eq!(m.handle(5, Event::Conflict), [Action::ReadBack(id("b"))]);
    assert_eq!(m.handle(6, Event::ReadBack(Found::Own)), [Action::MarkSent(id("b"))], "same bytes: settled");
    assert!(m.owed().is_empty());
}

/// A conflict answer whose read back finds nothing (a service that says a record holds the key and
/// holds none) is resent only within [`MAX_RESENDS`], then refused by name: never a retry loop.
#[test]
fn a_conflict_that_reads_back_absent_is_bounded() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    let mut t = 2;
    let mut refused = false;
    for _ in 0..=MAX_RESENDS + 1 {
        assert_eq!(m.handle(t, Event::Conflict), [Action::ReadBack(id("a"))]);
        let acts = m.handle(t + 1, Event::ReadBack(Found::Absent));
        m.check().unwrap();
        if acts == [Action::Refused(id("a"))] {
            refused = true;
            break;
        }
        assert_eq!(acts, [Action::Resend(id("a"))]);
        t += 2;
    }
    assert!(refused && m.owed().is_empty(), "refused by name within the bound");
}

/// A read back the service answers "past retention" settles the write, said once by name, and it is
/// never sent again: whether it was sent unanswered, recovered unsent, or answered and confirmed.
#[test]
fn a_read_back_past_retention_settles_and_is_never_resent() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    m.handle(2, Event::AppendUnanswered);
    assert_eq!(m.handle(3, Event::ReadBack(Found::PastRetention)), [Action::PastRetention(id("a"))]);
    assert!(m.owed().is_empty());
    let mut m = Machine::new(0, B);
    m.handle(0, Event::Queued { id: id("old"), unsent: true });
    assert_eq!(m.handle(1, Event::Opened), [Action::ReadBack(id("old"))]);
    m.handle(1, Event::Queued { id: id("new"), unsent: false });
    assert_eq!(
        m.handle(2, Event::ReadBack(Found::PastRetention)),
        [Action::PastRetention(id("old")), Action::Send(id("new"))],
        "settled, and the next write goes on"
    );
    m.check().unwrap();
}

/// A record over the service's cap is refused by name and settled at once, never read back or sent
/// again: not when it was sent fresh, and not when it was owed from an outage (an unsent write).
#[test]
fn a_record_over_cap_is_settled_by_name_never_resent() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("big"), unsent: false });
    m.handle(1, Event::Queued { id: id("b"), unsent: false });
    assert_eq!(m.handle(2, Event::OverCap), [Action::OverCap(id("big")), Action::Send(id("b"))]);
    let mut m = local();
    m.handle(2, Event::Queued { id: id("big"), unsent: false });
    m.handle(3, Event::AskNow);
    assert_eq!(m.handle(4, Event::ServiceUp), [Action::Send(id("big"))]);
    assert_eq!(m.handle(5, Event::OverCap), [Action::OverCap(id("big"))], "unsent too: no read back");
    assert!(m.owed().is_empty());
    m.check().unwrap();
}

/// A write made while the service does not answer is marked unsent and stays owed; when a probe
/// finds the service again it is sent, then read back by value before the outbox lets it go.
#[test]
fn an_append_during_an_outage_is_marked_unsent_then_sent_and_read_back() {
    let mut m = local();
    assert_eq!(m.handle(2, Event::Queued { id: id("a"), unsent: false }), [Action::MarkUnsent(id("a"))]);
    assert_eq!(m.owed(), [id("a")]);
    let probe = m.deadline().unwrap();
    assert_eq!(m.handle(probe, Event::Due), [Action::Probe]);
    assert_eq!(m.handle(probe + 1, Event::ServiceUp), [Action::Send(id("a"))]);
    assert_eq!(m.handle(probe + 2, Event::Appended { ok: true }), [Action::ReadBack(id("a"))]);
    assert_eq!(m.handle(probe + 3, Event::ReadBack(Found::Own)), [Action::MarkSent(id("a"))]);
    assert!(m.owed().is_empty());
}

/// A write recovered from the outbox may have landed before the last process ended: it is read back
/// before it is ever sent.
#[test]
fn a_recovered_write_is_read_back_before_it_is_sent() {
    let mut m = Machine::new(0, B);
    assert!(m.handle(0, Event::Queued { id: id("old"), unsent: true }).is_empty());
    assert_eq!(m.handle(1, Event::Opened), [Action::ReadBack(id("old"))]);
    assert_eq!(m.handle(2, Event::ReadBack(Found::Absent)), [Action::Resend(id("old"))]);
}

/// The outage is said once by name, however many times the service goes quiet; probes back off.
#[test]
fn an_outage_is_said_once_and_probes_back_off() {
    let mut m = local();
    let first = m.deadline().unwrap();
    m.handle(first, Event::Due);
    m.handle(first + 1, Event::ServiceDown);
    let second = m.deadline().unwrap();
    assert!(second - (first + 1) > first - 1, "the wait doubled: {first} then {second}");
    m.handle(second, Event::Due);
    m.handle(second, Event::ServiceUp);
    m.handle(second + 1, Event::Queued { id: id("a"), unsent: false });
    let acts = m.handle(second + 2, Event::ServiceDown);
    assert!(!acts.contains(&Action::SayLocal), "said once: {acts:?}");
}

/// Asking now probes a quiet service at once, once, and keeps the backoff: a failed ask waits it
/// out. Anywhere else, asking now does only what the deadline would, and only once it is due.
#[test]
fn asking_now_probes_once_and_keeps_the_backoff() {
    let mut m = local();
    let probe_at = m.deadline().unwrap();
    assert_eq!(m.handle(2, Event::AskNow), [Action::Probe]);
    assert!(m.handle(3, Event::AskNow).is_empty(), "once: a probe is already out");
    m.handle(4, Event::ServiceDown);
    assert_eq!(m.deadline(), Some(4 + 2 * B.probe), "the backoff doubled from where it was");
    assert!(probe_at < m.deadline().unwrap());
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    assert!(m.handle(2, Event::AskNow).is_empty(), "not due: nothing");
    assert_eq!(m.handle(1 + B.reply, Event::AskNow), [Action::ReadBack(id("a"))], "due: as Due");
}

/// Sends that go unanswered and read back absent are resent once, then the machine goes local and
/// the write waits out a backoff, owed: an outage never burns its resends into a refusal.
#[test]
fn unanswered_sends_go_local_never_refused() {
    let mut m = following();
    m.handle(1, Event::Queued { id: id("a"), unsent: false });
    for round in 0..10u64 {
        let t = 10 + round * 1_000;
        let acts = m.handle(t, Event::AppendUnanswered);
        assert_eq!(acts, [Action::ReadBack(id("a"))], "round {round}");
        let acts = m.handle(t + 1, Event::ReadBack(Found::Absent));
        assert!(!acts.iter().any(|a| matches!(a, Action::Refused(_))), "round {round}: {acts:?}");
        if m.is_local() {
            m.handle(t + 2, Event::AskNow);
            let back = m.handle(t + 3, Event::ServiceUp);
            assert_eq!(back, [Action::ReadBack(id("a"))], "read back before any resend");
            m.handle(t + 4, Event::ReadBack(Found::Absent));
        }
        m.check().unwrap();
    }
    assert_eq!(m.owed(), [id("a")], "still owed");
}

/// With no service configured the machine is `Local` for good: it holds nothing and waits on nothing.
#[test]
fn an_unconfigured_machine_holds_nothing() {
    let mut m = Machine::unconfigured();
    for e in [Event::Queued { id: id("a"), unsent: false }, Event::ServiceUp, Event::Opened, Event::Due] {
        assert!(m.handle(9, e).is_empty());
    }
    assert!(m.owed().is_empty() && m.deadline().is_none() && m.is_local());
    m.check().unwrap();
}

/// The alphabet of the walk: every event, with fresh, recovered and repeated ids.
fn alphabet(next: usize) -> Vec<Event> {
    let fresh = format!("w{next}");
    vec![
        Event::Queued { id: fresh.clone(), unsent: false },
        Event::Queued { id: format!("{fresh}r"), unsent: true },
        Event::Queued { id: "w0".into(), unsent: false },
        Event::Opened,
        Event::Appended { ok: true },
        Event::Appended { ok: false },
        Event::AppendUnanswered,
        Event::Conflict,
        Event::OverCap,
        Event::ReadBack(Found::Own),
        Event::ReadBack(Found::Absent),
        Event::ReadBack(Found::Other),
        Event::ReadBack(Found::PastRetention),
        Event::ServiceDown,
        Event::ServiceUp,
        Event::Due,
        Event::AskNow,
    ]
}

/// What the walk checks from outside, beside [`Machine::check`].
#[derive(Clone, Default)]
struct Model {
    queued: BTreeSet<Id>,
    settled: BTreeSet<Id>,
    /// Ids sent (or recovered) and not since read back absent: sending one again breaks rule 5.
    unread: BTreeSet<Id>,
    reading: Option<Id>,
    /// Ids whose outbox envelope the host was told to mark unsent (or that arrived marked).
    marked: BTreeSet<Id>,
    said: usize,
    now: Millis,
    next: usize,
}

fn step(m: &mut Machine, model: &mut Model, e: Event) -> Result<(), String> {
    model.now = match (&e, m.deadline()) {
        (Event::Due, Some(d)) => d.max(model.now),
        _ => model.now + 1,
    };
    if let Event::Queued { id, unsent } = &e {
        // The host never reuses an id once settled (outbox keys are unique per write).
        if model.settled.contains(id) {
            return Ok(());
        }
        // An unconfigured machine (local, no deadline) takes no write.
        if (!m.is_local() || m.deadline().is_some()) && model.queued.insert(id.clone()) && *unsent {
            model.unread.insert(id.clone());
            model.marked.insert(id.clone());
        }
        model.next += 1;
    }
    if matches!(e, Event::ReadBack(Found::Absent)) && matches!(m.state(), State::Unclear { .. }) {
        if let Some(r) = model.reading.take() {
            model.unread.remove(&r);
        }
    }
    let unconfigured = m.is_local() && m.deadline().is_none();
    for a in m.handle(model.now, e.clone()) {
        match a {
            Action::Send(i) | Action::Resend(i) => {
                if !model.unread.insert(i.clone()) {
                    return Err(format!("{i} sent again without a read back finding it absent"));
                }
            }
            Action::ReadBack(i) => model.reading = Some(i),
            Action::MarkSent(i)
            | Action::Lost(i)
            | Action::Refused(i)
            | Action::PastRetention(i)
            | Action::OverCap(i) => {
                if !model.settled.insert(i.clone()) {
                    return Err(format!("{i} settled twice"));
                }
                model.unread.remove(&i);
            }
            Action::SayLocal => model.said += 1,
            Action::MarkUnsent(i) => {
                model.marked.insert(i);
            }
            Action::Probe => {}
        }
    }
    m.check().map_err(|why| format!("invariant {why}"))?;
    if model.said > 1 {
        return Err("the outage was said twice".into());
    }
    if m.is_local() && m.owed().iter().any(|i| !model.marked.contains(i)) {
        return Err("local, owing a write the outbox was never told is unsent".into());
    }
    if unconfigured && !m.owed().is_empty() {
        return Err("an unconfigured machine took a write".into());
    }
    // Every write queued is either settled or still owed, never both, never neither.
    let owed: BTreeSet<Id> = m.owed().into_iter().collect();
    let accounted: BTreeSet<Id> = owed.union(&model.settled).cloned().collect();
    if accounted != model.queued || owed.intersection(&model.settled).next().is_some() {
        return Err(format!(
            "a write went missing: queued {:?}, owed {owed:?}, settled {:?}",
            model.queued, model.settled
        ));
    }
    Ok(())
}

/// Every order of every event, to a depth, from a fresh machine, one holding a recovered write, and
/// one that went local at the dial: each step holds the invariants, sends nothing twice without a
/// read back finding it absent, settles each write once, loses none and says the outage once.
#[test]
fn every_event_order_holds_the_invariants() {
    let starts = {
        let mut recovered = Machine::new(0, B);
        recovered.handle(0, Event::Queued { id: id("w0"), unsent: true });
        let mut rmodel = Model { next: 1, ..Model::default() };
        rmodel.queued.insert(id("w0"));
        rmodel.unread.insert(id("w0"));
        rmodel.marked.insert(id("w0"));
        vec![(Machine::new(0, B), Model::default()), (recovered, rmodel), (Machine::unconfigured(), Model::default())]
    };
    let depth = 5;
    let mut walked = 0usize;
    let mut stack: VecDeque<(Machine, Model, Vec<Event>)> =
        starts.into_iter().map(|(m, model)| (m, model, Vec::new())).collect();
    while let Some((m, model, path)) = stack.pop_back() {
        if path.len() == depth {
            continue;
        }
        for e in alphabet(model.next) {
            let (mut m, mut model, mut path) = (m.clone(), model.clone(), path.clone());
            path.push(e.clone());
            if let Err(why) = step(&mut m, &mut model, e) {
                panic!("{why}\n  after {path:?}");
            }
            walked += 1;
            stack.push_back((m, model, path));
        }
    }
    assert!(walked > 500_000, "the walk is not vacuous: {walked} steps");
}

/// Long seeded walks (a fixed LCG, so a red is reproducible) reach the deep orders the exhaustive walk
/// cannot: backoff ceilings, repeated resends past [`MAX_RESENDS`], outages mid-read-back.
#[test]
fn long_seeded_walks_hold_the_invariants() {
    let mut seed: u64 = 0x05ee_d0f5_7a7e;
    for walk in 0..3000 {
        let (mut m, mut model) = (Machine::new(0, B), Model::default());
        let mut path = Vec::new();
        for _ in 0..60 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let events = alphabet(model.next);
            let e = events[(seed >> 33) as usize % events.len()].clone();
            path.push(e.clone());
            if let Err(why) = step(&mut m, &mut model, e) {
                panic!("walk {walk}: {why}\n  after {path:?}");
            }
        }
    }
}
