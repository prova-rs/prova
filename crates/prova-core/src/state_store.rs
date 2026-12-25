//! Where Prova's shared state is kept: one small trait, [`StateStore`], and its one in-tree
//! implementation, [`FileStore`] (docs/plans/INIT-DISTRIBUTED.md, step 1).
//!
//! Three kinds of state outlive a run and are worth reading from another host: the input-keyed
//! reuse store ([`crate::reuse`]), the flake ledger ([`crate::ledger::append_flakes`]) and the run
//! records (the CLI's `last-run.json` and `runs/<run-id>.json`). Each is reached only through this
//! trait, so a later backend (the `prova.state.v1` wire) can stand where the files do without any
//! caller learning about it.
//!
//! The file store is the layout Prova has always written, byte for byte and path for path: moving
//! the I/O behind the trait changed no file on disk. Each kind keeps the durability its writer had
//! (a reuse entry is written to a temp name and renamed; a run record is written in place), because
//! this step moves code, never guarantees.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Why a [`StateStore`] call did not do what it was asked.
///
/// The three answers a caller must tell apart: the store said no ([`StateError::Refused`]), the store
/// may or may not have done it ([`StateError::Unclear`]), or the I/O under it failed
/// ([`StateError::Io`]).
///
/// `Unclear` is reserved for a backend whose write went unanswered (a remote store whose reply never
/// came): the write may have landed, so the caller reads back by value rather than assuming either
/// way (INIT-DISTRIBUTED, rule 5). The file store never produces it; it answers `Io`, and `Refused`
/// for a malformed key.
#[derive(Debug)]
pub enum StateError {
    /// The store refused the request by name (a malformed key); nothing was read or written.
    Refused(String),
    /// The write went unanswered, so whether it landed is unknown: read back by value to find out.
    Unclear(String),
    /// The I/O under the store failed.
    Io(std::io::Error),
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Refused(why) => write!(f, "the state store refused: {why}"),
            StateError::Unclear(why) => {
                write!(f, "the state store did not answer, so the write may or may not have landed: {why}")
            }
            // An I/O failure reads exactly as it always has: callers print it in their own messages.
            StateError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for StateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StateError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StateError {
    fn from(e: std::io::Error) -> StateError {
        StateError::Io(e)
    }
}

/// A [`StateStore`] call's result.
pub type StateResult<T> = Result<T, StateError>;

/// Which state a record or log belongs to. A kind is either keyed (whole records by key) or a log
/// (lines appended in order); [`Kind::is_log`] says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Kind {
    /// Input-keyed passes ([`crate::reuse::Entry`]), one record per reuse key.
    Reuse,
    /// The flake ledger ([`crate::ledger::FlakeEvent`]): a log, one JSON line per event.
    Flakes,
    /// Run records kept by run id: the runs that were not green, and planted runs.
    Runs,
    /// The latest record of a subject, by the subject's name: [`LAST_RUN_KEY`] is the last run's
    /// record (`last-run.json`).
    Last,
    /// Records written to the file store that have not yet been confirmed on the state service
    /// (`[state] service`, [`crate::state_wire`]), one envelope per write, keyed in write order.
    /// Local to this host and never on the wire: it is how an append made while the service does not
    /// answer reaches the service later, so the swarm-wide record never gaps over an outage.
    Outbox,
    /// Verdicts ([`crate::verdict::Verdict`]): a log, one JSON line per verdict, appended by every run
    /// that keys its leaves, so the swarm's store counts each execution and each carry.
    Verdicts,
}

impl Kind {
    /// Every kind, in a fixed order.
    pub const ALL: [Kind; 6] = [Kind::Reuse, Kind::Flakes, Kind::Runs, Kind::Last, Kind::Outbox, Kind::Verdicts];

    /// Whether this kind is a log (append and read whole) rather than keyed records.
    pub fn is_log(self) -> bool {
        matches!(self, Kind::Flakes | Kind::Verdicts)
    }

    /// The kind's name, for messages and a future wire.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Reuse => "reuse",
            Kind::Flakes => "flakes",
            Kind::Runs => "runs",
            Kind::Last => "last",
            Kind::Outbox => "outbox",
            Kind::Verdicts => "verdicts",
        }
    }
}

/// The [`Kind::Verdicts`] log's basename under `var/`.
pub const VERDICTS_LOG: &str = "verdicts.jsonl";

/// The [`Kind::Last`] key of the last run's record.
pub const LAST_RUN_KEY: &str = "run";

/// The directory under the state directory that holds [`Kind::Runs`] records.
pub const RUNS_DIR: &str = "runs";

/// The directory under the state directory that holds [`Kind::Outbox`] envelopes.
pub const OUTBOX_DIR: &str = "state-outbox";

/// Prova's shared state, by kind. Synchronous and small: a keyed kind writes, reads, lists and
/// removes whole records; a log kind appends lines and reads them back in order.
///
/// An absent record reads as `Ok(None)` and an absent log as empty, never as an error: a package
/// that has never run has nothing yet, and that is not a failure. A key is a single path-free name
/// (no separator, no leading dot); a store refuses any other ([`StateError::Refused`]). Asking a
/// keyed operation of a log kind, or a log operation of a keyed kind, is an `Unsupported` I/O error.
pub trait StateStore: std::fmt::Debug + Send + Sync {
    /// Write `bytes` as the whole record `key` of `kind`, replacing any record already there, with
    /// the durability the kind has always had in this store.
    fn put(&self, kind: Kind, key: &str, bytes: &[u8]) -> StateResult<()>;

    /// The record `key` of `kind`, or `Ok(None)` when there is none.
    fn get(&self, kind: Kind, key: &str) -> StateResult<Option<Vec<u8>>>;

    /// [`StateStore::get`], reading at most `limit` bytes: a record longer than that comes back
    /// cut at `limit`, so a caller that bounds what it reads (`run show`'s 16 MiB) never holds more
    /// than its bound, however large the record is. Absent is `Ok(None)`.
    fn get_at_most(&self, kind: Kind, key: &str, limit: u64) -> StateResult<Option<Vec<u8>>>;

    /// Append `lines` (whole, newline-terminated lines) to `kind`'s log in one write, so concurrent
    /// appenders never interleave inside a line.
    fn append(&self, kind: Kind, lines: &[u8]) -> StateResult<()>;

    /// `kind`'s log as written, in append order; empty when nothing was appended.
    fn read_log(&self, kind: Kind) -> StateResult<Vec<u8>>;

    /// The keys `kind` holds, sorted. A kind nothing was written to holds none.
    fn keys(&self, kind: Kind) -> StateResult<Vec<String>>;

    /// Drop the record `key` of `kind`. Dropping one that is not there is not an error.
    fn remove(&self, kind: Kind, key: &str) -> StateResult<()>;

    /// Drop `kind`'s records older than `max_age` as of `now`, and whatever half-written leftovers
    /// the store keeps beside them. `now` is the caller's (the host reads the clock; the store never
    /// does). Best-effort: a prune that fails costs space, never a verdict.
    fn prune(&self, kind: Kind, max_age: Duration, now: SystemTime);

    /// Where this store keeps `kind`, spelled for a person reading a message.
    fn location(&self, kind: Kind) -> String;

    /// The verdicts a shared store holds under each verdict key in `keys`, bounded both ways. A store
    /// with no service to ask answers [`VerdictsRead::NoService`], and its reader reads its own files.
    fn verdicts(&self, keys: &[String]) -> VerdictsRead {
        let _ = keys;
        VerdictsRead::NoService
    }
}

/// What a store answered when asked for verdicts by key ([`StateStore::verdicts`]).
#[derive(Debug)]
#[non_exhaustive]
pub enum VerdictsRead {
    /// The store has no service to ask: the reader reads its own files.
    NoService,
    /// The service predates the call (UNIMPLEMENTED): the reader reads its own files.
    Unimplemented,
    /// The service did not answer within the read's bound, or refused it: whether a green exists is
    /// unknown, so every leaf runs.
    Unanswered,
    /// The verdicts held under each key asked, newest first, at most the bound per key. A key the
    /// service holds nothing under is absent; a record this reader can't read is skipped.
    Found(std::collections::BTreeMap<String, Vec<crate::verdict::Verdict>>),
}

/// The file store: Prova's state as files under its state directory (`var`), and the reuse store
/// under its own directory (`reuse`, shared across checkouts under `PROVA_VAR_DIR`).
///
/// | kind | file |
/// |---|---|
/// | `Reuse` | `<reuse>/<key>.json`, written to `<reuse>/.<key>.<pid>.<n>.tmp` and renamed |
/// | `Flakes` | `<var>/flakes.jsonl`, appended |
/// | `Runs` | `<var>/runs/<key>.json`, written in place |
/// | `Last` | `<var>/last-<key>.json`, written in place (`last-run.json`) |
/// | `Outbox` | `<var>/state-outbox/<key>.json`, written to a temp name, synced, renamed, dir synced |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStore {
    var: PathBuf,
    reuse: PathBuf,
}

impl FileStore {
    /// A store over the state directory `var` and the reuse store directory `reuse`. Nothing is
    /// created until something is written.
    pub fn new(var: impl Into<PathBuf>, reuse: impl Into<PathBuf>) -> FileStore {
        FileStore { var: var.into(), reuse: reuse.into() }
    }

    /// The directory a keyed kind's records live in, or the log file of a log kind.
    pub fn home_of(&self, kind: Kind) -> PathBuf {
        match kind {
            Kind::Reuse => self.reuse.clone(),
            Kind::Flakes => self.var.join(crate::ledger::FLAKES_LEDGER),
            Kind::Runs => self.var.join(RUNS_DIR),
            Kind::Last => self.var.clone(),
            Kind::Outbox => self.var.join(OUTBOX_DIR),
            Kind::Verdicts => self.var.join(VERDICTS_LOG),
        }
    }

    /// The file that holds record `key` of keyed `kind` (unchecked: for messages and readers that
    /// print where a record was read from).
    pub fn path_of(&self, kind: Kind, key: &str) -> PathBuf {
        let (prefix, _) = affixes(kind);
        self.home_of(kind).join(format!("{prefix}{key}.json"))
    }

    fn keyed(&self, kind: Kind, key: &str) -> StateResult<PathBuf> {
        if kind.is_log() {
            return Err(unsupported(kind, "keyed records").into());
        }
        check_key(key)?;
        Ok(self.path_of(kind, key))
    }

    fn log(&self, kind: Kind) -> std::io::Result<PathBuf> {
        if !kind.is_log() {
            return Err(unsupported(kind, "a log"));
        }
        Ok(self.home_of(kind))
    }
}

/// The store a package's `[state]` section asks for (INIT-DISTRIBUTED steps 3 and 4): with no
/// `service`, the file store itself, exactly as Prova has always kept its state; with one, a
/// [`crate::state_wire::ServiceStore`] that writes the same files first and also sends the flake
/// ledger and run records to the service it names ([`target_of`]: a bare name is this host's socket
/// for that service, anything else an explicit address).
pub fn open(files: FileStore, service: Option<&str>, clock: &prova_clock::Clock) -> Box<dyn StateStore> {
    let Some(service) = service.map(str::trim).filter(|s| !s.is_empty()) else { return Box::new(files) };
    match target_of(service, run_dir().as_deref()) {
        ServiceTarget::Named { name, socket: None } => {
            say_once(&format!(
                "prova: [state] service = {name:?} names a state service, and no {RUN_DIR_ENV} says where its socket \
                 is: run under a house launch, or set it from `anemnez layout path --run`; this run keeps its state \
                 in its files"
            ));
            Box::new(files)
        }
        #[cfg(feature = "grpc")]
        ServiceTarget::Named { name, socket: Some(socket) } => {
            Box::new(crate::state_wire::ServiceStore::named(files, &name, &socket, clock))
        }
        #[cfg(feature = "grpc")]
        ServiceTarget::Address(address) => Box::new(crate::state_wire::ServiceStore::new(files, address, clock)),
        #[cfg(not(feature = "grpc"))]
        _ => {
            say_once(&format!(
                "prova: [state] service = {service:?} needs a prova built with grpc; this run keeps its state in its files"
            ));
            Box::new(files)
        }
    }
}

fn say_once(line: &str) {
    static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        crate::errln!("{line}");
    }
}

/// The environment variable naming this host's run directory, where a state service named by a bare
/// name keeps its socket ([`run_dir`]).
pub const RUN_DIR_ENV: &str = "ANEMNEZ_RUN_DIR";

/// The suffix of a named service's socket in the run directory: `<run dir>/<name>.api.sock`.
pub const SOCKET_SUFFIX: &str = ".api.sock";

/// What `[state] service` names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceTarget {
    /// A bare service name (`prova-state`): this host's socket for it, `<run dir>/<name>.api.sock`, or
    /// `None` when this host has no run directory.
    Named { name: String, socket: Option<PathBuf> },
    /// An explicit address, dialled as written: `http://host:port`, `host:port`, `unix:<path>`, or an
    /// absolute socket path.
    Address(String),
}

/// Whether `service` is a bare service name: letters, digits, `.`, `_` and `-` only, not leading with
/// a dot, so no scheme, no port and no path.
pub fn is_bare_name(service: &str) -> bool {
    !service.is_empty()
        && !service.starts_with('.')
        && service.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// What `service` names on a host whose run directory is `run_dir`: a bare name is its socket there,
/// anything else is an explicit address.
pub fn target_of(service: &str, run_dir: Option<&std::path::Path>) -> ServiceTarget {
    let service = service.trim();
    if !is_bare_name(service) {
        return ServiceTarget::Address(service.to_string());
    }
    let socket = run_dir.map(|d| d.join(format!("{service}{SOCKET_SUFFIX}")));
    ServiceTarget::Named { name: service.to_string(), socket }
}

/// This host's run directory, where a named state service keeps its socket: `$ANEMNEZ_RUN_DIR`, set to
/// an absolute path, and nothing else. Prova never guesses it: the one writer is the host's layout
/// resolver, through each launch that runs Prova (D m/63990), so a guess would be a second resolver,
/// wrong wherever the layout's root moved. Unset, a named service isn't dialled, and [`open`] says why.
pub fn run_dir() -> Option<PathBuf> {
    run_dir_from(std::env::var_os(RUN_DIR_ENV))
}

/// [`run_dir`] over a handed-in environment value.
pub fn run_dir_from(env: Option<std::ffi::OsString>) -> Option<PathBuf> {
    env.map(PathBuf::from).filter(|d| d.is_absolute())
}

/// The file-name prefix and suffix of a keyed kind's records.
fn affixes(kind: Kind) -> (&'static str, &'static str) {
    match kind {
        Kind::Last => ("last-", ".json"),
        _ => ("", ".json"),
    }
}

fn unsupported(kind: Kind, what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Unsupported, format!("the {} state is not {what}", kind.name()))
}

fn check_key(key: &str) -> StateResult<()> {
    if key.is_empty() || key.starts_with('.') || key.contains(['/', '\\', '\0']) {
        return Err(StateError::Refused(format!("{key:?} is not a state key")));
    }
    Ok(())
}

/// Each reuse put's own temp name within this process: two puts of one key at once (the MCP face runs
/// runs concurrently in-process) never write, or rename, each other's half-written file.
static PUT_SEQ: AtomicU64 = AtomicU64::new(0);

fn absent_is_none<T>(r: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl StateStore for FileStore {
    fn put(&self, kind: Kind, key: &str, bytes: &[u8]) -> StateResult<()> {
        let at = self.keyed(kind, key)?;
        let dir = self.home_of(kind);
        std::fs::create_dir_all(&dir)?;
        match kind {
            // Whole to a temp name of this put's own, then renamed: a reader never sees half an entry,
            // a killed run leaves no torn one, and a concurrent put of the same key never renames this
            // one's half-written bytes into place.
            Kind::Reuse => {
                let n = PUT_SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp = dir.join(format!(".{key}.{}.{n}.tmp", std::process::id()));
                std::fs::write(&tmp, bytes)?;
                Ok(std::fs::rename(&tmp, at)?)
            }
            // An outbox envelope is the only copy of "this still has to reach the service", so it is
            // durable before the call returns: synced under a temp name, renamed, and the rename synced.
            Kind::Outbox => {
                let n = PUT_SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp = dir.join(format!(".{key}.{}.{n}.tmp", std::process::id()));
                let mut f = std::fs::File::create(&tmp)?;
                f.write_all(bytes)?;
                f.sync_all()?;
                drop(f);
                std::fs::rename(&tmp, at)?;
                Ok(std::fs::File::open(&dir)?.sync_all()?)
            }
            // A run record is written in place, as the CLI always has.
            _ => Ok(std::fs::write(at, bytes)?),
        }
    }

    fn get(&self, kind: Kind, key: &str) -> StateResult<Option<Vec<u8>>> {
        Ok(absent_is_none(std::fs::read(self.keyed(kind, key)?))?)
    }

    fn get_at_most(&self, kind: Kind, key: &str, limit: u64) -> StateResult<Option<Vec<u8>>> {
        use std::io::Read as _;
        let file = match std::fs::File::open(self.keyed(kind, key)?) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn append(&self, kind: Kind, lines: &[u8]) -> StateResult<()> {
        let at = self.log(kind)?;
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(at)?;
        // One write: concurrent appenders (a stress run beside a gate) never interleave inside a line.
        Ok(f.write_all(lines)?)
    }

    fn read_log(&self, kind: Kind) -> StateResult<Vec<u8>> {
        Ok(absent_is_none(std::fs::read(self.log(kind)?))?.unwrap_or_default())
    }

    fn keys(&self, kind: Kind) -> StateResult<Vec<String>> {
        if kind.is_log() {
            return Err(unsupported(kind, "keyed records").into());
        }
        let (prefix, suffix) = affixes(kind);
        let Some(dir) = absent_is_none(std::fs::read_dir(self.home_of(kind)))? else { return Ok(Vec::new()) };
        let mut keys: Vec<String> = dir
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter_map(|n| n.strip_prefix(prefix)?.strip_suffix(suffix).map(str::to_string))
            .filter(|k| check_key(k).is_ok())
            .collect();
        keys.sort();
        Ok(keys)
    }

    fn remove(&self, kind: Kind, key: &str) -> StateResult<()> {
        Ok(absent_is_none(std::fs::remove_file(self.keyed(kind, key)?)).map(|_| ())?)
    }

    fn prune(&self, kind: Kind, max_age: Duration, now: SystemTime) {
        // Only a kind with a directory of its own is swept whole: every file in it ages, so a stray
        // temp of any spelling (`.<key>.<pid>.tmp` or `.<key>.<pid>.<n>.tmp`) goes with the records.
        // The latest records share the state directory with everything else, and a log is never aged.
        if !matches!(kind, Kind::Reuse | Kind::Runs) {
            return;
        }
        let Ok(dir) = std::fs::read_dir(self.home_of(kind)) else { return };
        for e in dir.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > max_age);
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    fn location(&self, kind: Kind) -> String {
        self.home_of(kind).display().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_in(tag: &str) -> (PathBuf, FileStore) {
        let dir = std::env::temp_dir().join(format!("prova-state-store-ut-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = FileStore::new(dir.join("var"), dir.join("reuse"));
        (dir, store)
    }

    /// Every keyed kind writes a record and reads the same bytes back, from the file its layout names.
    #[test]
    fn each_keyed_kind_round_trips_at_its_own_path() {
        let (dir, store) = store_in("roundtrip");
        for (kind, key, file) in [
            (Kind::Reuse, "abc123", "reuse/abc123.json"),
            (Kind::Runs, "run-1-2", "var/runs/run-1-2.json"),
            (Kind::Last, LAST_RUN_KEY, "var/last-run.json"),
        ] {
            let bytes = format!("{{\"kind\":\"{}\"}}", kind.name()).into_bytes();
            store.put(kind, key, &bytes).unwrap();
            assert_eq!(store.get(kind, key).unwrap().as_deref(), Some(bytes.as_slice()), "{kind:?}");
            assert_eq!(std::fs::read(dir.join(file)).unwrap(), bytes, "{kind:?} lives at {file}");
            store.put(kind, key, b"second").unwrap();
            assert_eq!(store.get(kind, key).unwrap().as_deref(), Some(&b"second"[..]), "a put replaces");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An absent record is no record, never an error, in a store that was never written.
    #[test]
    fn an_absent_key_reads_as_none() {
        let (dir, store) = store_in("absent");
        for kind in [Kind::Reuse, Kind::Runs, Kind::Last] {
            assert_eq!(store.get(kind, "nothing-here").unwrap(), None, "{kind:?}");
            assert!(store.keys(kind).unwrap().is_empty(), "{kind:?}");
        }
        assert!(store.read_log(Kind::Flakes).unwrap().is_empty(), "an unwritten log is empty");
        assert!(!dir.exists(), "reading creates nothing");
    }

    /// A bounded read never holds more than its bound: a record past it comes back cut at the bound, one
    /// within it whole, and an absent one as none (`run show`'s 16 MiB, never read whole first).
    #[test]
    fn a_bounded_read_holds_at_most_its_bound() {
        let (_dir, store) = store_in("bounded");
        store.put(Kind::Runs, "big", &[b'x'; 100]).unwrap();
        assert_eq!(store.get_at_most(Kind::Runs, "big", 11).unwrap().map(|b| b.len()), Some(11));
        assert_eq!(store.get_at_most(Kind::Runs, "big", 1000).unwrap().map(|b| b.len()), Some(100));
        assert_eq!(store.get_at_most(Kind::Runs, "nothing-here", 11).unwrap(), None);
    }

    /// A log keeps every append, in order, and a second append never truncates the first.
    #[test]
    fn a_log_reads_back_its_appends_in_order() {
        let (dir, store) = store_in("log");
        store.append(Kind::Flakes, b"{\"n\":1}\n").unwrap();
        store.append(Kind::Flakes, b"{\"n\":2}\n{\"n\":3}\n").unwrap();
        let text = String::from_utf8(store.read_log(Kind::Flakes).unwrap()).unwrap();
        assert_eq!(text.lines().collect::<Vec<_>>(), ["{\"n\":1}", "{\"n\":2}", "{\"n\":3}"]);
        assert_eq!(std::fs::read_to_string(dir.join("var/flakes.jsonl")).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Keys list sorted and only as records (no temp file, no stranger), and a removed key is gone;
    /// removing it again is not an error.
    #[test]
    fn keys_list_and_remove_drops_one() {
        let (dir, store) = store_in("list");
        for key in ["run-3-1", "run-1-1", "run-2-1"] {
            store.put(Kind::Runs, key, b"{}").unwrap();
        }
        std::fs::create_dir_all(dir.join("var/runs/patches")).unwrap();
        std::fs::write(dir.join("var/runs/.run-9-1.json.7.tmp"), "{}").unwrap();
        store.put(Kind::Last, LAST_RUN_KEY, b"{}").unwrap();
        std::fs::write(dir.join("var/flakes.jsonl"), "").unwrap();
        assert_eq!(store.keys(Kind::Runs).unwrap(), ["run-1-1", "run-2-1", "run-3-1"]);
        assert_eq!(store.keys(Kind::Last).unwrap(), [LAST_RUN_KEY], "only last-*.json in the state dir");
        store.remove(Kind::Runs, "run-2-1").unwrap();
        assert_eq!(store.keys(Kind::Runs).unwrap(), ["run-1-1", "run-3-1"]);
        assert_eq!(store.get(Kind::Runs, "run-2-1").unwrap(), None);
        store.remove(Kind::Runs, "run-2-1").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A key is one name: a separator or a leading dot is refused, and a kind is asked only what it is.
    #[test]
    fn a_key_is_one_name_and_a_kind_only_does_what_it_is() {
        let (dir, store) = store_in("refuse");
        for bad in ["", "../x", "a/b", "a\\b", ".hidden"] {
            let e = store.put(Kind::Runs, bad, b"{}").unwrap_err();
            assert!(matches!(e, StateError::Refused(_)), "{bad:?}: {e:?}");
        }
        let unsupported = |e: StateError| matches!(e, StateError::Io(e) if e.kind() == std::io::ErrorKind::Unsupported);
        assert!(unsupported(store.put(Kind::Flakes, "k", b"{}").unwrap_err()));
        assert!(unsupported(store.append(Kind::Runs, b"{}\n").unwrap_err()));
        assert!(unsupported(store.keys(Kind::Flakes).unwrap_err()));
        assert!(!dir.exists(), "a refusal writes nothing");
    }

    /// The seam's error says which kind of failure it is: a malformed key is refused by name, and an
    /// I/O failure reads exactly as the io::Error under it, so no caller's message changed.
    #[test]
    fn a_malformed_key_is_refused_and_io_reads_as_io() {
        let (dir, store) = store_in("typed");
        for bad in ["", "../x", ".hidden"] {
            for e in [store.put(Kind::Reuse, bad, b"{}").unwrap_err(), store.get(Kind::Runs, bad).unwrap_err()] {
                assert!(matches!(e, StateError::Refused(_)), "{bad:?}: {e:?}");
            }
        }
        let inner = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "the disk said no");
        let said = inner.to_string();
        assert_eq!(StateError::from(inner).to_string(), said, "Io displays as the io::Error");
        let unclear = StateError::Unclear("no answer from the leader".into()).to_string();
        assert!(unclear.contains("no answer from the leader") && unclear != "no answer from the leader", "{unclear}");
        assert!(!dir.exists(), "a refusal writes nothing");
    }

    /// `[state] service`: a bare name is this host's socket for that service in the run directory, and
    /// anything with a scheme, a port or a path is an explicit address, dialled as written.
    #[test]
    fn a_bare_service_name_is_this_hosts_socket_and_an_address_stays_one() {
        let run = std::path::Path::new("/run/dir");
        assert_eq!(
            target_of("prova-state", Some(run)),
            ServiceTarget::Named { name: "prova-state".into(), socket: Some(run.join("prova-state.api.sock")) }
        );
        assert_eq!(target_of(" prova-state ", None), ServiceTarget::Named { name: "prova-state".into(), socket: None });
        for address in ["http://127.0.0.1:7171", "127.0.0.1:7171", "unix:/tmp/s.sock", "/tmp/s.sock", "./s.sock"] {
            assert_eq!(target_of(address, Some(run)), ServiceTarget::Address(address.into()), "{address}");
        }
        assert!(!is_bare_name(".hidden") && !is_bare_name("") && !is_bare_name("a b"));
    }

    /// D m/63990: the run directory is `$ANEMNEZ_RUN_DIR` when absolute, and nothing else: no platform
    /// default is guessed, and a relative value is not one. Red before: unset read as Application Support.
    #[test]
    fn the_run_directory_is_the_env_and_never_a_guess() {
        assert_eq!(run_dir_from(Some("/r".into())), Some(PathBuf::from("/r")));
        assert_eq!(run_dir_from(None), None, "unset is no run directory, never a guessed one");
        assert_eq!(run_dir_from(Some("rel".into())), None, "a relative value is not one");
    }

    /// A prune ages records on the time it is handed, never on a clock of its own: the same files are
    /// kept a second before their age passes the bound and dropped a second after (no sleeping).
    #[test]
    fn prune_ages_on_the_time_it_is_handed() {
        let (dir, store) = store_in("handed-now");
        store.put(Kind::Reuse, "k", b"{}").unwrap();
        std::fs::write(dir.join("reuse/.k.1.tmp"), "{").unwrap();
        std::fs::write(dir.join("reuse/.k.1.7.tmp"), "{").unwrap();
        let written = std::fs::metadata(dir.join("reuse/k.json")).unwrap().modified().unwrap();
        let max_age = Duration::from_secs(3600);
        store.prune(Kind::Reuse, max_age, written + max_age - Duration::from_secs(1));
        assert!(store.get(Kind::Reuse, "k").unwrap().is_some(), "a second short of its age: kept");
        assert!(dir.join("reuse/.k.1.7.tmp").exists(), "a fresh temp is kept too");
        store.prune(Kind::Reuse, max_age, written + max_age + Duration::from_secs(1));
        assert_eq!(store.get(Kind::Reuse, "k").unwrap(), None, "a second past its age: dropped");
        assert!(!dir.join("reuse/.k.1.tmp").exists(), "an old-named stray temp goes");
        assert!(!dir.join("reuse/.k.1.7.tmp").exists(), "a per-call stray temp goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two puts of one reuse key at once in one process (the MCP face runs runs concurrently) each
    /// write their own temp file: the record is always one whole put, never one put's bytes renamed
    /// into place while the other is still writing them.
    #[test]
    fn concurrent_puts_of_one_key_never_mix() {
        let (dir, store) = store_in("concurrent");
        let a = format!("{{\"p\":\"{}\"}}", "a".repeat(1 << 20));
        let b = format!("{{\"p\":\"{}\"}}", "b".repeat(600 << 10));
        let whole = |bytes: &[u8]| bytes == a.as_bytes() || bytes == b.as_bytes();
        std::thread::scope(|s| {
            for payload in [&a, &b] {
                let (store, whole) = (&store, &whole);
                s.spawn(move || {
                    for i in 0..20 {
                        store.put(Kind::Reuse, "same", payload.as_bytes()).unwrap_or_else(|e| panic!("put {i}: {e}"));
                        let seen = store.get(Kind::Reuse, "same").unwrap().unwrap_or_default();
                        assert!(whole(&seen), "put {i}: read {} bytes, not one whole put", seen.len());
                    }
                });
            }
        });
        let last = store.get(Kind::Reuse, "same").unwrap().unwrap();
        assert!(whole(&last), "the record is one whole put ({} bytes)", last.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A prune drops the aged records of its kind and the temp files beside them, and leaves the
    /// latest records and the log alone.
    #[test]
    fn prune_ages_out_a_kinds_records_only() {
        let (dir, store) = store_in("prune");
        store.put(Kind::Reuse, "k", b"{}").unwrap();
        std::fs::write(dir.join("reuse/.k.1.tmp"), "{").unwrap();
        store.put(Kind::Last, LAST_RUN_KEY, b"{}").unwrap();
        store.append(Kind::Flakes, b"{}\n").unwrap();
        let now = SystemTime::now();
        store.prune(Kind::Reuse, Duration::from_secs(3600), now);
        assert!(store.get(Kind::Reuse, "k").unwrap().is_some(), "fresh survives");
        let later = now + Duration::from_secs(60);
        for kind in Kind::ALL {
            if kind != Kind::Runs {
                store.prune(kind, Duration::ZERO, later);
            }
        }
        assert_eq!(store.get(Kind::Reuse, "k").unwrap(), None, "aged out");
        assert!(!dir.join("reuse/.k.1.tmp").exists(), "the stray temp file goes too");
        assert!(store.get(Kind::Last, LAST_RUN_KEY).unwrap().is_some(), "the last run is never aged");
        assert!(!store.read_log(Kind::Flakes).unwrap().is_empty(), "a log is never aged");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
