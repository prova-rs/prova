//! Prova's client of the open `prova.state.v1` wire (proto/prova/state/v1/state.proto,
//! docs/plans/INIT-DISTRIBUTED.md step 3): the thin host around the sans-IO [`crate::state_client`]
//! machine, and [`ServiceStore`], the [`StateStore`] a package gets when it sets
//! `[state] service`: a bare name (`"prova-state"`, this host's socket for that service in its run
//! directory, [`crate::state_store::target_of`]) or an explicit address (`http://host:port`,
//! `unix:<path>`).
//!
//! The file store is always written first, so a host whose service never answers behaves exactly as
//! one with no service: the run never fails on the service, it says so once by name and its files
//! serve. Each write the service is owed also leaves an envelope in the outbox ([`Kind::Outbox`],
//! `<var>/state-outbox/`) until it is confirmed there, so an outage never gaps the swarm-wide record.
//!
//! What reaches the service in this step: the flake ledger's appends ([`Kind::Flakes`], `Append`),
//! verdicts ([`Kind::Verdicts`], `Append`, keyed `verdict-<ms>-<uuid>`) and run records by run id
//! ([`Kind::Runs`], `Put`). The reuse store never does, and is never read from
//! it (D's ruling 2: cross-host reuse is a trust decision, off by default); the latest-run record and
//! the outbox are this host's own.
//!
//! Records are put once on the service: a write under a key holding other bytes is answered
//! ALREADY_EXISTS, read back by value, and said by name as a conflict if the bytes there are not its
//! own ([`crate::state_client`]'s put-once). It is never sent again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::state_client::{Action, Bounds, Event, Found, Id, Machine, Millis};
use crate::state_store::{FileStore, Kind, StateError, StateResult, StateStore, VerdictsRead};
use crate::state_time::{ClockTime, StateTime};

/// The generated `prova.state.v1` messages and client (the server half exists for the rows' fake).
#[allow(clippy::all, missing_docs)]
pub mod proto {
    tonic::include_proto!("prova.state.v1");
}

use proto::state_client::StateClient;

/// The wire's kind for a store kind; `None` for the outbox, which never leaves this host.
pub fn wire_kind(kind: Kind) -> Option<proto::Kind> {
    match kind {
        Kind::Reuse => Some(proto::Kind::Reuse),
        Kind::Flakes => Some(proto::Kind::Flakes),
        Kind::Runs => Some(proto::Kind::Runs),
        Kind::Last => Some(proto::Kind::Last),
        Kind::Verdicts => Some(proto::Kind::Verdicts),
        Kind::Outbox => None,
    }
}

/// Whether writes of `kind` go to the service in this step (flakes and run records only).
pub fn sent_to_service(kind: Kind) -> bool {
    matches!(kind, Kind::Flakes | Kind::Runs | Kind::Verdicts)
}

/// One owed write, as its outbox envelope holds it (`<var>/state-outbox/<id>.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// The store kind's name (`flakes`, `runs`).
    pub kind: String,
    /// The record's key on the wire: the run id, or a flake append's own key (`flake-<ms>-<uuid>`; a
    /// bare uuid from an older prova).
    pub key: String,
    /// True once the service was found not answering while this write was owed.
    pub unsent: bool,
    /// The record's bytes, base64.
    pub bytes: String,
}

impl Envelope {
    fn store_kind(&self) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == self.kind && sent_to_service(*k))
    }

    fn raw(&self) -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(&self.bytes).unwrap_or_default()
    }
}

/// The async wire, typed: one connected channel to a `prova.state.v1` service.
#[derive(Debug, Clone)]
pub struct Wire {
    client: StateClient<tonic::transport::Channel>,
}

/// The socket path an address names, when it names one: `unix:<path>`, or an absolute path.
pub fn unix_path(address: &str) -> Option<&std::path::Path> {
    let path = address.strip_prefix("unix:").unwrap_or(address);
    let path = std::path::Path::new(path);
    (address.starts_with("unix:") || path.is_absolute()).then_some(path)
}

/// The refusal a service gives a record larger than its cap.
pub const RECORD_OVER_CAP: &str = "record-over-cap";

/// Whether a status is the service refusing a record as larger than its cap: RESOURCE_EXHAUSTED, its
/// message starting `record-over-cap`.
fn over_cap(status: &tonic::Status) -> bool {
    status.code() == tonic::Code::ResourceExhausted && status.message().starts_with(RECORD_OVER_CAP)
}

/// The most verdict keys one Verdicts call asks: a run with more asks in calls of this many.
pub const VERDICT_KEYS_PER_CALL: usize = 64;

/// The most verdicts read under one key: the newest, and a reader needs one green.
pub const VERDICTS_PER_KEY: u32 = 8;

/// Whether a status means the service did not answer (as opposed to answering no).
fn unanswered(status: &tonic::Status) -> bool {
    use tonic::Code;
    matches!(status.code(), Code::Unavailable | Code::DeadlineExceeded | Code::Cancelled | Code::Unknown)
}

impl Wire {
    /// Dial `address` (`http://host:port`, `host:port`, or a unix socket: `unix:<path>` or an absolute
    /// path), bounded by `bound`.
    pub async fn dial(address: &str, bound: Duration) -> Result<Wire, String> {
        if let Some(path) = unix_path(address) {
            return Wire::dial_unix(path, bound).await;
        }
        let uri = if address.contains("://") { address.to_string() } else { format!("http://{address}") };
        let endpoint = tonic::transport::Endpoint::from_shared(uri).map_err(|e| e.to_string())?;
        let channel = tokio::time::timeout(bound, endpoint.connect_timeout(bound).connect())
            .await
            .map_err(|_| "the dial was not answered".to_string())?
            .map_err(|e| e.to_string())?;
        Ok(Wire { client: StateClient::new(channel) })
    }

    /// Dial the service on the unix socket at `path`, bounded by `bound`.
    #[cfg(unix)]
    async fn dial_unix(path: &std::path::Path, bound: Duration) -> Result<Wire, String> {
        let path = path.to_path_buf();
        // The URI is tonic's to carry; the connector below is what reaches the socket.
        let endpoint = tonic::transport::Endpoint::from_static("http://state.sock").connect_timeout(bound);
        let connector = tower::service_fn(move |_: tonic::transport::Uri| {
            let path = path.clone();
            async move {
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(tokio::net::UnixStream::connect(path).await?))
            }
        });
        let channel = tokio::time::timeout(bound, endpoint.connect_with_connector(connector))
            .await
            .map_err(|_| "the dial was not answered".to_string())?
            .map_err(|e| e.to_string())?;
        Ok(Wire { client: StateClient::new(channel) })
    }

    #[cfg(not(unix))]
    async fn dial_unix(path: &std::path::Path, _bound: Duration) -> Result<Wire, String> {
        Err(format!("{} is a unix socket, and this platform has none", path.display()))
    }

    /// Append `bytes` to `kind`'s log under the writer's own `key`; its position.
    pub async fn append(&self, kind: proto::Kind, key: &str, bytes: &[u8]) -> Result<u64, tonic::Status> {
        let req = proto::AppendRequest { kind: kind.into(), key: key.into(), bytes: bytes.to_vec() };
        Ok(self.client.clone().append(req).await?.into_inner().position)
    }

    /// The record under `key`, or `None`.
    pub async fn get(&self, kind: proto::Kind, key: &str) -> Result<Option<Vec<u8>>, tonic::Status> {
        Ok(self.get_reply(kind, key).await?.bytes)
    }

    /// The whole answer for `key`: its bytes, or none and whether that is because the key is past the
    /// kind's retention.
    pub async fn get_reply(&self, kind: proto::Kind, key: &str) -> Result<proto::GetReply, tonic::Status> {
        let req = proto::GetRequest { kind: kind.into(), key: key.into() };
        Ok(self.client.clone().get(req).await?.into_inner())
    }

    /// The verdicts held under each of `keys`, at most `per_key` each, as the service answered them.
    pub async fn verdicts(&self, keys: &[String], per_key: u32) -> Result<proto::VerdictsReply, tonic::Status> {
        let req = proto::VerdictsRequest { keys: keys.to_vec(), max_per_key: per_key };
        Ok(self.client.clone().verdicts(req).await?.into_inner())
    }

    /// Write the whole record `key`.
    pub async fn put(&self, kind: proto::Kind, key: &str, bytes: &[u8]) -> Result<(), tonic::Status> {
        let req = proto::PutRequest { kind: kind.into(), key: key.into(), bytes: bytes.to_vec() };
        self.client.clone().put(req).await.map(|_| ())
    }

    /// Every key `kind` holds, sorted, read a page at a time. A service that answers a page token it
    /// already gave (or one that does not go forward) ends the walk rather than looping on it.
    pub async fn list(&self, kind: proto::Kind) -> Result<Vec<String>, tonic::Status> {
        let mut keys = Vec::new();
        let mut token = String::new();
        let mut seen = std::collections::HashSet::new();
        loop {
            let page = self.list_page(kind, &token, 0).await?;
            keys.extend(page.keys);
            if page.next_page_token.is_empty() || !seen.insert(page.next_page_token.clone()) {
                return Ok(keys);
            }
            token = page.next_page_token;
        }
    }

    /// One page of `kind`'s keys from `token` (empty: the first), at most `size` (0: the service's
    /// choice), with the next page's token and the kind's retention cutoff.
    pub async fn list_page(
        &self,
        kind: proto::Kind,
        token: &str,
        size: u32,
    ) -> Result<proto::ListReply, tonic::Status> {
        let req = proto::ListRequest { kind: kind.into(), page_token: token.into(), page_size: size };
        Ok(self.client.clone().list(req).await?.into_inner())
    }

    /// Up to `max` of `kind`'s log records from `from` on, in order (fewer when the stream ends).
    pub async fn follow(&self, kind: proto::Kind, from: u64, max: usize) -> Result<Vec<proto::Record>, tonic::Status> {
        let req = proto::FollowRequest { kind: kind.into(), from_position: from };
        let mut stream = self.client.clone().follow(req).await?.into_inner();
        let mut out = Vec::new();
        while out.len() < max {
            match stream.message().await? {
                Some(r) => out.push(r),
                None => break,
            }
        }
        Ok(out)
    }
}

/// Said once per process: the state service does not answer, so the files serve.
static SAID_LOCAL: AtomicBool = AtomicBool::new(false);

/// Whether the worker has a send or read back on the wire: set as it goes out, cleared on its answer
/// or its timeout. Dropping the store waits (at most its patience) only while this is set.
#[derive(Debug, Default)]
struct InFlight {
    on: Mutex<bool>,
    changed: Condvar,
}

impl InFlight {
    fn set(&self, on: bool) {
        if let Ok(mut held) = self.on.lock() {
            *held = on;
        }
        self.changed.notify_all();
    }

    /// Wait until nothing is on the wire, at most `bound`; at once when nothing is.
    fn wait_out(&self, bound: Duration) {
        if let Ok(held) = self.on.lock() {
            let _ = self.changed.wait_timeout_while(held, bound, |on| *on);
        }
    }
}

/// The host: does the I/O the machine asks for, on its own current-thread runtime.
struct Host {
    machine: Machine,
    files: FileStore,
    address: String,
    /// How messages name the service: its address, or its name and socket.
    label: String,
    bounds: Bounds,
    wire: Option<Wire>,
    owed: HashMap<Id, Envelope>,
    rt: tokio::runtime::Runtime,
    time: Arc<dyn StateTime>,
    /// Published around every send and read back: what dropping the store waits on.
    in_flight: Arc<InFlight>,
    /// Every id ever queued here: a write recovered from the outbox and then handed in again by
    /// this same store is queued once.
    seen: std::collections::HashSet<Id>,
    /// What this store has said, in order (each line also goes to stderr).
    said: Said,
    /// The service's words on the last write it refused as `record-over-cap`.
    over_cap: String,
}

/// What a store has said by name, kept so the rows can read it back (each line also goes to stderr).
#[derive(Debug, Clone, Default)]
struct Said(Arc<Mutex<Vec<String>>>);

impl Said {
    /// Keep `line`, and print it unless `quiet` (said already, by another store in this process).
    fn say(&self, line: String, quiet: bool) {
        if !quiet {
            crate::errln!("{line}");
        }
        if let Ok(mut lines) = self.0.lock() {
            lines.push(line);
        }
    }

    fn lines(&self) -> Vec<String> {
        self.0.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

/// What an awaited call came to: its value, or the machine's deadline passing first.
enum Within<T> {
    Done(T),
    Late,
}

impl Host {
    fn now(&self) -> Millis {
        self.time.mono_ms()
    }

    /// Run `fut` until it ends or the machine's deadline passes.
    fn within<T>(&self, fut: impl std::future::Future<Output = T>) -> Within<T> {
        let left = self.machine.deadline().map(|d| d.saturating_sub(self.now())).unwrap_or(self.bounds.reply);
        match self.rt.block_on(async { tokio::time::timeout(Duration::from_millis(left), fut).await }) {
            Ok(v) => Within::Done(v),
            Err(_) => Within::Late,
        }
    }

    /// Feed one event, then do every action it (and what follows from it) asks for.
    fn drive(&mut self, event: Event) {
        let mut events = std::collections::VecDeque::from([event]);
        while let Some(e) = events.pop_front() {
            if let Event::Queued { id, .. } = &e {
                if !self.seen.insert(id.clone()) {
                    continue;
                }
            }
            for action in self.machine.handle(self.now(), e) {
                if let Some(next) = self.act(action) {
                    events.push_back(next);
                }
            }
        }
    }

    fn act(&mut self, action: Action) -> Option<Event> {
        match action {
            Action::Send(id) | Action::Resend(id) => Some(self.on_the_wire(|host| host.send(&id))),
            Action::ReadBack(id) => Some(self.on_the_wire(|host| host.read_back(&id))),
            Action::Probe => Some(self.probe()),
            Action::MarkSent(id) => {
                self.settle(&id);
                None
            }
            Action::MarkUnsent(id) => {
                self.mark_unsent(&id);
                None
            }
            Action::Lost(id) => {
                self.say_dropped(&id, "holds other bytes under this record's key (a conflict: records are put once), so this write is not there");
                None
            }
            Action::Refused(id) => {
                self.say_dropped(&id, "refused this write");
                None
            }
            Action::OverCap(id) => {
                let size = self.owed.get(&id).map_or(0, |env| env.raw().len());
                let why = std::mem::take(&mut self.over_cap);
                self.say_dropped(
                    &id,
                    &format!("refused this record as record-over-cap ({size} bytes: {why}), so it is never sent again"),
                );
                None
            }
            Action::PastRetention(id) => {
                self.say_dropped(&id, "no longer keeps records this old (past its retention), so this write is settled and never sent again");
                None
            }
            Action::SayLocal => {
                let line = format!(
                    "prova: the state service {} does not answer: this run keeps its state in its files ({}) \
                     and sends what it owes when the service answers",
                    self.label,
                    self.files.location(Kind::Outbox)
                );
                self.said.say(line, SAID_LOCAL.swap(true, Ordering::Relaxed));
                None
            }
        }
    }

    /// A send or read back, published as in flight until its answer or its timeout comes back.
    fn on_the_wire(&mut self, call: impl FnOnce(&mut Host) -> Event) -> Event {
        self.in_flight.set(true);
        let answer = call(self);
        self.in_flight.set(false);
        answer
    }

    fn dial(&mut self) -> Event {
        let (address, bound) = (self.address.clone(), Duration::from_millis(self.bounds.reply));
        match self.within(Wire::dial(&address, bound)) {
            Within::Done(Ok(wire)) => {
                self.wire = Some(wire);
                Event::Opened
            }
            _ => Event::ServiceDown,
        }
    }

    fn send(&mut self, id: &str) -> Event {
        let (Some(wire), Some(env)) = (self.wire.clone(), self.owed.get(id).cloned()) else {
            return Event::AppendUnanswered;
        };
        let Some(kind) = env.store_kind().and_then(wire_kind) else { return Event::Appended { ok: false } };
        let bytes = env.raw();
        let sent = if matches!(kind, proto::Kind::Flakes | proto::Kind::Verdicts) {
            self.within(async { wire.append(kind, &env.key, &bytes).await.map(|_| ()) })
        } else {
            self.within(wire.put(kind, &env.key, &bytes))
        };
        match sent {
            Within::Done(Ok(())) => Event::Appended { ok: true },
            Within::Done(Err(s)) if s.code() == tonic::Code::AlreadyExists => Event::Conflict,
            Within::Done(Err(s)) if over_cap(&s) => {
                self.over_cap = s.message().to_string();
                Event::OverCap
            }
            Within::Done(Err(s)) if !unanswered(&s) => Event::Appended { ok: false },
            Within::Done(Err(_)) => Event::AppendUnanswered,
            Within::Late => Event::Due,
        }
    }

    fn read_back(&mut self, id: &str) -> Event {
        let (Some(wire), Some(env)) = (self.wire.clone(), self.owed.get(id).cloned()) else {
            return Event::ServiceDown;
        };
        let Some(kind) = env.store_kind().and_then(wire_kind) else { return Event::ReadBack(Found::Other) };
        match self.within(wire.get_reply(kind, &env.key)) {
            Within::Done(Ok(proto::GetReply { bytes: Some(there), .. })) if there == env.raw() => {
                Event::ReadBack(Found::Own)
            }
            Within::Done(Ok(proto::GetReply { bytes: Some(_), .. })) => Event::ReadBack(Found::Other),
            Within::Done(Ok(proto::GetReply { bytes: None, past_retention: true })) => {
                Event::ReadBack(Found::PastRetention)
            }
            Within::Done(Ok(proto::GetReply { bytes: None, .. })) => Event::ReadBack(Found::Absent),
            Within::Done(Err(_)) | Within::Late => Event::ServiceDown,
        }
    }

    /// Whether the service answers: any answer to a read (even "no such record") is an answer.
    fn probe(&mut self) -> Event {
        if self.wire.is_none() && self.dial() != Event::Opened {
            return Event::ServiceDown;
        }
        let Some(wire) = self.wire.clone() else { return Event::ServiceDown };
        match self.within(wire.get(proto::Kind::Runs, "probe")) {
            Within::Done(Ok(_)) => Event::ServiceUp,
            Within::Done(Err(s)) if !unanswered(&s) => Event::ServiceUp,
            _ => Event::ServiceDown,
        }
    }

    fn settle(&mut self, id: &str) {
        self.owed.remove(id);
        let _ = self.files.remove(Kind::Outbox, id);
    }

    fn mark_unsent(&mut self, id: &str) {
        if let Some(env) = self.owed.get_mut(id) {
            env.unsent = true;
            if let Ok(json) = serde_json::to_vec(env) {
                let _ = self.files.put(Kind::Outbox, id, &json);
            }
        }
    }

    fn say_dropped(&mut self, id: &str, what: &str) {
        if let Some(env) = self.owed.get(id) {
            let line = format!(
                "prova: the state service {} {what} ({} {}); this host's files keep it",
                self.label, env.kind, env.key
            );
            self.said.say(line, false);
        }
        self.settle(id);
    }

    /// Queue every envelope an earlier store left owed (`earlier`, listed before this store wrote
    /// any): each may have landed, so each is marked unsent and read back before it is sent.
    fn recover(&mut self, earlier: Vec<Id>) {
        for id in earlier {
            let Some(env) =
                self.files.get(Kind::Outbox, &id).ok().flatten().and_then(|b| serde_json::from_slice(&b).ok())
            else {
                continue;
            };
            self.owed.insert(id.clone(), env);
            self.mark_unsent(&id);
            self.drive(Event::Queued { id, unsent: true });
        }
    }

    fn get(&mut self, kind: Kind, key: &str) -> Option<Vec<u8>> {
        let (Some(wire), Some(kind)) = (self.wire.clone(), wire_kind(kind)) else { return None };
        if self.machine.is_local() {
            return None;
        }
        match self.within(wire.get(kind, key)) {
            Within::Done(Ok(found)) => found,
            Within::Done(Err(s)) if !unanswered(&s) => None,
            _ => {
                self.drive(Event::ServiceDown);
                None
            }
        }
    }

    /// The verdicts held under `keys`, asked in calls of at most [`VERDICT_KEYS_PER_CALL`], each call
    /// bounded by the reply bound and the whole read by two of them: with a first dial's one, inside the
    /// store's patience of four. A
    /// reply is cut to what was asked: keys never asked are dropped, and each key to
    /// [`VERDICTS_PER_KEY`]. A down or backing-off service, a call past its bound or a refusal is
    /// Unanswered; UNIMPLEMENTED is said apart, so the reader reads its own files.
    fn verdicts(&mut self, keys: &[String]) -> VerdictsRead {
        let Some(wire) = self.wire.clone() else { return VerdictsRead::Unanswered };
        if self.machine.is_local() {
            return VerdictsRead::Unanswered;
        }
        let end = self.now().saturating_add(self.bounds.reply.saturating_mul(2));
        let per_key = usize::try_from(VERDICTS_PER_KEY).unwrap_or(usize::MAX);
        let mut found: std::collections::BTreeMap<String, Vec<crate::verdict::Verdict>> = Default::default();
        for chunk in keys.chunks(VERDICT_KEYS_PER_CALL) {
            let left = end.saturating_sub(self.now()).min(self.bounds.reply);
            if left == 0 {
                return VerdictsRead::Unanswered;
            }
            let call = wire.verdicts(chunk, VERDICTS_PER_KEY);
            let answered =
                self.rt.block_on(async { tokio::time::timeout(Duration::from_millis(left), call).await });
            let reply = match answered {
                Ok(Ok(reply)) => reply,
                Ok(Err(s)) if s.code() == tonic::Code::Unimplemented => return VerdictsRead::Unimplemented,
                Ok(Err(s)) if !unanswered(&s) => {
                    let line = format!(
                        "prova: the state service {} refused a verdicts read ({}): every leaf runs",
                        self.label,
                        s.message()
                    );
                    self.said.say(line, false);
                    return VerdictsRead::Unanswered;
                }
                _ => {
                    self.drive(Event::ServiceDown);
                    return VerdictsRead::Unanswered;
                }
            };
            for kv in reply.keys.into_iter().filter(|kv| chunk.contains(&kv.key)) {
                let held = found.entry(kv.key).or_default();
                for record in kv.records {
                    if held.len() < per_key {
                        held.extend(crate::verdict::read_log(&record).into_iter().take(1));
                    }
                }
            }
        }
        found.retain(|_, vs| !vs.is_empty());
        VerdictsRead::Found(found)
    }

    /// Drive until nothing is owed or `bound` passes. A flush asks now once ([`Event::AskNow`]: a quiet
    /// service is probed at once), then waits on the handed-in time for each of the machine's
    /// deadlines, so a down service is asked once per backoff, never in a hot loop.
    fn flush(&mut self, bound: Duration) -> StateResult<()> {
        let end = self.time.mono_ms().saturating_add(u64::try_from(bound.as_millis()).unwrap_or(u64::MAX));
        self.drive(Event::AskNow);
        loop {
            let owed = self.machine.owed();
            if owed.is_empty() {
                return Ok(());
            }
            if self.time.mono_ms() >= end {
                return Err(StateError::Unclear(format!(
                    "{} write(s) still owed to the state service {} (kept in {})",
                    owed.len(),
                    self.label,
                    self.files.location(Kind::Outbox)
                )));
            }
            let Some(deadline) = self.machine.deadline() else { return Ok(()) };
            self.time.wait_until(deadline.min(end));
            if self.time.mono_ms() >= deadline {
                self.drive(Event::Due);
            }
        }
    }
}

/// What a [`ServiceStore`] asks its worker.
enum Cmd {
    Queue(Id, Envelope),
    Get(Kind, String, mpsc::Sender<Option<Vec<u8>>>),
    Verdicts(Vec<String>, mpsc::Sender<VerdictsRead>),
    Flush(Duration, mpsc::Sender<StateResult<()>>),
}

/// The worker thread: the host on its own runtime, so a store called from inside another runtime
/// (the engine's) never nests one.
#[derive(Debug)]
struct Worker {
    tx: mpsc::Sender<Cmd>,
    in_flight: Arc<InFlight>,
}

fn work(mut host: Host, earlier: Vec<Id>, rx: mpsc::Receiver<Cmd>) {
    let dialled = host.dial();
    host.drive(dialled);
    host.recover(earlier);
    loop {
        let wait = host.machine.deadline().map(|d| Duration::from_millis(d.saturating_sub(host.now())));
        let cmd = match wait {
            Some(w) => match rx.recv_timeout(w) {
                Ok(c) => c,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    host.drive(Event::Due);
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };
        match cmd {
            Cmd::Queue(id, env) => {
                host.owed.insert(id.clone(), env);
                host.drive(Event::Queued { id, unsent: false });
            }
            Cmd::Get(kind, key, reply) => {
                let _ = reply.send(host.get(kind, &key));
            }
            Cmd::Verdicts(keys, reply) => {
                let _ = reply.send(host.verdicts(&keys));
            }
            Cmd::Flush(bound, reply) => {
                let _ = reply.send(host.flush(bound));
            }
        }
    }
}

/// Said once per process: an outbox write failed, so a record will not reach the service.
static SAID_UNOWED: AtomicBool = AtomicBool::new(false);

/// Each outbox key's sequence within this process, after its write-order millisecond prefix.
static OUTBOX_SEQ: AtomicU64 = AtomicU64::new(0);

/// The [`StateStore`] of a package that sets `[state] service`: the file store, always written
/// first and preferred for reads, with the flake ledger and run records also sent to the service
/// through the [`crate::state_client`] machine.
#[derive(Debug)]
pub struct ServiceStore {
    files: FileStore,
    address: String,
    label: String,
    bounds: Bounds,
    time: Arc<dyn StateTime>,
    worker: std::sync::OnceLock<Option<std::sync::Mutex<Worker>>>,
    said: Said,
}

impl ServiceStore {
    /// A store over `files` that also sends to the service at `address`. Nothing is dialled until
    /// the first write (or read) that needs the service.
    pub fn new(files: FileStore, address: impl Into<String>, clock: &prova_clock::Clock) -> ServiceStore {
        ServiceStore::with_bounds(files, address, Bounds::default(), clock)
    }

    /// A store over `files` that also sends to the state service `name` on this host, on its unix
    /// socket at `socket` (`[state] service = "<name>"`). A socket that is not there is a service that
    /// does not answer: the files serve, said once by name, and what is owed waits in the outbox.
    pub fn named(files: FileStore, name: &str, socket: &std::path::Path, clock: &prova_clock::Clock) -> ServiceStore {
        let mut store = ServiceStore::new(files, format!("unix:{}", socket.display()), clock);
        store.label = format!("{name} ({})", socket.display());
        store
    }

    /// [`ServiceStore::new`] with the machine's bounds named, its time read from `clock`.
    pub fn with_bounds(
        files: FileStore,
        address: impl Into<String>,
        bounds: Bounds,
        clock: &prova_clock::Clock,
    ) -> ServiceStore {
        ServiceStore::with_time(files, address, bounds, Arc::new(ClockTime::new(clock)))
    }

    /// [`ServiceStore::with_bounds`] on a named time source (a [`crate::state_time::ManualTime`] in
    /// the rows, so nothing sleeps).
    pub fn with_time(
        files: FileStore,
        address: impl Into<String>,
        bounds: Bounds,
        time: Arc<dyn StateTime>,
    ) -> ServiceStore {
        let address = address.into();
        ServiceStore {
            files,
            label: address.clone(),
            address,
            bounds,
            time,
            worker: std::sync::OnceLock::new(),
            said: Said::default(),
        }
    }

    /// What this store has said by name so far (an outage, a conflict, a refusal), in order.
    pub fn said(&self) -> Vec<String> {
        self.said.lines()
    }

    /// The file store under it.
    pub fn files(&self) -> &FileStore {
        &self.files
    }

    fn worker(&self) -> Option<std::sync::MutexGuard<'_, Worker>> {
        let slot = self.worker.get_or_init(|| self.start(Machine::new(0, self.bounds)));
        slot.as_ref()?.lock().ok()
    }

    /// Start the worker thread over `machine`.
    fn start(&self, machine: Machine) -> Option<std::sync::Mutex<Worker>> {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        let in_flight = Arc::new(InFlight::default());
        let host = Host {
            machine,
            files: self.files.clone(),
            address: self.address.clone(),
            label: self.label.clone(),
            bounds: self.bounds,
            wire: None,
            owed: HashMap::new(),
            rt,
            time: Arc::clone(&self.time),
            in_flight: Arc::clone(&in_flight),
            seen: std::collections::HashSet::new(),
            said: self.said.clone(),
            over_cap: String::new(),
        };
        let earlier = self.files.keys(Kind::Outbox).unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("prova-state-wire".into()).spawn(move || work(host, earlier, rx)).ok()?;
        Some(std::sync::Mutex::new(Worker { tx, in_flight }))
    }

    /// The longest a call waits on the worker: a dial, a send and a read back, each bounded.
    fn patience(&self) -> Duration {
        Duration::from_millis(self.bounds.reply.saturating_mul(4))
    }

    /// Leave a durable envelope for a write the service is owed, then hand it to the worker.
    fn owe(&self, kind: Kind, key: String, bytes: &[u8]) {
        // The worker first: it lists what earlier stores left owed before this write joins them.
        let worker = self.worker();
        let env = Envelope {
            kind: kind.name().into(),
            key,
            unsent: false,
            bytes: base64::engine::general_purpose::STANDARD.encode(bytes),
        };
        let ms = self.time.wall_ms();
        let id = format!("{ms:013}-{}-{}", std::process::id(), OUTBOX_SEQ.fetch_add(1, Ordering::Relaxed));
        let Ok(json) = serde_json::to_vec(&env) else { return };
        // The file store's own copy is already written; an outbox that cannot be written costs the
        // service this record, never the run.
        if let Err(e) = self.files.put(Kind::Outbox, &id, &json) {
            if !SAID_UNOWED.swap(true, Ordering::Relaxed) {
                crate::errln!(
                    "prova: the state outbox {} could not be written ({e}): this run's {} record stays in its \
                     files and will not reach the state service {}",
                    self.files.location(Kind::Outbox),
                    kind.name(),
                    self.label
                );
            }
            return;
        }
        if let Some(w) = worker {
            let _ = w.tx.send(Cmd::Queue(id, env));
        }
    }

    /// Wait (up to `bound`) until every write owed to the service is confirmed there. `Unclear` when
    /// some are still owed at the bound: they stay in the outbox and are sent when the service answers.
    pub fn flush(&self, bound: Duration) -> StateResult<()> {
        let Some(w) = self.worker() else { return Ok(()) };
        let (tx, rx) = mpsc::channel();
        if w.tx.send(Cmd::Flush(bound, tx)).is_err() {
            return Ok(());
        }
        rx.recv_timeout(bound + self.patience())
            .unwrap_or_else(|_| Err(StateError::Unclear(format!("the state service {} did not settle", self.label))))
    }

    fn remote_get(&self, kind: Kind, key: &str) -> Option<Vec<u8>> {
        // Reuse is never read from the service (D's ruling 2), and the latest run is this host's own.
        if kind != Kind::Runs {
            return None;
        }
        let w = self.worker()?;
        let (tx, rx) = mpsc::channel();
        w.tx.send(Cmd::Get(kind, key.into(), tx)).ok()?;
        rx.recv_timeout(self.patience()).ok()?
    }
}

impl Drop for ServiceStore {
    fn drop(&mut self) {
        // Close the worker's queue. A send or read back on the wire is given its answer (at most
        // patience); with nothing on the wire, return at once, whatever the machine's state.
        // Whatever the worker has not confirmed is in the outbox already, and the next store sends it.
        if let Some(Some(w)) = self.worker.take() {
            if let Ok(w) = w.into_inner() {
                let Worker { tx, in_flight } = w;
                drop(tx);
                in_flight.wait_out(self.patience());
            }
        }
    }
}

impl StateStore for ServiceStore {
    fn put(&self, kind: Kind, key: &str, bytes: &[u8]) -> StateResult<()> {
        self.files.put(kind, key, bytes)?;
        if kind == Kind::Runs {
            self.owe(kind, key.into(), bytes);
        }
        Ok(())
    }

    fn get(&self, kind: Kind, key: &str) -> StateResult<Option<Vec<u8>>> {
        match self.files.get(kind, key)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Ok(self.remote_get(kind, key)),
        }
    }

    fn get_at_most(&self, kind: Kind, key: &str, limit: u64) -> StateResult<Option<Vec<u8>>> {
        match self.files.get_at_most(kind, key, limit)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Ok(self.remote_get(kind, key).map(|mut b| {
                b.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
                b
            })),
        }
    }

    fn append(&self, kind: Kind, lines: &[u8]) -> StateResult<()> {
        self.files.append(kind, lines)?;
        match kind {
            Kind::Flakes => self.owe(kind, crate::run_id::new_flake_key(self.time.wall_ms()), lines),
            Kind::Verdicts => self.owe(kind, crate::run_id::new_verdict_key(self.time.wall_ms()), lines),
            _ => {}
        }
        Ok(())
    }

    fn read_log(&self, kind: Kind) -> StateResult<Vec<u8>> {
        self.files.read_log(kind)
    }

    fn keys(&self, kind: Kind) -> StateResult<Vec<String>> {
        self.files.keys(kind)
    }

    fn remove(&self, kind: Kind, key: &str) -> StateResult<()> {
        self.files.remove(kind, key)
    }

    fn prune(&self, kind: Kind, max_age: Duration, now: SystemTime) {
        self.files.prune(kind, max_age, now)
    }

    fn verdicts(&self, keys: &[String]) -> VerdictsRead {
        if keys.is_empty() {
            return VerdictsRead::Found(Default::default());
        }
        let Some(w) = self.worker() else { return VerdictsRead::Unanswered };
        let (tx, rx) = mpsc::channel();
        if w.tx.send(Cmd::Verdicts(keys.to_vec(), tx)).is_err() {
            return VerdictsRead::Unanswered;
        }
        // A first dial (one reply) and the host's read (two) end inside this wait's patience (four).
        rx.recv_timeout(self.patience()).unwrap_or(VerdictsRead::Unanswered)
    }

    fn location(&self, kind: Kind) -> String {
        self.files.location(kind)
    }
}

#[cfg(test)]
#[path = "state_wire_tests.rs"]
mod tests;
