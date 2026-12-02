//! The `prova.state.v1` client as a sans-IO machine (docs/plans/INIT-DISTRIBUTED.md step 3, D's
//! musts in §6). Pure and synchronous: it is handed events and the time, and answers with actions
//! and a [`Machine::deadline`]. The thin host that does the I/O (the gRPC calls and the outbox
//! files) is [`crate::state_wire`].
//!
//! One write is on the wire at a time, in the order the writes were queued. Every write is in the
//! file store first (its own copy, and an outbox envelope), so whatever this machine does, a host
//! with no service behaves exactly as it does with files alone.
//!
//! ## States
//!
//! | state | meaning |
//! |---|---|
//! | `Unopened` | the service is configured and not yet dialled; writes queue |
//! | `Following` | the service answers; the head write is on the wire, or nothing is queued |
//! | `Unclear` | the head write went unanswered (or is an unsent one being confirmed): it is read back by value |
//! | `Local` | the service is not configured, or does not answer: the file store serves, the outbox holds what is owed |
//!
//! ## Rule 5: an unanswered write is read back by value
//!
//! After an append goes unanswered the machine never assumes either way. It reads the record back by
//! its key: the write's own bytes there mean it landed ([`Action::MarkSent`]), nothing there means
//! send it again ([`Action::Resend`]), and another writer's bytes there mean it is lost, said by
//! name ([`Action::Lost`]). Only a positively different record is a loss; a read back that is not
//! answered settles nothing, and the write stays owed. A fourth answer, past retention
//! ([`Found::PastRetention`]), settles the write too: the service no longer keeps records that old,
//! so sending it again could never land; it is said once by name ([`Action::PastRetention`]).
//!
//! ## Put-once
//!
//! A record is immutable on the service: a second write under a key with the same bytes is answered
//! as done, and with different bytes is refused "another record holds this key" ([`Event::Conflict`]).
//! The machine never takes that answer on its word: it reads the key back by value, so the write's
//! own bytes there settle it as sent and other bytes settle it as a conflict, said by name
//! ([`Action::Lost`]). It is never sent again on a conflict alone.
//!
//! ## A record over the service's cap
//!
//! A write the service refuses as `record-over-cap` ([`Event::OverCap`]) is settled at once by name
//! ([`Action::OverCap`]), even an unsent one: no read back could find it and no resend could land it,
//! so the files keep it and the service is never asked again.
//!
//! ## D's must: an outage never gaps the record
//!
//! A write queued while the service does not answer is marked unsent in the outbox
//! ([`Action::MarkUnsent`]) and stays there. When the service answers again it is sent, and then read
//! back by value before the outbox lets it go: an unsent write is only ever settled by a read back.
//!
//! ## Invariants (checked by [`Machine::check`] after every step of the rows' walk)
//!
//! 1. Queued writes are unique by id.
//! 2. At most one write is on the wire: `Following` with a write in flight, or `Unclear`, and that
//!    write is the head of the queue.
//! 3. A write that may have landed is never sent again before a read back found it absent: the head
//!    in flight in `Following` is never `maybe_landed`.
//! 4. `Following` with nothing in flight holds nothing queued (the pump never idles with work).
//! 5. `Unclear` holds its write at the head of the queue.
//! 6. `Local` unconfigured holds nothing and has no deadline (it never leaves `Local`).
//! 7. `Local` configured has a deadline (its next probe), and every write it holds is marked unsent.
//! 8. Every state holding work has a deadline, so nothing waits on an answer forever.
//! 9. A write is resent at most [`MAX_RESENDS`] times after the service answered "taken"; past
//!    that it is refused by name.
//! 10. A write is sent unanswered at most [`UNANSWERED_TO_LOCAL`] times before the machine goes
//!     `Local` and waits out a backoff: an outage never burns a write's resends, and never loops hot.
//!
//! ## Asking now
//!
//! A flush hands [`Event::AskNow`]: `Local` probes at once (once, and keeps its backoff, so a failed
//! ask waits the backoff out); any other state does what [`Event::Due`] would, only if due. The host
//! then waits on real (handed-in) time for the machine's deadline: the machine never moves a clock.

use std::collections::VecDeque;

/// A write's id: its outbox key, opaque to the machine.
pub type Id = String;

/// Milliseconds on the host's clock (the machine never reads one).
pub type Millis = u64;

/// How often a read back may find a write absent after the service answered "taken" before the write
/// is refused by name: a service that says it took a write and never holds it is broken, and
/// resending forever hides that. Absent after an UNANSWERED send is not counted here: that is an
/// outage, and the write stays owed ([`UNANSWERED_TO_LOCAL`]).
pub const MAX_RESENDS: u8 = 3;

/// How many unanswered sends of one write, each read back absent, mean the service is not taking
/// writes: the machine goes `Local` and the write waits, marked unsent, for the next probe's
/// backoff, rather than resending in a hot loop.
pub const UNANSWERED_TO_LOCAL: u8 = 2;

/// The machine's bounds, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// How long a dial, a send or a read back may go unanswered.
    pub reply: Millis,
    /// The first wait before probing a service that did not answer.
    pub probe: Millis,
    /// The longest wait between probes (the backoff doubles up to this).
    pub probe_max: Millis,
}

impl Default for Bounds {
    fn default() -> Bounds {
        Bounds { reply: 2_000, probe: 1_000, probe_max: 60_000 }
    }
}

/// What a read back by value found under the write's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// The write's own bytes: it landed.
    Own,
    /// No record under the key: it did not land.
    Absent,
    /// Different bytes under the key: another writer's record holds it.
    Other,
    /// No record under the key, because the key is past the service's retention: whatever was written
    /// under it has aged out. Settled; never sent again.
    PastRetention,
}

/// What happened, as the host saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A write is in the file store and its outbox envelope is durable. `unsent` is true for one
    /// already marked unsent (recovered from the outbox: it may have landed, so it is read back first).
    Queued { id: Id, unsent: bool },
    /// The service was dialled and answers.
    Opened,
    /// The service answered the head write: `ok` true when it took it, false when it refused it.
    Appended { ok: bool },
    /// The head write's send went unanswered.
    AppendUnanswered,
    /// The service answered the head write "another record holds this key" (put-once's
    /// ALREADY_EXISTS): it is read back by value to tell its own bytes from a conflict.
    Conflict,
    /// The service refused the head write as `record-over-cap`: the record is larger than the service
    /// keeps. Settled at once, whatever the write's history: it can never land, so it is never read
    /// back or sent again.
    OverCap,
    /// What a read back of the head write found.
    ReadBack(Found),
    /// The service does not answer (a dial, a probe or a read back failed).
    ServiceDown,
    /// A probe found the service answering again.
    ServiceUp,
    /// The time passed the machine's deadline.
    Due,
    /// Ask now (a flush): in `Local` probe at once, once, keeping the backoff; in any other state,
    /// what [`Event::Due`] would do if the deadline has passed, else nothing.
    AskNow,
}

/// What the host must do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Send the write to the service (its first send).
    Send(Id),
    /// Send the write again: a read back found it absent.
    Resend(Id),
    /// Read the write back by its key and compare the bytes.
    ReadBack(Id),
    /// Ask the service whether it answers.
    Probe,
    /// The write is on the service: drop its outbox envelope.
    MarkSent(Id),
    /// Mark the write's outbox envelope unsent: it is owed to the service and stays until it is.
    MarkUnsent(Id),
    /// Another writer's record holds the write's key (a conflict): say so by name and drop the
    /// envelope (the file store keeps its own copy). Never sent again.
    Lost(Id),
    /// The service refused the write by name: say so and drop the envelope (the file store keeps it).
    Refused(Id),
    /// A read back found the write's key past the service's retention: say so once by name and drop
    /// the envelope (the file store keeps it). Never sent again.
    PastRetention(Id),
    /// The service refused the write as `record-over-cap`: say so once by name with its size and drop
    /// the envelope (the file store keeps it). Never sent again.
    OverCap(Id),
    /// Say, once, by name, that the service does not answer and the files serve.
    SayLocal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    id: Id,
    /// Marked unsent in the outbox: settled only by a read back.
    unsent: bool,
    /// A send of it went unanswered (or its history is unknown): read back before any resend.
    maybe_landed: bool,
    /// Read backs found it absent after the service answered "taken".
    resends: u8,
    /// Its sends that went unanswered since the machine last went `Local` over them.
    unanswered: u8,
    /// Whether its last send was answered (the read back then confirms an unsent write).
    answered: bool,
}

/// The machine's state, named as D ruled (INIT-DISTRIBUTED §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Configured, not yet dialled; the dial's answer is due by `due`.
    Unopened { due: Millis },
    /// The service answers. `in_flight` is the head write's reply deadline while one is on the wire.
    Following { in_flight: Option<Millis> },
    /// The head write is being read back by value; its answer is due by `due`.
    Unclear { due: Millis },
    /// The files serve. `probe_at` is the next probe (or, while `probing`, the probe's answer is due
    /// then); `None` when no service is configured, and then the machine never leaves.
    Local { probe_at: Option<Millis>, probing: bool, backoff: Millis },
}

/// The client machine. See the module docs for its states, rules and invariants.
#[derive(Debug, Clone)]
pub struct Machine {
    state: State,
    queue: VecDeque<Entry>,
    bounds: Bounds,
    said_local: bool,
}

impl Machine {
    /// A machine for a configured service, at `now`: it waits to be dialled.
    pub fn new(now: Millis, bounds: Bounds) -> Machine {
        Machine {
            state: State::Unopened { due: now + bounds.reply },
            queue: VecDeque::new(),
            bounds,
            said_local: false,
        }
    }

    /// A machine with no service configured: `Local` for good, holding nothing.
    pub fn unconfigured() -> Machine {
        Machine {
            state: State::Local { probe_at: None, probing: false, backoff: 0 },
            queue: VecDeque::new(),
            bounds: Bounds::default(),
            said_local: true,
        }
    }

    /// The current state.
    pub fn state(&self) -> &State {
        &self.state
    }

    /// The ids still owed to the service, in order.
    pub fn owed(&self) -> Vec<Id> {
        self.queue.iter().map(|e| e.id.clone()).collect()
    }

    /// Whether the files serve (the service is not configured or does not answer).
    pub fn is_local(&self) -> bool {
        matches!(self.state, State::Local { .. })
    }

    /// When the host must hand the machine [`Event::Due`], if anything is waiting on time.
    pub fn deadline(&self) -> Option<Millis> {
        match self.state {
            State::Unopened { due } | State::Unclear { due } => Some(due),
            State::Following { in_flight } => in_flight,
            State::Local { probe_at, .. } => probe_at,
        }
    }

    /// Apply one event at `now`, answering the actions the host must take, in order.
    pub fn handle(&mut self, now: Millis, event: Event) -> Vec<Action> {
        let mut out = Vec::new();
        if let Event::Queued { id, unsent } = event {
            self.queued(now, id, unsent, &mut out);
            return out;
        }
        let due = self.deadline().is_some_and(|d| now >= d);
        let event = match (&self.state, event) {
            (State::Local { probe_at: Some(_), probing: false, backoff }, Event::AskNow) => {
                // Probe at once; the backoff stays what it was, so a failed ask waits it out.
                self.state = State::Local { probe_at: Some(now + self.bounds.reply), probing: true, backoff: *backoff };
                out.push(Action::Probe);
                return out;
            }
            (_, Event::AskNow) => Event::Due,
            (_, e) => e,
        };
        match (self.state.clone(), event) {
            (State::Unopened { .. }, Event::Opened) => self.pump(now, &mut out),
            (State::Unopened { .. }, Event::ServiceDown) => self.go_local(now, &mut out),
            (State::Unopened { .. }, Event::Due) if due => self.go_local(now, &mut out),
            (State::Following { in_flight: Some(_) }, Event::Appended { ok }) => self.appended(now, ok, &mut out),
            (State::Following { in_flight: Some(_) }, Event::AppendUnanswered) => self.unanswered(now, &mut out),
            (State::Following { in_flight: Some(_) }, Event::Conflict) => self.conflict(now, &mut out),
            (State::Following { in_flight: Some(_) }, Event::OverCap) => {
                if let Some(head) = self.queue.pop_front() {
                    out.push(Action::OverCap(head.id));
                }
                self.pump(now, &mut out);
            }
            (State::Following { in_flight: Some(_) }, Event::Due) if due => self.unanswered(now, &mut out),
            (State::Following { .. }, Event::ServiceDown) => self.go_local(now, &mut out),
            (State::Unclear { .. }, Event::ReadBack(found)) => self.read_back(now, found, &mut out),
            (State::Unclear { .. }, Event::ServiceDown) => self.go_local(now, &mut out),
            (State::Unclear { .. }, Event::Due) if due => self.go_local(now, &mut out),
            (State::Local { probe_at: Some(_), .. }, Event::ServiceUp) => self.pump(now, &mut out),
            (State::Local { probe_at: Some(_), backoff, .. }, Event::ServiceDown) => self.backoff(now, backoff),
            (State::Local { probe_at: Some(_), probing: false, backoff }, Event::Due) if due => {
                self.state = State::Local { probe_at: Some(now + self.bounds.reply), probing: true, backoff };
                out.push(Action::Probe);
            }
            (State::Local { probe_at: Some(_), probing: true, backoff }, Event::Due) if due => {
                self.backoff(now, backoff)
            }
            // Anything else does not fit the state (a stale or early answer): it changes nothing.
            _ => {}
        }
        out
    }

    fn queued(&mut self, now: Millis, id: Id, unsent: bool, out: &mut Vec<Action>) {
        if self.queue.iter().any(|e| e.id == id) {
            return;
        }
        let local = match self.state {
            State::Local { probe_at: None, .. } => return, // no service: the files are the whole story
            State::Local { .. } => true,
            _ => false,
        };
        let mut entry = Entry { id, unsent, maybe_landed: unsent, resends: 0, unanswered: 0, answered: false };
        if local && !entry.unsent {
            entry.unsent = true;
            out.push(Action::MarkUnsent(entry.id.clone()));
        }
        self.queue.push_back(entry);
        if matches!(self.state, State::Following { in_flight: None }) {
            self.pump(now, out);
        }
    }

    /// Put the head write on the wire (or read it back first when it may have landed), or idle.
    fn pump(&mut self, now: Millis, out: &mut Vec<Action>) {
        let reply = now + self.bounds.reply;
        match self.queue.front() {
            None => self.state = State::Following { in_flight: None },
            Some(head) if head.maybe_landed => {
                out.push(Action::ReadBack(head.id.clone()));
                self.state = State::Unclear { due: reply };
            }
            Some(head) => {
                out.push(Action::Send(head.id.clone()));
                self.state = State::Following { in_flight: Some(reply) };
            }
        }
    }

    fn appended(&mut self, now: Millis, ok: bool, out: &mut Vec<Action>) {
        let Some(head) = self.queue.front_mut() else { return };
        head.answered = true;
        if head.unsent {
            // An unsent write is settled by a read back, whatever the send answered.
            head.maybe_landed = true;
            out.push(Action::ReadBack(head.id.clone()));
            self.state = State::Unclear { due: now + self.bounds.reply };
            return;
        }
        let id = head.id.clone();
        self.queue.pop_front();
        out.push(if ok { Action::MarkSent(id) } else { Action::Refused(id) });
        self.pump(now, out);
    }

    /// Put-once's "another record holds this key": an answer, so a read back finding nothing counts
    /// against [`MAX_RESENDS`]; the read back by value tells the write's own bytes from a conflict.
    fn conflict(&mut self, now: Millis, out: &mut Vec<Action>) {
        let Some(head) = self.queue.front_mut() else { return };
        head.answered = true;
        head.maybe_landed = true;
        out.push(Action::ReadBack(head.id.clone()));
        self.state = State::Unclear { due: now + self.bounds.reply };
    }

    fn unanswered(&mut self, now: Millis, out: &mut Vec<Action>) {
        let Some(head) = self.queue.front_mut() else { return };
        head.maybe_landed = true;
        head.answered = false;
        head.unanswered = head.unanswered.saturating_add(1);
        out.push(Action::ReadBack(head.id.clone()));
        self.state = State::Unclear { due: now + self.bounds.reply };
    }

    fn read_back(&mut self, now: Millis, found: Found, out: &mut Vec<Action>) {
        let Some(head) = self.queue.front_mut() else { return };
        let id = head.id.clone();
        match found {
            Found::Own => {
                self.queue.pop_front();
                out.push(Action::MarkSent(id));
            }
            Found::Other => {
                self.queue.pop_front();
                out.push(Action::Lost(id));
            }
            Found::PastRetention => {
                self.queue.pop_front();
                out.push(Action::PastRetention(id));
            }
            Found::Absent if head.answered && head.resends >= MAX_RESENDS => {
                self.queue.pop_front();
                out.push(Action::Refused(id));
            }
            Found::Absent if !head.answered && head.unanswered >= UNANSWERED_TO_LOCAL => {
                // The service reads but does not take writes: wait out a backoff, the write owed.
                head.unanswered = UNANSWERED_TO_LOCAL - 1;
                self.go_local(now, out);
                return;
            }
            Found::Absent => {
                if head.answered {
                    head.resends += 1;
                }
                head.maybe_landed = false;
                out.push(Action::Resend(id));
                self.state = State::Following { in_flight: Some(now + self.bounds.reply) };
                return;
            }
        }
        self.pump(now, out);
    }

    /// The service does not answer: every owed write is marked unsent, the files serve, said once.
    fn go_local(&mut self, now: Millis, out: &mut Vec<Action>) {
        // A write on the wire or being read back when the service went quiet may have landed.
        if matches!(self.state, State::Following { in_flight: Some(_) } | State::Unclear { .. }) {
            if let Some(head) = self.queue.front_mut() {
                head.maybe_landed = true;
            }
        }
        for e in self.queue.iter_mut().filter(|e| !e.unsent) {
            e.unsent = true;
            out.push(Action::MarkUnsent(e.id.clone()));
        }
        if !self.said_local {
            self.said_local = true;
            out.push(Action::SayLocal);
        }
        let backoff = self.bounds.probe;
        self.state = State::Local { probe_at: Some(now + backoff), probing: false, backoff };
    }

    fn backoff(&mut self, now: Millis, backoff: Millis) {
        let next = backoff.saturating_mul(2).clamp(self.bounds.probe, self.bounds.probe_max.max(self.bounds.probe));
        self.state = State::Local { probe_at: Some(now + next), probing: false, backoff: next };
    }

    /// The invariants in the module docs, by number: `Err` names the first one broken.
    pub fn check(&self) -> Result<(), String> {
        let ids: std::collections::BTreeSet<&Id> = self.queue.iter().map(|e| &e.id).collect();
        if ids.len() != self.queue.len() {
            return Err("1: a write is queued twice".into());
        }
        let head = self.queue.front();
        match &self.state {
            State::Following { in_flight: Some(_) } => {
                let Some(head) = head else { return Err("2: a write in flight, but nothing queued".into()) };
                if head.maybe_landed {
                    return Err(format!("3: {} may have landed and was sent again unread", head.id));
                }
            }
            State::Following { in_flight: None } if head.is_some() => {
                return Err("4: following with writes queued and nothing in flight".into());
            }
            State::Unclear { .. } if head.is_none() => return Err("5: unclear with nothing queued".into()),
            State::Local { probe_at: None, .. } if head.is_some() || self.deadline().is_some() => {
                return Err("6: unconfigured local holds work or a deadline".into());
            }
            State::Local { probe_at: Some(_), .. } if self.queue.iter().any(|e| !e.unsent) => {
                return Err("7: local holds a write not marked unsent".into());
            }
            _ => {}
        }
        if head.is_some() && self.deadline().is_none() {
            return Err("8: work held with no deadline".into());
        }
        if self.queue.iter().any(|e| e.resends > MAX_RESENDS) {
            return Err("9: a write resent past the bound".into());
        }
        if self.queue.iter().any(|e| e.unanswered > UNANSWERED_TO_LOCAL) {
            return Err("10: a write sent unanswered past the bound without going local".into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "state_client_tests.rs"]
mod tests;
