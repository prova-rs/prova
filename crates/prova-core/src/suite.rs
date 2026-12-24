//! The suite runner: discover **suites** and run them across a pool of worker threads, each with
//! **its own Lua state** — true multi-core parallelism, with the *suite* as the dispatched unit.
//!
//! `mlua::Lua` (and the `Function` bodies collected from a file) are `!Send`, so a body collected on
//! one state cannot execute on another thread. The unit of one state is therefore the **suite**: a
//! directory's `suite.lua` groups its declaration files into a suite whose files load into one state, so
//! `Scope.Suite` fixtures are live cached values shared across them (no cross-VM serialization). An
//! ungrouped file is a *singleton* suite — one file, no setup — so the default is exactly per-file
//! parallelism, unchanged. Suites run in parallel; within a suite, cooperative async as before.
//!
//! `discover_suites` builds the grouping; `run_suites` dispatches (inline for one suite / `--jobs 1`,
//! else a worker pool draining a suite queue). The per-state loading + combined plan + per-file
//! `Scope.File` reset + one suite teardown live in `engine::run_suite_files`.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::engine::{run_suite_files, RunConfig};
use crate::model::{Event, Outcome, Reporter, Summary};

/// A **suite**: files that share one Lua state (so `Scope.Suite` fixtures are built once and shared
/// across them). `setup` is an optional `suite.lua` run first (where suite-scoped fixtures live). A
/// lone ungrouped file is a *singleton* suite — one file, no setup — which behaves exactly as before.
#[derive(Clone)]
pub struct Suite {
    pub name: String,
    pub setup: Option<PathBuf>,
    pub files: Vec<PathBuf>,
}

impl Suite {
    fn singleton(file: PathBuf) -> Suite {
        let name = file.file_stem().and_then(|s| s.to_str()).unwrap_or("tests").to_string();
        Suite { name, setup: None, files: vec![file] }
    }

    fn run(&self, reporter: &mut dyn Reporter, config: &RunConfig) -> mlua::Result<Summary> {
        run_suite_files(&self.name, self.setup.as_deref(), &self.files, reporter, config)
    }

    /// The file to blame on a suite-level load/collection error: the setup (it loads first), else
    /// the suite's first file. Best-effort — the error message itself names the exact source line.
    fn error_file(&self) -> Option<String> {
        self.setup
            .as_deref()
            .or_else(|| self.files.first().map(PathBuf::as_path))
            .map(|p| p.to_string_lossy().into_owned())
    }
}

/// Owned counterpart of a node-level `Event`, so results can cross the worker→coordinator channel
/// (the borrowed `Event<'a>` cannot be sent). The coordinator reconstructs an `Event` from these to
/// feed the real reporter on the main thread.
enum OwnedEvent {
    NodeStarted {
        path: String,
    },
    Advised {
        path: String,
        family: String,
        was: i64,
        now: i64,
    },
    Logged {
        path: String,
        lines: Vec<String>,
    },
    Attached {
        path: String,
        name: String,
        file: String,
    },
    RequiresUnmet {
        path: String,
        requires: String,
    },
    NodeReused {
        path: String,
        from: String,
        by_inputs: bool,
        file: Option<String>,
        line: Option<u32>,
        tags: Vec<String>,
    },
    NodeFinished {
        path: String,
        outcome: Outcome,
        duration: Duration,
        assertions: usize,
        asserted_red: bool,
        message: Option<String>,
        file: Option<String>,
        line: Option<u32>,
        promise_reason: Option<String>,
        infra: Option<crate::ledger::Infra>,
        tags: Vec<String>,
    },
}

/// A worker-side `Reporter` that forwards node events (owned) over a channel and drops run-level
/// events — the coordinator owns `RunStarted`/`RunFinished` for the whole suite.
struct ChannelReporter {
    tx: Sender<OwnedEvent>,
}

impl Reporter for ChannelReporter {
    fn event(&mut self, event: &Event) {
        let owned = match event {
            Event::NodeStarted { path } => OwnedEvent::NodeStarted { path: (*path).to_string() },
            Event::Advised { path, family, was, now } => {
                OwnedEvent::Advised { path: (*path).to_string(), family: (*family).to_string(), was: *was, now: *now }
            }
            Event::Logged { path, lines } => OwnedEvent::Logged { path: (*path).to_string(), lines: lines.to_vec() },
            Event::Attached { path, name, file } => {
                OwnedEvent::Attached { path: (*path).to_string(), name: (*name).to_string(), file: (*file).to_string() }
            }
            Event::RequiresUnmet { path, requires } => {
                OwnedEvent::RequiresUnmet { path: (*path).to_string(), requires: (*requires).to_string() }
            }
            Event::NodeReused { path, from, by_inputs, file, line, tags } => OwnedEvent::NodeReused {
                path: (*path).to_string(),
                from: (*from).to_string(),
                by_inputs: *by_inputs,
                file: file.map(str::to_string),
                line: *line,
                tags: tags.to_vec(),
            },
            Event::NodeFinished {
                path,
                outcome,
                duration,
                assertions,
                asserted_red,
                message,
                file,
                line,
                promise_reason,
                infra,
                tags,
            } => OwnedEvent::NodeFinished {
                path: (*path).to_string(),
                outcome: *outcome,
                duration: *duration,
                assertions: *assertions,
                asserted_red: *asserted_red,
                message: message.map(str::to_string),
                file: file.map(str::to_string),
                line: *line,
                promise_reason: promise_reason.map(str::to_string),
                infra: infra.cloned(),
                tags: tags.to_vec(),
            },
            Event::RunStarted | Event::RunFinished { .. } => return,
        };
        // A closed receiver only happens if the coordinator has already torn down; drop silently.
        let _ = self.tx.send(owned);
    }
}

/// Discover node paths for `suite`, loading its setup first — the `--list` view of exactly what a
/// run of this suite would collect (same validations, same selection, same `--promises` filter).
pub fn discover_suite(suite: &Suite, config: &RunConfig) -> mlua::Result<Vec<crate::engine::ListNode>> {
    crate::engine::discover_suite_files(&suite.name, suite.setup.as_deref(), &suite.files, config)
}

/// Recursively collect declaration files under `root` (`*.prova.lua`, plus the accepted
/// `*_test.lua` / `*.test.lua`), or just `[root]` if it
/// is itself a file. Results are sorted for deterministic discovery order.
pub fn discover_files(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if root.is_file() {
        out.push(root.to_path_buf());
        return Ok(out);
    }
    collect_dir(root, &mut out)?;
    out.sort();
    Ok(out)
}

/// Group the tree under `root` into suites: a directory containing a `suite.lua` becomes one suite
/// owning the declaration files in **that directory only** (with `suite.lua` as setup) — never the
/// subtree; subdirectories are discovered independently, so a nested `suite.lua` is its own suite.
/// Every other test file is its own singleton suite. A plain file argument is a singleton suite.
/// Sorted for determinism.
pub fn discover_suites(root: &Path) -> std::io::Result<Vec<Suite>> {
    if root.is_file() {
        return Ok(vec![Suite::singleton(root.to_path_buf())]);
    }
    let mut suites = Vec::new();
    collect_suites(root, &mut suites)?;
    suites.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(suites)
}

fn collect_suites(dir: &Path, out: &mut Vec<Suite>) -> std::io::Result<()> {
    let setup = dir.join("suite.lua");
    let grouped = setup.is_file();

    // Read this directory once, partitioning its own test files from its subdirectories.
    let mut own_tests = Vec::new();
    let mut subdirs = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            subdirs.push(path);
        } else if is_test_file(&path) {
            own_tests.push(path);
        }
    }
    own_tests.sort();
    subdirs.sort();

    // Directory-scoped: a `suite.lua` owns the declaration files in THIS directory only — not the subtree.
    // Subdirectories are always discovered independently, so a nested `suite.lua` is its own suite
    // rather than being swallowed. Sharing across directories is `require`, never silent inheritance.
    if grouped {
        if !own_tests.is_empty() {
            let name = dir.file_name().and_then(|s| s.to_str()).unwrap_or("suite").to_string();
            out.push(Suite { name, setup: Some(setup), files: own_tests });
        }
    } else {
        // Ungrouped: each test file is its own singleton suite.
        for t in own_tests {
            out.push(Suite::singleton(t));
        }
    }
    for sub in subdirs {
        collect_suites(&sub, out)?;
    }
    Ok(())
}

/// Whether a path is a collected declaration file by name. Public so the CLI's diagnostics use
/// the SAME rule discovery does — a second copy of the suffix list would drift, and a stale hint
/// is worse than none.
///
/// The preferred spelling is **`<stem>.prova.lua`** (`_prova.lua` mirrors it): the file prova
/// collects, whatever it declares — tests, fixtures, topologies, reminders — named after the
/// collector, not one role. A non-empty stem is required: bare `prova.lua` is the manifest's
/// companion file (pre-suite `runtime.*` config), never a collected file. The original
/// `_test.lua` / `.test.lua` spellings are accepted quietly, and possibly indefinitely — the
/// retirement question is deferred to 1.0, decided by what the fleet actually did.
pub fn is_test_file(path: &Path) -> bool {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(name) => {
            (name.ends_with(".prova.lua") && name != ".prova.lua")
                || (name.ends_with("_prova.lua") && name != "_prova.lua")
                || name.ends_with("_test.lua")
                || name.ends_with(".test.lua")
        }
        None => false,
    }
}

fn collect_dir(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_dir(&path, out)?;
        } else if is_test_file(&path) {
            out.push(path);
        }
    }
    Ok(())
}

/// Run a whole suite (one or more files) and stream results to `reporter`. Emits one `RunStarted`
/// and one `RunFinished` for the whole suite; per-file node events flow through in between.
///
/// A single file, or `config.concurrency == 1`, runs inline on this thread (no worker pool),
/// preserving the exact single-state path. Otherwise a pool of `min(jobs, files)` worker threads —
/// each with its own Lua state — pulls files off a shared queue and runs them in parallel.
pub fn run_suite(files: &[PathBuf], reporter: &mut dyn Reporter, config: &RunConfig) -> mlua::Result<Summary> {
    let suites: Vec<Suite> = files.iter().cloned().map(Suite::singleton).collect();
    run_suites(&suites, reporter, config)
}

/// Run a set of suites and stream results to `reporter`. Emits one `RunStarted`/`RunFinished` for the
/// whole run; per-file node events flow through in between. **`--jobs` = concurrent suites**: one
/// suite, or `concurrency == 1`, runs inline; otherwise a pool of worker threads (each its own Lua
/// state) runs suites in parallel. Files *within* a suite share that suite's one state.
pub fn run_suites(suites: &[Suite], reporter: &mut dyn Reporter, config: &RunConfig) -> mlua::Result<Summary> {
    let started = Instant::now();
    reporter.event(&Event::RunStarted);
    let watching = config.leaves.as_ref().map(crate::leaves::watch);
    let spawning = config
        .spawns
        .as_ref()
        .zip(config.project_dir())
        .map(|(s, root)| (crate::spawns::watch(s, config.spawns_every_file), root));
    let mut tally = FileTally { inner: reporter, files: BTreeMap::new() };

    let mut summary = if config.concurrency <= 1 || suites.len() <= 1 {
        run_sequential(suites, &mut tally, config)
    } else {
        run_pooled(suites, &mut tally, config)
    };
    let FileTally { inner: reporter, files } = tally;

    // What each proof file started, against the committed record: judged only where the run answered for the file
    // whole ([`crate::spawns`]).
    if let Some((spawning, root)) = spawning {
        let red = spawning.ended(root, &files, &summary.partial_files);
        report_leaf(reporter, &mut summary, crate::spawns::ROW, None, red.as_deref(), Duration::ZERO);
    }

    // Every suite is torn down: what this run started must have ended with it ([`crate::leaves`]).
    // Said when it holds too, so a green run shows it was asked; a run that ran nothing has nothing to say it of.
    if let Some(watching) = watching {
        let asked = Instant::now();
        let left = watching.ended();
        if left.is_some() || summary.passed + summary.failed > 0 {
            report_leaf(reporter, &mut summary, crate::leaves::ROW, None, left.as_deref(), asked.elapsed());
        }
    }
    summary.duration = started.elapsed();
    reporter.event(&Event::RunFinished { summary: &summary });
    Ok(summary)
}

/// Suites run one after another on this thread; node events go straight to the real reporter.
fn run_sequential(suites: &[Suite], reporter: &mut dyn Reporter, config: &RunConfig) -> Summary {
    let mut summary = Summary::default();
    for suite in suites {
        match suite.run(reporter, config) {
            Ok(s) => {
                summary.passed += s.passed;
                summary.failed += s.failed;
                summary.skipped += s.skipped;
                summary.promised += s.promised;
                summary.deselected += s.deselected;
                summary.deselected_paths.extend(s.deselected_paths);
                hold_back(&mut summary, s.claims_held_back);
                summary.pulled_in_paths.extend(s.pulled_in_paths);
                summary.reused += s.reused;
                summary.reused_paths.extend(s.reused_paths);
                summary.reused_inputs.extend(s.reused_inputs);
                summary.input_keys.extend(s.input_keys);
                if summary.dep_info_elsewhere.is_none() {
                    summary.dep_info_elsewhere = s.dep_info_elsewhere;
                }
                for (class, n) in s.switched_off {
                    *summary.switched_off.entry(class).or_insert(0) += n;
                }
                summary.switched_off_paths.extend(s.switched_off_paths);
                summary.reminders_declared += s.reminders_declared;
                summary.partial_files.extend(s.partial_files);
            }
            Err(err) => report_suite_error(reporter, &mut summary, suite, &err.to_string()),
        }
    }
    summary
}

/// A pool of worker threads, each with its own Lua state, draining a shared **suite** queue. The
/// coordinator (this thread) forwards their owned events to the real reporter and tallies.
fn run_pooled(suites: &[Suite], reporter: &mut dyn Reporter, config: &RunConfig) -> Summary {
    let workers = config.concurrency.min(suites.len()).max(1);
    let queue: Arc<Mutex<VecDeque<Suite>>> = Arc::new(Mutex::new(suites.iter().cloned().collect()));
    let (tx, rx) = channel::<OwnedEvent>();
    // Plan-derived facts emit no node events, so they travel on a side channel.
    let (dtx, drx) = channel::<PlanFacts>();

    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let queue = queue.clone();
        let tx = tx.clone();
        let dtx = dtx.clone();
        // Suite-level parallelism is the worker pool; within a suite, cooperative async as before.
        let config = config.clone();
        handles.push(std::thread::spawn(move || {
            let mut sink = ChannelReporter { tx };
            loop {
                // Recover a poisoned lock: the queue is a plain VecDeque, and a panicked worker
                // already failed its own suite — the others should still drain the queue.
                let next = queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front();
                let Some(suite) = next else { break };
                match suite.run(&mut sink, &config) {
                    Ok(s) => {
                        // Plan-derived (not event-derived), so it crosses on its own channel:
                        // `promised` re-tallies from forwarded events, deselection cannot — a leaf that
                        // never ran emits nothing to re-tally FROM, which is the whole reason the
                        // run record has to be told about it explicitly. Reminder declarations are
                        // the same shape: not nodes, so no event ever carries them.
                        let _ = dtx.send(PlanFacts {
                            deselected_paths: s.deselected_paths,
                            switched_off_paths: s.switched_off_paths,
                            claims_held_back: s.claims_held_back,
                            pulled_in_paths: s.pulled_in_paths,
                            reused_paths: s.reused_paths,
                            reused_inputs: s.reused_inputs,
                            input_keys: s.input_keys,
                            switched_off: s.switched_off,
                            reminders_declared: s.reminders_declared,
                            dep_info_elsewhere: s.dep_info_elsewhere,
                            partial_files: s.partial_files,
                        });
                    }
                    Err(err) => {
                        // Surface a collection/load error as a synthetic failed node for the suite.
                        let path = suite.name.clone();
                        let message = err.to_string();
                        let file = suite.error_file();
                        sink.event(&Event::NodeStarted { path: &path });
                        sink.event(&Event::NodeFinished {
                            path: &path,
                            outcome: Outcome::Failed,
                            duration: Duration::ZERO,
                            assertions: 0,
                            asserted_red: false,
                            message: Some(&message),
                            file: file.as_deref(),
                            line: None,
                            promise_reason: None,
                            infra: None,
                            tags: &[],
                        });
                    }
                }
            }
        }));
    }
    // Drop our own senders so the receivers close once every worker has finished.
    drop(tx);
    drop(dtx);

    let mut summary = Summary::default();
    while let Ok(event) = rx.recv() {
        forward(reporter, &mut summary, event);
    }
    for handle in handles {
        let _ = handle.join();
    }
    for facts in drx.iter() {
        summary.deselected += facts.deselected_paths.len();
        summary.deselected_paths.extend(facts.deselected_paths);
        hold_back(&mut summary, facts.claims_held_back);
        summary.pulled_in_paths.extend(facts.pulled_in_paths);
        summary.reused += facts.reused_paths.len();
        summary.reused_paths.extend(facts.reused_paths);
        summary.reused_inputs.extend(facts.reused_inputs);
        summary.input_keys.extend(facts.input_keys);
        if summary.dep_info_elsewhere.is_none() {
            summary.dep_info_elsewhere = facts.dep_info_elsewhere;
        }
        for (class, n) in facts.switched_off {
            *summary.switched_off.entry(class).or_insert(0) += n;
        }
        summary.switched_off_paths.extend(facts.switched_off_paths);
        summary.reminders_declared += facts.reminders_declared;
        summary.partial_files.extend(facts.partial_files);
    }
    summary
}

/// Join one suite's held-back claims to the run's: two suites may each hold back a leaf of one claim.
fn hold_back(summary: &mut Summary, claims: std::collections::BTreeMap<String, Vec<String>>) {
    for (claim, leaves) in claims {
        let held = summary.claims_held_back.entry(claim).or_default();
        held.extend(leaves);
        held.sort();
    }
}

/// What a pooled suite's PLAN decided, which no node event carries: the leaves it deselected, the
/// passes it carried forward under `--resume`, the switched-off class counts, and how many
/// reminders it declared (not tests — see `Summary::reminders_declared`). A struct and not a tuple
/// because the facts grow, and a positional fourth `Vec<String>` beside the first is a swap
/// waiting to happen.
struct PlanFacts {
    deselected_paths: Vec<String>,
    switched_off_paths: std::collections::BTreeMap<String, String>,
    claims_held_back: std::collections::BTreeMap<String, Vec<String>>,
    pulled_in_paths: Vec<String>,
    reused_paths: Vec<String>,
    /// Which of those input-keyed reuse carried (path → origin run), and every computed input key.
    reused_inputs: std::collections::BTreeMap<String, String>,
    input_keys: std::collections::BTreeMap<String, String>,
    switched_off: std::collections::BTreeMap<String, usize>,
    reminders_declared: usize,
    dep_info_elsewhere: Option<String>,
    partial_files: std::collections::BTreeSet<String>,
}

/// Reconstruct an `Event` from an `OwnedEvent`, forward it to the reporter, and tally finishes.
fn forward(reporter: &mut dyn Reporter, summary: &mut Summary, event: OwnedEvent) {
    match event {
        OwnedEvent::NodeStarted { path } => {
            reporter.event(&Event::NodeStarted { path: &path });
        }
        OwnedEvent::Advised { path, family, was, now } => {
            reporter.event(&Event::Advised { path: &path, family: &family, was, now });
        }
        OwnedEvent::Logged { path, lines } => reporter.event(&Event::Logged { path: &path, lines: &lines }),
        OwnedEvent::Attached { path, name, file } => {
            reporter.event(&Event::Attached { path: &path, name: &name, file: &file });
        }
        OwnedEvent::RequiresUnmet { path, requires } => {
            reporter.event(&Event::RequiresUnmet { path: &path, requires: &requires });
        }
        OwnedEvent::NodeReused { path, from, by_inputs, file, line, tags } => {
            reporter.event(&Event::NodeReused {
                path: &path,
                from: &from,
                by_inputs,
                file: file.as_deref(),
                line,
                tags: &tags,
            });
        }
        OwnedEvent::NodeFinished {
            path,
            outcome,
            duration,
            assertions,
            asserted_red,
            message,
            file,
            line,
            promise_reason,
            infra,
            tags,
        } => {
            summary.tally(outcome);
            reporter.event(&Event::NodeFinished {
                path: &path,
                outcome,
                duration,
                assertions,
                asserted_red,
                message: message.as_deref(),
                file: file.as_deref(),
                line,
                promise_reason: promise_reason.as_deref(),
                infra: infra.as_ref(),
                tags: &tags,
            });
        }
    }
}

fn report_suite_error(reporter: &mut dyn Reporter, summary: &mut Summary, suite: &Suite, message: &str) {
    report_leaf(reporter, summary, &suite.name, suite.error_file().as_deref(), Some(message), Duration::ZERO);
}

/// A verdict no test's body gave, as a leaf of its own: red when there is a message.
fn report_leaf(
    reporter: &mut dyn Reporter,
    summary: &mut Summary,
    path: &str,
    file: Option<&str>,
    red: Option<&str>,
    duration: Duration,
) {
    let outcome = if red.is_some() { Outcome::Failed } else { Outcome::Passed };
    reporter.event(&Event::NodeStarted { path });
    summary.tally(outcome);
    reporter.event(&Event::NodeFinished {
        path,
        outcome,
        duration,
        assertions: 0,
        asserted_red: false,
        message: red,
        file,
        line: None,
        promise_reason: None,
        infra: None,
        tags: &[],
    });
}

/// Each proof file's passes and other outcomes, as the run's rows are reported: what [`crate::spawns`] judges a file
/// by. Every event goes on to the reporter unchanged.
struct FileTally<'a> {
    inner: &'a mut dyn Reporter,
    files: BTreeMap<String, (usize, usize)>,
}

impl Reporter for FileTally<'_> {
    fn event(&mut self, event: &Event) {
        match event {
            Event::NodeFinished { outcome, file: Some(file), .. } => {
                let row = self.files.entry((*file).to_string()).or_default();
                if *outcome == Outcome::Passed {
                    row.0 += 1;
                } else {
                    row.1 += 1;
                }
            }
            Event::NodeReused { file: Some(file), .. } => self.files.entry((*file).to_string()).or_default().1 += 1,
            _ => {}
        }
        self.inner.event(event);
    }
}
