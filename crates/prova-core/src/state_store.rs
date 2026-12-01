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
use std::time::{Duration, SystemTime};

/// Which state a record or log belongs to. A kind is either keyed (whole records by key) or a log
/// (lines appended in order); [`Kind::is_log`] says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
}

impl Kind {
    /// Every kind, in a fixed order.
    pub const ALL: [Kind; 4] = [Kind::Reuse, Kind::Flakes, Kind::Runs, Kind::Last];

    /// Whether this kind is a log (append and read whole) rather than keyed records.
    pub fn is_log(self) -> bool {
        matches!(self, Kind::Flakes)
    }

    /// The kind's name, for messages and a future wire.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Reuse => "reuse",
            Kind::Flakes => "flakes",
            Kind::Runs => "runs",
            Kind::Last => "last",
        }
    }
}

/// The [`Kind::Last`] key of the last run's record.
pub const LAST_RUN_KEY: &str = "run";

/// The directory under the state directory that holds [`Kind::Runs`] records.
pub const RUNS_DIR: &str = "runs";

/// Prova's shared state, by kind. Synchronous and small: a keyed kind writes, reads, lists and
/// removes whole records; a log kind appends lines and reads them back in order.
///
/// An absent record reads as `Ok(None)` and an absent log as empty, never as an error: a package
/// that has never run has nothing yet, and that is not a failure. A key is a single path-free name
/// (no separator, no leading dot); a store refuses any other with `InvalidInput`. Asking a keyed
/// operation of a log kind, or a log operation of a keyed kind, is `Unsupported`.
pub trait StateStore: std::fmt::Debug + Send + Sync {
    /// Write `bytes` as the whole record `key` of `kind`, replacing any record already there, with
    /// the durability the kind has always had in this store.
    fn put(&self, kind: Kind, key: &str, bytes: &[u8]) -> std::io::Result<()>;

    /// The record `key` of `kind`, or `Ok(None)` when there is none.
    fn get(&self, kind: Kind, key: &str) -> std::io::Result<Option<Vec<u8>>>;

    /// [`StateStore::get`], reading at most `limit` bytes: a record longer than that comes back
    /// cut at `limit`, so a caller that bounds what it reads (`run show`'s 16 MiB) never holds more
    /// than its bound, however large the record is. Absent is `Ok(None)`.
    fn get_at_most(&self, kind: Kind, key: &str, limit: u64) -> std::io::Result<Option<Vec<u8>>>;

    /// Append `lines` (whole, newline-terminated lines) to `kind`'s log in one write, so concurrent
    /// appenders never interleave inside a line.
    fn append(&self, kind: Kind, lines: &[u8]) -> std::io::Result<()>;

    /// `kind`'s log as written, in append order; empty when nothing was appended.
    fn read_log(&self, kind: Kind) -> std::io::Result<Vec<u8>>;

    /// The keys `kind` holds, sorted. A kind nothing was written to holds none.
    fn keys(&self, kind: Kind) -> std::io::Result<Vec<String>>;

    /// Drop the record `key` of `kind`. Dropping one that is not there is not an error.
    fn remove(&self, kind: Kind, key: &str) -> std::io::Result<()>;

    /// Drop `kind`'s records older than `max_age`, and whatever half-written leftovers the store
    /// keeps beside them. Best-effort: a prune that fails costs space, never a verdict.
    fn prune(&self, kind: Kind, max_age: Duration);

    /// Where this store keeps `kind`, spelled for a person reading a message.
    fn location(&self, kind: Kind) -> String;
}

/// The file store: Prova's state as files under its state directory (`var`), and the reuse store
/// under its own directory (`reuse`, shared across checkouts under `PROVA_VAR_DIR`).
///
/// | kind | file |
/// |---|---|
/// | `Reuse` | `<reuse>/<key>.json`, written to `<reuse>/.<key>.<pid>.tmp` and renamed |
/// | `Flakes` | `<var>/flakes.jsonl`, appended |
/// | `Runs` | `<var>/runs/<key>.json`, written in place |
/// | `Last` | `<var>/last-<key>.json`, written in place (`last-run.json`) |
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
        }
    }

    /// The file that holds record `key` of keyed `kind` (unchecked: for messages and readers that
    /// print where a record was read from).
    pub fn path_of(&self, kind: Kind, key: &str) -> PathBuf {
        let (prefix, _) = affixes(kind);
        self.home_of(kind).join(format!("{prefix}{key}.json"))
    }

    fn keyed(&self, kind: Kind, key: &str) -> std::io::Result<PathBuf> {
        if kind.is_log() {
            return Err(unsupported(kind, "keyed records"));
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

fn check_key(key: &str) -> std::io::Result<()> {
    if key.is_empty() || key.starts_with('.') || key.contains(['/', '\\', '\0']) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{key:?} is not a state key")));
    }
    Ok(())
}

fn absent_is_none<T>(r: std::io::Result<T>) -> std::io::Result<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl StateStore for FileStore {
    fn put(&self, kind: Kind, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        let at = self.keyed(kind, key)?;
        let dir = self.home_of(kind);
        std::fs::create_dir_all(&dir)?;
        match kind {
            // Whole to a temp name, then renamed: a reader never sees half an entry, and a killed run
            // leaves no torn one (crate::reuse, unchanged).
            Kind::Reuse => {
                let tmp = dir.join(format!(".{key}.{}.tmp", std::process::id()));
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, at)
            }
            // A run record is written in place, as the CLI always has.
            _ => std::fs::write(at, bytes),
        }
    }

    fn get(&self, kind: Kind, key: &str) -> std::io::Result<Option<Vec<u8>>> {
        absent_is_none(std::fs::read(self.keyed(kind, key)?))
    }

    fn get_at_most(&self, kind: Kind, key: &str, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
        use std::io::Read as _;
        let file = match std::fs::File::open(self.keyed(kind, key)?) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }

    fn append(&self, kind: Kind, lines: &[u8]) -> std::io::Result<()> {
        let at = self.log(kind)?;
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(at)?;
        // One write: concurrent appenders (a stress run beside a gate) never interleave inside a line.
        f.write_all(lines)
    }

    fn read_log(&self, kind: Kind) -> std::io::Result<Vec<u8>> {
        Ok(absent_is_none(std::fs::read(self.log(kind)?))?.unwrap_or_default())
    }

    fn keys(&self, kind: Kind) -> std::io::Result<Vec<String>> {
        if kind.is_log() {
            return Err(unsupported(kind, "keyed records"));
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

    fn remove(&self, kind: Kind, key: &str) -> std::io::Result<()> {
        absent_is_none(std::fs::remove_file(self.keyed(kind, key)?)).map(|_| ())
    }

    fn prune(&self, kind: Kind, max_age: Duration) {
        // Only a kind with a directory of its own is swept whole (stray temp files included); the
        // latest records share the state directory with everything else, and a log is never aged.
        if !matches!(kind, Kind::Reuse | Kind::Runs) {
            return;
        }
        let Ok(dir) = std::fs::read_dir(self.home_of(kind)) else { return };
        let now = SystemTime::now();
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
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{bad:?}");
        }
        assert_eq!(store.put(Kind::Flakes, "k", b"{}").unwrap_err().kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(store.append(Kind::Runs, b"{}\n").unwrap_err().kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(store.keys(Kind::Flakes).unwrap_err().kind(), std::io::ErrorKind::Unsupported);
        assert!(!dir.exists(), "a refusal writes nothing");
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
        store.prune(Kind::Reuse, Duration::from_secs(3600));
        assert!(store.get(Kind::Reuse, "k").unwrap().is_some(), "fresh survives");
        std::thread::sleep(Duration::from_millis(5));
        for kind in Kind::ALL {
            if kind != Kind::Runs {
                store.prune(kind, Duration::ZERO);
            }
        }
        assert_eq!(store.get(Kind::Reuse, "k").unwrap(), None, "aged out");
        assert!(!dir.join("reuse/.k.1.tmp").exists(), "the stray temp file goes too");
        assert!(store.get(Kind::Last, LAST_RUN_KEY).unwrap().is_some(), "the last run is never aged");
        assert!(!store.read_log(Kind::Flakes).unwrap().is_empty(), "a log is never aged");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
