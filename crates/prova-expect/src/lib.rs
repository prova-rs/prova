//! prova-expect — prova's assertion core: the `t:expect` matchers, `:eventually`, snapshots, the
//! structural compare/display helpers, and the per-test record ([`TestRun`]) they write.
//!
//! It is its own crate so every Lua host links ONE implementation: the prova engine, and a host
//! that embeds prova's proof API in a VM of its own (Substrate's vault proof host). Everything here
//! is `Send`: the per-test record is shared through [`RunHandle`] (`Arc<Mutex<…>>`), never an
//! `Rc<RefCell<…>>`, so a host built with mlua's `send` feature links it unchanged. In prova's own
//! single-threaded engine the lock is uncontended. No lock is ever held across an `.await`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

#[allow(unused_imports)]
use mlua::{Lua, Table, UserData, UserDataMethods, Value};

mod matchers;
pub use matchers::*;

/// What `:eventually` reads the time from and waits on. A host whose proofs run on a clock of its
/// own (a manual clock a test advances, an injected one) hands its own to [`set_waiter`]; without
/// one, `:eventually` uses [`SystemWaiter`], the real time. Prova names no clock library: a host
/// adapts whichever it uses in a few lines.
#[cfg(feature = "eventually")]
pub trait Waiter: Send + Sync {
    /// Now, as time since an origin of the waiter's choosing: only differences are read.
    fn now(&self) -> Duration;
    /// Resolves once `duration` has passed on this waiter's clock.
    fn sleep(&self, duration: Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>>;
}

/// The real time: a monotonic clock and tokio's timer.
#[cfg(feature = "eventually")]
pub struct SystemWaiter {
    origin: std::time::Instant,
}

#[cfg(feature = "eventually")]
impl Default for SystemWaiter {
    fn default() -> Self {
        Self { origin: std::time::Instant::now() }
    }
}

#[cfg(feature = "eventually")]
impl Waiter for SystemWaiter {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
    fn sleep(&self, duration: Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// The waiter `:eventually` uses in `lua`, kept in the VM's app data.
#[cfg(feature = "eventually")]
#[derive(Clone)]
struct WaiterSlot(Arc<dyn Waiter>);

/// Make `waiter` the one `:eventually` reads and waits on in `lua` (until set again).
#[cfg(feature = "eventually")]
pub fn set_waiter(lua: &Lua, waiter: Arc<dyn Waiter>) {
    lua.set_app_data(WaiterSlot(waiter));
}

/// The waiter set for `lua`, or the real time.
#[cfg(feature = "eventually")]
pub(crate) fn waiter_of(lua: &Lua) -> Arc<dyn Waiter> {
    lua.app_data_ref::<WaiterSlot>()
        .map_or_else(|| Arc::new(SystemWaiter::default()) as Arc<dyn Waiter>, |w| w.0.clone())
}

/// What `t:skip(reason)` raises: a host's runner reads the record's `skip`, not the error text.
pub const SKIP_SENTINEL: &str = "__prova_skip__";

/// The assertion methods every host's test context (`t`) carries — `t:expect(subject, label?)`,
/// `t:skip(reason)`, `t:expect_all(fn)` — added to the host's own context type, so prova's engine
/// and an embedding host give a proof exactly the same `t`. `run_of` reaches the test's record.
pub fn add_expect_methods<T: UserData + 'static, M: UserDataMethods<T>>(methods: &mut M, run_of: fn(&T) -> &RunHandle) {
    // A label is only ever reported, so it is taken as bytes and read lossily: one built from a byte slice of a tool's
    // output can start inside a multibyte glyph, and that must never fail the proof it describes (archetype gate
    // c9a0012d4124: `out:sub(-2000)` cut swift test's ✔).
    methods.add_method("expect", move |lua, this, (subject, label): (Value, Option<mlua::String>)| {
        let label = label.map(|l| l.to_string_lossy().to_string());
        lua.create_userdata(Matcher { subject, label, negated: false, run: run_of(this).clone(), probe: None })
    });

    // `t:advise{ family = "leg_vocabulary", was = 2798, now = 2807 }`: record an advisory measure. It
    // returns, so a test may advise several families and then skip or pass; it never fails a test.
    methods.add_method("advise", move |_, this, entry: mlua::Table| -> mlua::Result<()> {
        let family: String = entry
            .get::<Option<String>>("family")?
            .filter(|f| !f.is_empty())
            .ok_or_else(|| mlua::Error::RuntimeError("t:advise needs a family (a non-empty string)".into()))?;
        let number = |key: &str| -> mlua::Result<i64> {
            entry
                .get::<Option<i64>>(key)?
                .ok_or_else(|| mlua::Error::RuntimeError(format!("t:advise needs {key} (an integer) for {family:?}")))
        };
        let advice = Advice { was: number("was")?, now: number("now")?, family: family.clone() };
        lock(run_of(this)).advice.push(advice);
        Ok(())
    });

    // A skip's reason is only ever reported too: read lossily, as the expect label is.
    methods.add_method("skip", move |_, this, reason: mlua::String| -> mlua::Result<()> {
        lock(run_of(this)).skip = Some(reason.to_string_lossy().to_string());
        Err(mlua::Error::RuntimeError(SKIP_SENTINEL.into()))
    });

    // Soft assertions: run `body` collecting every failed assertion instead of aborting on the
    // first, then fail once with all of them. The record's lock is never held across the body.
    methods.add_method("expect_all", move |_, this, body: mlua::Function| {
        let run = run_of(this);
        let prev = {
            let mut r = lock(run);
            std::mem::replace(&mut r.soft, true)
        };
        let outcome = body.call::<()>(());
        let failures = {
            let mut r = lock(run);
            r.soft = prev;
            std::mem::take(&mut r.soft_failures)
        };
        outcome?; // propagate a real error (or a `skip`) raised inside the block
        if failures.is_empty() {
            return Ok(());
        }
        let combined = format!("{} soft assertion(s) failed:\n    - {}", failures.len(), failures.join("\n    - "));
        lock(run).failure = Some(combined.clone());
        Err(mlua::Error::RuntimeError(combined))
    });
}

/// One test's record: what its assertions wrote.
#[derive(Default)]
pub struct TestRun {
    pub assertions: usize,
    pub failure: Option<String>,
    pub skip: Option<String>,
    /// What `t:advise{ family, was, now }` recorded: an advisory measure that moved, reported beside the
    /// test's outcome and never changing it, so a reader (Herald) can act on it by kind, not by words.
    pub advice: Vec<Advice>,
    /// What `ctx:log(msg)` wrote, in order and bounded ([`Logs`]): reported beside the test's outcome (prova's JUnit
    /// `<system-out>`).
    pub logs: Logs,
    /// What `t:attach` stored, in order: each attachment's name and the path of its copy.
    pub attachments: Vec<(String, String)>,
    /// Inside `t:expect_all(...)`, a failed assertion is collected here instead of aborting, so the
    /// block reports *every* failure. `soft` is the active flag; `soft_failures` accumulates.
    pub soft: bool,
    pub soft_failures: Vec<String>,
    /// Snapshot context for `matches_snapshot` (where `.snap` files live, the key base, update mode,
    /// and a per-test counter for auto-named snapshots). `None` when the test has no source file path.
    pub snapshot: Option<SnapshotCtx>,
}

/// A test's `ctx:log` lines, bounded so a row that logs in a loop holds neither memory nor a report of every line:
/// the first [`Logs::KEPT`] and the last [`Logs::KEPT`] are kept, with how many were left out between, and each line
/// is cut at [`Logs::LINE`] characters.
#[derive(Default, Debug)]
pub struct Logs {
    head: Vec<String>,
    tail: std::collections::VecDeque<String>,
    left_out: usize,
}

impl Logs {
    /// Lines kept at each end.
    pub const KEPT: usize = 100;
    /// The longest line kept, in characters; a longer one is cut and says so.
    pub const LINE: usize = 2000;

    pub fn push(&mut self, line: String) {
        let line = match line.char_indices().nth(Self::LINE) {
            Some((at, _)) => format!("{}… (cut at {} characters)", &line[..at], Self::LINE),
            None => line,
        };
        if self.head.len() < Self::KEPT {
            self.head.push(line);
            return;
        }
        self.tail.push_back(line);
        if self.tail.len() > Self::KEPT {
            self.tail.pop_front();
            self.left_out += 1;
        }
    }

    /// The kept lines in order, a `… N lines left out` line where any were.
    pub fn lines(&self) -> Vec<String> {
        let gap = (self.left_out > 0).then(|| format!("… {} lines left out", self.left_out));
        self.head.iter().cloned().chain(gap).chain(self.tail.iter().cloned()).collect()
    }
}

/// One advisory measure a test reports: `family` went from `was` to `now`. It changes no verdict: a
/// census the User ruled advisory says what grew this way, and the test then passes or skips as before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub family: String,
    pub was: i64,
    pub now: i64,
}

/// The shared handle to a test's record: every matcher of the test writes through it.
pub type RunHandle = Arc<Mutex<TestRun>>;

/// A fresh, empty record.
pub fn new_run() -> RunHandle {
    Arc::new(Mutex::new(TestRun::default()))
}

/// Lock a shared value. A poisoned lock (a panic while held) still yields its data: the record is
/// plain counters and strings, never left half-invariant, and a test run must report, not abort.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Per-test snapshot state: everything `matches_snapshot` needs to locate and key a `.snap` file.
pub struct SnapshotCtx {
    /// `<test-file-dir>/snapshots`.
    pub dir: PathBuf,
    /// The test-file stem — the `.snap` filename prefix (`<stem>__<key>.snap`).
    pub stem: String,
    /// A slug of the test's node path — the base for auto-named snapshots (`<slug>-<n>`).
    pub key_base: String,
    /// `--update-snapshots`: write instead of compare.
    pub update: bool,
    /// Increments per *unnamed* `matches_snapshot` in this test, so several are distinct.
    pub counter: usize,
    /// Shared registry to record each referenced `.snap` into (for unreferenced reconciliation).
    pub registry: Option<SnapshotRegistry>,
}

/// A thread-safe set of every `.snap` file referenced during a run — shared across worker Lua states
/// so the CLI can find untouched (orphaned) snapshots afterward.
pub type SnapshotRegistry = Arc<Mutex<std::collections::HashSet<PathBuf>>>;

/// A duration in prova's grammar: a number with an optional unit — "250ms", "30s", "5m", or a bare
/// number read as seconds.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    if let Some(x) = s.strip_suffix("ms") {
        return x.trim().parse::<f64>().ok().map(Duration::from_secs_f64).map(|d| d / 1000);
    }
    if let Some(x) = s.strip_suffix('s') {
        return x.trim().parse::<f64>().ok().map(Duration::from_secs_f64);
    }
    if let Some(x) = s.strip_suffix('m') {
        return x.trim().parse::<f64>().ok().map(|m| Duration::from_secs_f64(m * 60.0));
    }
    s.parse::<f64>().ok().map(Duration::from_secs_f64)
}

#[cfg(test)]
mod logs_tests {
    use super::Logs;

    /// The first and last [`Logs::KEPT`] lines are kept with the count left out between; a short log is kept whole.
    #[test]
    fn a_long_log_keeps_both_ends_and_says_what_it_left_out() {
        let mut short = Logs::default();
        (1..=3).for_each(|i| short.push(format!("l{i}")));
        assert_eq!(short.lines(), ["l1", "l2", "l3"]);
        let mut long = Logs::default();
        (1..=Logs::KEPT * 2 + 7).for_each(|i| long.push(format!("l{i}")));
        let lines = long.lines();
        assert_eq!(lines.len(), Logs::KEPT * 2 + 1);
        assert_eq!(lines[0], "l1");
        assert_eq!(lines[Logs::KEPT - 1], format!("l{}", Logs::KEPT));
        assert_eq!(lines[Logs::KEPT], "… 7 lines left out");
        assert_eq!(lines[Logs::KEPT + 1], format!("l{}", Logs::KEPT + 8));
        assert_eq!(lines.last().map(String::as_str), Some(format!("l{}", Logs::KEPT * 2 + 7).as_str()));
        let mut wide = Logs::default();
        wide.push("é".repeat(Logs::LINE + 1));
        assert_eq!(wide.lines()[0], format!("{}… (cut at {} characters)", "é".repeat(Logs::LINE), Logs::LINE));
    }
}
