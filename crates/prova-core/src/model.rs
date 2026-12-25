//! Pure engine types: outcomes, node identity, options, and the reporting/event seam.
//!
//! Nothing here touches Lua, so these are the stable vocabulary the executor, reporters, and
//! (future) load/param drivers share. The event stream (below) is the seam that lets a
//! console reporter, a JUnit writer, and a load-metrics aggregator all consume execution
//! without the executor knowing about any of them.

use std::io::Write;
use std::time::Duration;

/// Index into the collection arena.
pub type NodeIx = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Skipped,
    /// An **open promise**: a leaf under a `promises` flag whose body is (expectedly) red — a proof
    /// authored ahead of its implementation. Distinct from `Failed` so CI stays green while the
    /// promise is open; a promised leaf that *passes* is reported as `Failed` demanding graduation
    /// to `proves`, so the flag can never outlive its implementation.
    Promised,
}

impl Outcome {
    /// The one spelling of each outcome on every wire prova writes — the JSON event stream and the
    /// run journal read the same word, so a reader of one can read the other.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed => "failed",
            Outcome::Skipped => "skipped",
            Outcome::Promised => "promised",
        }
    }
}

/// The parameter bindings that make a node's identity unique.
///
/// Empty today for every node, but it is part of node identity *now* so that when parameterized
/// tests / property generators land, `foo[lang=rust]` and `foo[lang=java]` are already distinct,
/// selectable, individually-reportable units — no identity retrofit.
#[derive(Debug, Clone, Default)]
pub struct Params(pub Vec<(String, String)>);

impl Params {
    /// The `[k=v,...]` suffix appended to a node's name to disambiguate cases.
    pub fn suffix(&self) -> String {
        if self.0.is_empty() {
            return String::new();
        }
        let inner = self.0.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(",");
        format!("[{inner}]")
    }
}

/// A declared need for an external resource, with readers-writer semantics. `shared = false` is an
/// exclusive (writer) hold — `prova.writes`; `shared = true` is a concurrent reader — `prova.reads`.
/// The scheduler uses these to co-schedule the parallelizable set so declared resources never
/// collide.
#[derive(Debug, Clone)]
pub struct ResourceReq {
    pub token: String,
    pub shared: bool,
    /// Machine scope: the lock file lives in a machine-wide directory instead of the package's
    /// `var/`, so the hold spans every repo on the box, not just every prova at this home.
    pub machine: bool,
}

/// Per-unit options parsed from the Lua `opts` table.
///
/// `timeout` is parsed and carried now (the plumbing) even though enforcement is a later
/// increment — see the deadline seam in `engine::run_node`.
#[derive(Debug, Clone, Default)]
pub struct UnitOpts {
    pub timeout: Option<Duration>,
    /// The LIVENESS bound, spelled as `shell.run` spells it: kill only when a window passes with no
    /// sign of life, never merely because the work is slow
    /// (docs/design/lifecycle.md#falsify-bounds-a-hanging-mutant). `timeout` prices the whole task;
    /// this one bounds death.
    pub idle_timeout: Option<Duration>,
    pub tags: Vec<String>,
    /// Units this one depends on, as arena indices (resolved from `depends_on` handles). A unit is
    /// skipped (not failed) if any transitive dependency leaf failed or was skipped.
    pub depends_on: Vec<NodeIx>,
    /// The locks this unit takes (`locks = { prova.writes("cargo"), … }`): the scheduler gates
    /// concurrency on them within the run, and the same holds are taken as file locks so they
    /// bind across every prova instance at this package's home — `-j`, a second agent, CI on
    /// the same box: one house rule (docs/design/architecture.md, the locks section).
    pub locks: Vec<ResourceReq>,
    /// Process-wide exclusive: never run concurrently with anything (sugar for an exclusive hold on
    /// a global token every other unit reads).
    pub serial: bool,
    /// Capabilities this unit needs (e.g. `"docker"`). If any is unavailable the unit is **skipped**
    /// (not failed), with a reason — so a suite degrades gracefully where a dependency is missing.
    pub requires: Vec<String>,
    /// The opt-in class this unit belongs to (`switch = "ut"`): **off unless thrown** — deselected
    /// from every run whose thrown-switch set does not include it, fail-closed at the declaration
    /// site (docs/design/manifest.md#switches-not-env-capabilities). Intent, not a host fact:
    /// `requires` says what the WORLD must provide, a switch says someone must ASK. Inherits down
    /// from groups and `suite.config`; a leaf under several switched scopes needs them all thrown.
    pub switch: Option<String>,
    /// The `promises` flag — **test-level only**: `Some(reason)` marks a proof authored ahead of its
    /// implementation. The reason is always a non-empty string — context is forced from day
    /// one, and it graduates into the `proves` context. Red body → the `Promised` outcome; green
    /// body → a failure demanding graduation (convert the flag to `proves` or remove it). A test
    /// either carries the flag or it is a full proof — there is no inheritance and no
    /// `promises = false`.
    pub promises: Option<String>,
    /// `covers` — addresses of the external obligations this proof discharges (a doc-claim anchor,
    /// a ticket). Test-level, like `promises`: an obligation is discharged by an assertion, and a
    /// container has none of its own. Plain data, so it lives here rather than beside the body.
    pub covers: Vec<String>,
    /// The `proves` attribute — **test-level only**: graduated context. `Some(context)` carries
    /// the why behind a finished proof (usually the converted reason of a promise that graduated,
    /// or retrofitted onto an existing test) in the test itself, where a reviewer cannot miss
    /// it. Runtime-inert — pass is pass, fail is fail — and mutually exclusive with `promises`:
    /// while the work is open its context lives in the promise flag.
    pub proves: Option<String>,
    /// `inputs` — the package-root-relative paths/globs this unit's verdict reads
    /// (docs/plans/resume.md#phase-2). Declaring them is the opt-in to input-keyed reuse: under
    /// `--reuse`, a prior PASS whose inputs (and declaring file, leaf path and prova version) are
    /// byte-identical is carried forward even though the tree around it changed. Inherits down from
    /// groups. Empty means the default, sound behavior: always execute.
    pub inputs: Vec<String>,
    /// `inputs = { live = "<why>" }`: the verdict reads what no glob can name (it boots a live
    /// system, or reads the clock or the network), said with why. A live unit is never carried, and
    /// a live group makes every leaf in it live, whatever inputs it or they declare.
    pub live: Option<String>,
    /// `tools` — command lines whose stdout joins the reuse key: inputs that live outside the tree
    /// (a toolchain's version: `rustc -vV`). Without them, a pass carried by `inputs` could be
    /// another compiler's verdict. Inherits down from groups; meaningful only beside `inputs`.
    pub tools: Vec<String>,
}

/// One reminder's evaluated state — the attention account's vocabulary (docs/design/reminders.md).
///
/// Deliberately NOT an [`Outcome`]: a reminder is not a test, never enters the run tally, and its
/// states answer a different question ("does the world owe us attention?") than pass/fail answers
/// ("is the system correct?"). Two accounts, strictly separated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReminderState {
    /// The condition evaluated false — armed and observing, the world holds still. Silence in
    /// the run output: a watcher with nothing to report says nothing.
    Watching,
    /// The condition evaluated true — attention is owed. `why` is the condition's own report of
    /// what the world did (a truthy string return), when it gave one.
    Due { why: Option<String> },
    /// The condition could not run (capability absent, or it raised). Never impersonates
    /// `Watching`: a tripwire that could not look is not a tripwire that saw nothing.
    Unevaluated { reason: String },
}

/// One reminder, evaluated: identity, instruction, declaration site, and state.
#[derive(Debug, Clone)]
pub struct ReminderOutcome {
    pub name: String,
    /// The instruction — what to DO when this fires. A reminder's discharge is an act, so this is
    /// what it carries instead of an assertion.
    pub message: String,
    /// Free-form tags (same grammar as tests), for addressing which DUE reminders a context heeds.
    pub tags: Vec<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub state: ReminderState,
}

/// The read-only view of this run's account that a reminder condition receives — evaluated after
/// the proof phase, so "all proofs green" / "all promises fulfilled" / "nothing owed" are one-line
/// conditions. Carries NO reminder state: reminders cannot observe reminders (one pass, one
/// direction — evidence first, attention second).
#[derive(Debug, Clone, Default)]
pub struct ReminderAccount {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    /// Open promises in this run (the `promised` count of the headline).
    pub promised: usize,
    /// The obligation ledger's remainder — open promises, unproven claims, dangling covers — as
    /// `prova owed` would count it. Supplied by the caller (the reconciliation lives CLI-side).
    pub owed: usize,
    /// This run's measurements (name → value), so a condition can read the same scalar a ratchet
    /// gates on — the pre-authorship (future) surface of the claim the proof adjudicates in the past
    /// (docs/design/verifiers.md). Exposed to the `when` closure as `account.measurements[name]`.
    pub measurements: Vec<(String, f64)>,
    /// This run's wall time, in milliseconds — "the build is now taking too long" is a condition
    /// over this, never a hard-coded engine limit
    /// (docs/design/reminders.md#duration-drift-is-attention). Exposed as `account.duration_ms`.
    pub duration_ms: f64,
    /// The banked baselines (metric name → committed value, every set merged), so a drift policy
    /// compares against what was deliberately banked — `account.baselines[name]`. Empty when the
    /// package has banked nothing.
    pub baselines: Vec<(String, f64)>,
    /// Every claim/backlog anchor, with its properties. Exposed to `when` as `account.specs`
    /// (an array of `{ address, kind, recorded?, due?, props }`), so draw-down policies compose
    /// over the properties: the sliding window is `date.days_since(o.recorded) > 30`, the hard
    /// deadline is `date.past(o.due)`, and a custom `props.owner` is the author's own workflow
    /// (docs/design/lifecycle.md#anchor-records-when-it-was-captured).
    pub specs: Vec<SpecItem>,
}

/// One declared `prova.remind`, as `collect_reminders` harvests it WITHOUT evaluating — the row
/// `prova reminders` shows before a run has filled in a state. Same identity a `ReminderOutcome`
/// carries (name/message/tags/file/line), minus the state a run produces.
#[derive(Debug, Clone)]
pub struct ReminderListing {
    pub name: String,
    pub message: String,
    pub tags: Vec<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// One spec-lane anchor — claim or backlog, with its properties — as a reminder condition sees it.
#[derive(Debug, Clone)]
pub struct SpecItem {
    /// `path#id`, the address a proof would name in `covers`.
    pub address: String,
    /// `"claim"` or `"backlog"` — so a condition can draw down one state and not the other.
    pub kind: String,
    /// The anchor's `key=value` properties, verbatim — blessed (`recorded`, `due`) and custom
    /// alike. The Lua view flattens the blessed pair onto the row and nests the whole map as
    /// `props`, so custom keys can never shadow `address`/`kind`.
    pub props: std::collections::BTreeMap<String, String>,
}

/// One deputed case — a verdict another verifier produced, conducted and adopted by a proof
/// (docs/design/verifiers.md). Never a node: the deputy owns selection, re-runs, and
/// falsification; prova owns the account.
#[derive(Debug, Clone)]
pub struct DeputedCase {
    /// Which verifier produced it (`"junit"` today; `"tap"`, `"tlaplus"` designed).
    pub verifier: String,
    /// The suite/class the deputy groups the case under (JUnit's `classname`).
    pub suite: String,
    pub name: String,
    /// `"passed"` | `"failed"` | `"error"` | `"skipped"` — the deputy's own vocabulary, kept — and `"infra"` for a
    /// case the deputy could not execute (never ran), or one that met a full disk.
    pub outcome: String,
    pub message: Option<String>,
    pub time_ms: Option<u64>,
    /// The artifact file the verdict was read from — the provenance that makes adoption auditable.
    pub file: String,
    /// The run that conducted this verdict, when the deputy carried it forward from a resumed
    /// run's prior account instead of conducting it here (docs/plans/resume.md#phase-1b).
    pub reused_from: Option<String>,
    /// For outcome `"flaky"`: the run whose failure this case passed after — `prova.flaky_from`,
    /// which `junit.merge` writes. `None` for a deputy's own retry (nextest's `<flakyFailure>`).
    pub flaky_from: Option<String>,
    /// What wrote the account, when prova knows it: `"nextest"` for a root `<testsuites name="nextest-run">`, or the
    /// `prova.producer` property a merge writes on each case. `None` for any other producer.
    pub producer: Option<String>,
    /// A failed case's captured output, its tail (the junit module's last lines, at most its
    /// `OUTPUT_MAX_BYTES`): the evidence a red is read by without the artifact file at hand, as when
    /// the run was on another host (E m/21943). `None` for a pass.
    pub output: Option<String>,
    /// The leaf whose body adopted it, file-qualified; `None` when none was running.
    pub node: Option<String>,
}

/// Where a run's ingested deputed cases accumulate — shared across workers, drained by the caller
/// into the run record. The same shape as snapshot tracking: a registry handle on the config,
/// because the ingesting call sites (Lua, any worker thread) and the consumer (the record writer)
/// are far apart.
pub type DeputedRegistry = std::sync::Arc<std::sync::Mutex<Vec<DeputedCase>>>;

/// How many cases each account a run loaded held (`junit.load`, by the path or glob it was asked for): the
/// same shape as [`DeputedRegistry`]. A plant's driver compares its runs by it, since a conduct whose
/// build broke leaves no account, and whoever reads that one judges nothing.
pub type AccountsRead = std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>;

/// Which direction of change is an improvement — the ratchet rule and the anti-loosening guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Smaller is better: line counts, unwraps, duplication ratio, complexity.
    LowerIsBetter,
    /// Larger is better: coverage, mutation score.
    HigherIsBetter,
}

impl Direction {
    /// The stable string form, shared by the committed baseline file and the run record row.
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::LowerIsBetter => "lower_is_better",
            Direction::HigherIsBetter => "higher_is_better",
        }
    }
}

/// One measurement — a named scalar a proof recorded this run (a file's line count, a coverage
/// percentage, a lint tally), plus which way is "better". Not a verdict: a ratchet assertion turns
/// it into an Outcome by comparing it against the committed baseline (`.prova/baselines/`). The
/// registry is drained into the run record (history) and read by `--update-baseline`, the guarded
/// writer that alone may move a baseline — and only ever tighter, unless forced.
#[derive(Debug, Clone)]
pub struct Measurement {
    pub name: String,
    pub value: f64,
    pub direction: Direction,
    /// Which baseline set (`.prova/baselines/<set>.json`) this belongs to — the ownership/polyglot
    /// partition. `"default"` unless the call named one.
    pub set: String,
}

/// Where a run's recorded measurements accumulate — shared across workers, drained by the caller
/// into the run record and the baseline writer. Same shape as [`DeputedRegistry`]: the recording
/// call sites (Lua, any worker thread) and the consumers (record writer, `--update-baseline`) are
/// far apart.
pub type MeasurementRegistry = std::sync::Arc<std::sync::Mutex<Vec<Measurement>>>;

/// One FORM of a report — the same evidence rendered for a different reader.
///
/// A coverage conduct produces llvm-cov's JSON and llvm-cov's HTML: the same facts, one shaped for
/// a program and one for a person. Listing forms rather than fixing two fields is what lets a
/// caller pick what suits it — an agent takes `json`, a human takes `html`, and a format nobody
/// anticipated (lcov, a text summary) needs no new vocabulary.
#[derive(Debug, Clone)]
pub struct ReportForm {
    /// What it IS, not what it is for: `json`, `html`, `xml`, `lcov`, `text`. The chooser's key.
    pub kind: String,
    /// Where it lives now. Rewritten to the custodial copy when a run takes custody.
    pub path: std::path::PathBuf,
}

/// One report — an artifact a conduct PRODUCED, taken into custody so it outlives the conduct.
///
/// The third thing a deputed conduct hands back, beside cases (which the ledger adopts) and
/// measurements (which the ratchets hold). Those two were already kept; the artifact itself was
/// dropped, so `prova run coverage` could refuse a regression at 73.46% and be unable to show which
/// lines — the information existed inside the conduct and was thrown away
/// (docs/design/verifiers.md#reports-are-custody-not-visualization).
///
/// Prova does not RENDER these. The deputy already did; prova preserves the file, names it,
/// summarizes it in one line, and makes it addressable. That is the difference between custody and
/// the dashboard this deliberately is not.
#[derive(Debug, Clone)]
pub struct Report {
    /// The address: stable across runs, so `prova reports coverage` means the same thing tomorrow.
    pub name: String,
    /// The one line prova itself renders — counts and rows, the only visualization in bounds.
    /// Required, because a report nobody can read the gist of is a file path with extra steps.
    pub summary: String,
    /// The measurement(s) this artifact is the evidence for, so a red ratchet can name where the
    /// explanation lives. This is the ergonomic the whole feature is for: a floor that fails with
    /// `73.4586 < 73.4604` and nothing else makes the reader reconstruct the entire conduct.
    pub explains: Vec<String>,
    /// Every rendering of this evidence. Order is the author's; the chooser keys on `kind`.
    pub forms: Vec<ReportForm>,
}

/// Where a run's published reports accumulate — same shape and same reason as
/// [`MeasurementRegistry`]: published from Lua on any worker, drained by the caller.
pub type ReportRegistry = std::sync::Arc<std::sync::Mutex<Vec<Report>>>;

/// Result totals for a run.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    /// Open promises: `promises`-flagged leaves whose bodies are (expectedly) red. Never counted as
    /// failures — `is_success` ignores them (CI green) unless `--due` mapped them to `failed` before
    /// tallying.
    pub promised: usize,
    /// Leaves excluded by the run's selection (`-k` / `--tags` / `--node`) — never executed,
    /// distinct from `skipped` (which ran into a gate). Zero when no selection is active.
    pub deselected: usize,
    /// Switched-off classes this run held back: class → leaf count. Rendered as ONE summary line
    /// ("switched off: ut (3) — throw with -s or a profile") so the classes stay discoverable
    /// without a wall of SKIP rows. The leaves are also counted in `deselected` and named in
    /// `deselected_paths` — this map only adds the per-class grouping.
    pub switched_off: std::collections::BTreeMap<String, usize>,
    /// Each leaf a switch held back, by its file-qualified path (as `deselected_paths` names it), and
    /// the first switch not thrown. The record keeps it, so `attest` can say GATED for a claim only a
    /// switch kept from running here (docs/plans/attest-gated-claims.md).
    pub switched_off_paths: std::collections::BTreeMap<String, String>,
    /// The reported path of every deselected leaf. The count above answers "how many"; the run
    /// record needs "which", because a selection is the cheapest way of all to report green having
    /// tested nothing in particular.
    pub deselected_paths: Vec<String>,
    /// Each claim (a `claim:<id>` tag) that a deselected leaf speaks for, and those leaves by the same paths: a leaf
    /// that never ran emits no event to carry its tags.
    pub claims_held_back: std::collections::BTreeMap<String, Vec<String>>,
    /// The file-qualified path of every leaf in the run only because a selected one depends on it: it ran as a gate,
    /// and nothing the run was asked to judge rests on it (docs/design/lifecycle.md#falsify-judges-the-selected).
    pub pulled_in_paths: Vec<String>,
    /// Leaves `--resume` carried forward from a prior run over the identical tree instead of
    /// executing (docs/plans/resume.md#phase-1a). Never in `passed`: this run did not run them.
    pub reused: usize,
    /// The file-qualified path of every reused leaf, for the record's `Executed::Reused` rows.
    pub reused_paths: Vec<String>,
    /// The subset of `reused_paths` carried by INPUT-keyed reuse (`--reuse`,
    /// docs/plans/resume.md#phase-2) rather than same-tree resume: path → the run that executed it.
    /// Its own map because the two kinds vouch for different things — the identical tree, versus
    /// only the leaf's declared inputs — and a reader must never be told the stronger one.
    pub reused_inputs: std::collections::BTreeMap<String, String>,
    /// Every leaf in this run's plan that declares `inputs`: path → its reuse key. The caller records
    /// the ones that PASSED here, so a plain run seeds what a later `--reuse` may carry.
    pub input_keys: std::collections::BTreeMap<String, String>,
    /// The keyed leaves the state service didn't answer for when `--reuse` asked other hosts'
    /// verdicts: each executed, and its verdict says so.
    pub unanswered_inputs: std::collections::BTreeSet<String>,
    /// `--touched`'s account, when the run was asked to run only what a change reaches.
    pub touched: Option<TouchedAccount>,
    /// How many `prova.remind` declarations the run collected. Plumbing, not a tally: reminders are
    /// not tests and never enter the counts above — this exists so the caller knows whether an
    /// attention-account pass (`evaluate_reminders`) has anything to evaluate, without paying a
    /// re-collection to find out that the answer is zero (the common case).
    pub reminders_declared: usize,
    /// Flakes this run recorded: leaves that passed here after a failure recorded on the same tree
    /// and prova (no longer counted in `passed`), plus deputed cases with outcome `"flaky"`. Filled
    /// by the caller that holds the run's history (the CLI), never by the engine, which sees one run.
    pub flaky: usize,
    /// The flake events behind `flaky`, for the recap and the record.
    pub flakes: Vec<crate::ledger::FlakeEvent>,
    pub duration: Duration,
    /// The build dir whose `.space-lease` this run held, when it held one: the run's own fact (D m/34505), set by
    /// the run that took the lease, never a process-wide value another run in the same process could leave behind.
    pub build_dir: Option<String>,
    /// Why this run's `cargo:dep-info` passes aren't filed: the first of its commands prova can't read (anything but
    /// an argv cargo build verb, crate::cargo_deps::unreadable), or one that built outside the dir the expansion reads
    /// (crate::cargo_deps::watched). The run's own fact, kept in its own Lua state, as `build_dir` is.
    pub dep_info_elsewhere: Option<String>,
}

impl Summary {
    pub fn tally(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Passed => self.passed += 1,
            Outcome::Failed => self.failed += 1,
            Outcome::Skipped => self.skipped += 1,
            Outcome::Promised => self.promised += 1,
        }
    }
    pub fn is_success(&self) -> bool {
        self.failed == 0
    }
}

/// Structured execution events. This is the seam: the executor *emits* these; it never prints.
/// Console output, JUnit XML, TAP, and a future load-test metrics aggregator are all just
/// `Reporter` implementations over the same stream.
#[derive(Debug)]
pub enum Event<'a> {
    RunStarted,
    NodeStarted {
        path: &'a str,
    },
    /// An advisory measure a test reported (`t:advise`), sent just before its `NodeFinished`. It
    /// changes no verdict and no tally: a reader that does not know it ignores it.
    Advised {
        path: &'a str,
        family: &'a str,
        was: i64,
        now: i64,
    },
    /// What a test wrote with `ctx:log`, in order, sent just before its `NodeFinished` when it wrote anything. Like
    /// `Advised`, it changes no verdict: a reader that does not know it ignores it. JUnit writes it as the case's
    /// `<system-out>`.
    Logged {
        path: &'a str,
        lines: &'a [String],
    },
    /// One thing a test attached (`t:attach`), sent just before its `NodeFinished`, after its `Logged`: its name and
    /// the path of the copy prova keeps under the run's attachment directory. Advisory, like `Logged`: a reader that
    /// does not know it ignores it. JUnit writes it as `[[ATTACHMENT|file]]` in the case's `<system-out>`.
    Attached {
        path: &'a str,
        name: &'a str,
        file: &'a str,
    },
    /// A leaf about to be reported skipped because this host answered no to one of its `requires`:
    /// the expression, as written. Sent just before its `NodeFinished`, and only for a definite no,
    /// never for a check that could not answer. Advisory: the skip is the `NodeFinished`; a reader
    /// that does not know this event ignores it. The run record keeps it on the skip, by value, so
    /// `attest` can say a claim is gated here rather than missing (docs/plans/attest-gated-claims.md).
    RequiresUnmet {
        path: &'a str,
        requires: &'a str,
    },
    /// A leaf this run carried instead of executing (`--resume`, `--reuse`): its pass stands from the run `from` names.
    /// Sent for each one before anything executes, so a reader of the stream holds every leaf the run answers for. An
    /// event of its own, never a `NodeFinished`: nothing ran here, and a reader that does not know it must not count it
    /// as a pass this run made.
    NodeReused {
        path: &'a str,
        /// The run that executed it: the origin, through any chain of resumes.
        from: &'a str,
        /// Carried because its declared inputs are unchanged (`--reuse`); otherwise over the identical tree (`--resume`).
        by_inputs: bool,
        file: Option<&'a str>,
        line: Option<u32>,
        /// Its effective tags, as `NodeFinished` says them, so a carried claim is counted by its tag too.
        tags: &'a [String],
    },
    NodeFinished {
        path: &'a str,
        outcome: Outcome,
        duration: Duration,
        /// Assertions executed in the body (0 → the test asserted nothing).
        assertions: usize,
        /// One of the body's own assertions failed: the leaf was seen red (docs/design/agent-ergonomics.md#never-seen-red).
        /// Before a falsify inversion, so a body red under its falsifier counts; false for a load or runtime error,
        /// a hang, an infra cause, and every synthetic node.
        asserted_red: bool,
        message: Option<&'a str>,
        /// Source file the leaf was declared in (absolute; reporters relativize for display).
        /// `None` when the run has no file backing (an `eval`, a topology snippet).
        file: Option<&'a str>,
        /// 1-based line of the declaration call (`prova.test(...)` / `flow:step(...)`).
        line: Option<u32>,
        /// For `Outcome::Promised`: the flag's reason string (empty when the flag was a bare `true`).
        /// `None` for every other outcome. Reporters that render the spec distinctly (TAP's
        /// `# TODO`, JUnit's skip message) read it from here; `message` stays the failure text.
        promise_reason: Option<&'a str>,
        /// The first line of a `prova.infra(msg)` failure: its cause is the environment's, typed by
        /// the error itself, never inferred from a message (E m/11669, D m/11771). `None` otherwise.
        infra: Option<&'a crate::ledger::Infra>,
        /// The leaf's effective tags (its own and its groups'), as `--tags` selects by them, so a reader of the
        /// stream counts a row by its tag: the gold run's `claim:<id>` (D m/80582). Empty for a synthetic node.
        tags: &'a [String],
    },
    RunFinished {
        summary: &'a Summary,
    },
}

pub trait Reporter {
    fn event(&mut self, event: &Event);
}

/// A no-op reporter (useful for tests and for the load driver, which consumes metrics elsewhere).
pub struct NullReporter;
impl Reporter for NullReporter {
    fn event(&mut self, _event: &Event) {}
}

/// Minimal human-readable reporter.
pub struct ConsoleReporter;

impl Reporter for ConsoleReporter {
    fn event(&mut self, event: &Event) {
        match event {
            Event::NodeFinished { path, outcome, duration, assertions, message, .. } => {
                let mark = match outcome {
                    Outcome::Passed => "PASS",
                    Outcome::Failed => "FAIL",
                    Outcome::Skipped => "SKIP",
                    Outcome::Promised => "PROMISED",
                };
                crate::outln!("  {mark}  {path}  ({duration:.1?}, {assertions} assert)");
                if let (Outcome::Failed, Some(m)) = (outcome, message) {
                    crate::outln!("          ↳ {m}");
                }
                // An open promise is expected-red: first line only, no traceback noise.
                if let (Outcome::Promised, Some(m)) = (outcome, message) {
                    if let Some(first) = m.lines().next() {
                        crate::outln!("          ↳ {first}");
                    }
                }
            }
            Event::RunFinished { summary } => {
                crate::outln!(
                    "\n{} passed, {} failed{}, {} skipped{}{}{}   in {:.1?}",
                    summary.passed,
                    summary.failed,
                    flaky_summary_segment(summary),
                    summary.skipped,
                    spec_summary_segment(summary),
                    reuse_summary_segment(summary),
                    if summary.deselected > 0 { format!(", {} deselected", summary.deselected) } else { String::new() },
                    summary.duration
                );
            }
            _ => {}
        }
    }
}

/// Fan-out reporter: drive any number of sinks from one event stream. This is the plugin
/// surface for output — console + JUnit + a GUI socket can all run at once.
#[derive(Default)]
pub struct MultiReporter {
    pub sinks: Vec<Box<dyn Reporter>>,
}

impl MultiReporter {
    pub fn new(sinks: Vec<Box<dyn Reporter>>) -> Self {
        Self { sinks }
    }
    pub fn push(&mut self, sink: Box<dyn Reporter>) {
        self.sinks.push(sink);
    }
}

impl Reporter for MultiReporter {
    fn event(&mut self, event: &Event) {
        for sink in &mut self.sinks {
            sink.event(event);
        }
    }
}

/// Streaming machine protocol: one JSON object per line (JSONL). This is what a CI parser or a
/// GUI/IDE frontend consumes to render a live, model-aware view of the run.
pub struct JsonReporter<W: Write> {
    writer: W,
}

impl<W: Write> JsonReporter<W> {
    pub fn new(writer: W) -> Self {
        Self { writer }
    }
}

impl<W: Write> Reporter for JsonReporter<W> {
    fn event(&mut self, event: &Event) {
        let _ = writeln!(self.writer, "{}", event_to_json(event));
    }
}

/// The `, N FLAKY` summary segment — present only when a flake was recorded, and shouted: a flaky
/// run is never green, and the tally is where the eye lands.
pub fn flaky_summary_segment(summary: &Summary) -> String {
    if summary.flaky == 0 {
        return String::new();
    }
    format!(", {} FLAKY", summary.flaky)
}

/// The `, N promised` summary segment — present only while promises are open.
pub fn spec_summary_segment(summary: &Summary) -> String {
    if summary.promised == 0 {
        return String::new();
    }
    format!(", {} promised", summary.promised)
}

/// The `, N reused` summary segment — present only on a `--resume`/`--reuse` run that carried
/// passes forward (docs/plans/resume.md). Beside the tally, never inside `passed`: the reader must
/// see how much of the green this run executed. The two kinds are counted apart, because "the
/// identical tree" and "only its declared inputs" are different warrants.
pub fn reuse_summary_segment(summary: &Summary) -> String {
    let by_inputs = summary.reused_inputs.len();
    let same_tree = summary.reused.saturating_sub(by_inputs);
    let mut out = String::new();
    if same_tree > 0 {
        out.push_str(&format!(", {same_tree} reused (same tree)"));
    }
    if by_inputs > 0 {
        out.push_str(&format!(", {by_inputs} reused (inputs unchanged)"));
    }
    out
}

/// Serialize an event to a stable JSON shape (the wire protocol for frontends).
pub fn event_to_json(event: &Event) -> serde_json::Value {
    use serde_json::json;
    match event {
        Event::RunStarted => json!({ "type": "run_started" }),
        Event::NodeStarted { path } => json!({ "type": "node_started", "path": path }),
        Event::Advised { path, family, was, now } => {
            json!({ "type": "advice", "path": path, "family": family, "was": was, "now": now })
        }
        // Redacted here as every artifact writer redacts (crate::redact): a gate keeps this stream as its evidence, and a
        // test may log a command line or an environment.
        Event::Logged { path, lines } => {
            let lines: Vec<String> = lines.iter().map(|l| crate::redact::artifact(l, [*path])).collect();
            json!({ "type": "log", "path": path, "lines": lines })
        }
        Event::Attached { path, name, file } => {
            json!({ "type": "attachment", "path": path, "name": name, "file": file })
        }
        Event::RequiresUnmet { path, requires } => {
            json!({ "type": "requires_unmet", "path": path, "requires": requires })
        }
        Event::NodeReused { path, from, by_inputs, file, line, tags } => json!({
            "type": "node_reused",
            "path": path,
            "outcome": "reused",
            "from": from,
            "warrant": if *by_inputs { "inputs" } else { "same-tree" },
            "file": file,
            "line": line,
            "tags": tags,
        }),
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
        } => {
            let cause_line = infra.map(|i| i.line.as_str());
            let infra_kind = infra.and_then(|i| i.kind.as_deref());
            json!({
                "type": "node_finished",
                "path": path,
                "outcome": outcome.as_str(),
                "durationMs": duration.as_secs_f64() * 1000.0,
                "assertions": assertions,
                "assertedRed": asserted_red,
                "message": message,
                "file": file,
                "line": line,
                "specReason": promise_reason,
                "cause": cause_line.as_ref().map(|_| "infra"),
                "cause_line": cause_line,
                "infra_kind": infra_kind,
                "tags": tags,
            })
        }
        Event::RunFinished { summary } => json!({
            "type": "run_finished",
            // The build dir whose lease the run held (L m/34449): a gate tells two runs' build dirs apart by it.
            "build_dir": summary.build_dir,
            "passed": summary.passed,
            "failed": summary.failed,
            "skipped": summary.skipped,
            "promised": summary.promised,
            "deselected": summary.deselected,
            "reused": summary.reused,
            "reusedInputs": summary.reused_inputs.len(),
            "flaky": summary.flaky,
            // Each flake with the run whose failure it passed after, and when that run started, so a reader (Herald's
            // bounce) never takes an earlier run's failure for this run's (ergon:E/prova-flaky-recap-names-run).
            "flakes": summary.flakes.iter().map(|f| json!({
                "test": f.test,
                "failedRun": f.failed_run,
                "failedAt": crate::run_id::started_at(&f.failed_run),
                "passedRun": f.passed_run,
                "firstFailure": f.first_failure,
                "source": f.source,
            })).collect::<Vec<_>>(),
            "durationMs": summary.duration.as_secs_f64() * 1000.0,
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// JUnit XML — the CI lingua franca. Buffers cases and writes one `<testsuites>` document on
// RunFinished, so it composes as a *file* sink alongside a console/tap/json stdout reporter.
// ---------------------------------------------------------------------------------------------

/// One buffered test case for the JUnit document.
struct JUnitCase {
    /// The leaf's own name (last path segment).
    name: String,
    /// Dotted ancestor path (`group.subgroup`), or the suite name for a top-level leaf — JUnit's
    /// `classname`, which CI dashboards group by.
    classname: String,
    outcome: Outcome,
    duration: Duration,
    message: Option<String>,
    /// The spec flag's reason, for `Outcome::Promised` cases (folded into the skip message).
    promise_reason: Option<String>,
    assertions: usize,
    /// Source location of the declaration, when the leaf has file backing — emitted as `file`/
    /// `line` attributes, which is how CI dashboards link a case back to its source.
    file: Option<String>,
    line: Option<u32>,
    /// For a failure `prova.infra` raised: its kind (`registry-refused`), or `infra` when it names none. The
    /// environment broke, not an assertion, so it is written as JUnit's `<error>`, never `<failure>`.
    infra: Option<String>,
    /// What the test wrote with `ctx:log`, in order: the case's `<system-out>`, where every JUnit reader shows a
    /// case's own output. Empty writes none.
    logs: Vec<String>,
    /// What the test attached: each copy's path, written after its log lines as `[[ATTACHMENT|file]]`, the line
    /// Jenkins' JUnit attachments read and every other reader shows as text.
    attachments: Vec<String>,
}

/// Writes a JUnit XML report — the format Jenkins, GitLab, GitHub Actions, CircleCI, etc. ingest to
/// render per-test results. Buffers every `NodeFinished` and emits the document on `RunFinished`.
pub struct JUnitReporter<W: Write> {
    writer: W,
    suite_name: String,
    cases: Vec<JUnitCase>,
    /// Wall-clock start, captured on `RunStarted` → the `<testsuite timestamp="...">` attribute.
    started: Option<std::time::SystemTime>,
    /// `<properties>` for the suite (e.g. `prova.version`, `prova.jobs`) — run metadata dashboards
    /// display but the schema has no dedicated attribute for.
    properties: Vec<(String, String)>,
    /// `Event::Logged` lines by path, held until that leaf's `NodeFinished` takes them.
    logged: std::collections::HashMap<String, Vec<String>>,
    /// `Event::Attached` files by path, held as `logged` is.
    attached: std::collections::HashMap<String, Vec<String>>,
}

impl<W: Write> JUnitReporter<W> {
    /// `suite_name` names the `<testsuite>` and is the fallback `classname` for top-level leaves.
    pub fn new(writer: W, suite_name: impl Into<String>) -> Self {
        Self {
            writer,
            suite_name: suite_name.into(),
            cases: Vec::new(),
            started: None,
            properties: Vec::new(),
            logged: std::collections::HashMap::new(),
            attached: std::collections::HashMap::new(),
        }
    }

    /// Attach `<properties>` entries emitted on the `<testsuite>`.
    pub fn with_properties(mut self, properties: Vec<(String, String)>) -> Self {
        self.properties = properties;
        self
    }
}

/// Split a prova node path (`"group › test"`) into (classname, name): the last ` › ` segment is the
/// case name; the ancestors join with `.` as the classname (`fallback` when there are none).
fn split_classname(path: &str, fallback: &str) -> (String, String) {
    let mut segments: Vec<&str> = path.split(" › ").collect();
    let name = segments.pop().unwrap_or(path).trim().to_string();
    if segments.is_empty() {
        (fallback.to_string(), name)
    } else {
        (segments.iter().map(|s| s.trim()).collect::<Vec<_>>().join("."), name)
    }
}

/// Escape the five XML predefined entities, so a test name or failure message with `<`, `&`, or a
/// quote can't corrupt the document.
///
/// A character XML 1.0 cannot hold is written as a visible stand-in, never passed through: one ANSI colour in a
/// message or a `ctx:log` line would otherwise leave a file no XML parser opens, every case in it lost. A C0 control
/// but tab, newline and return becomes its Unicode control picture (ESC is `␛`); the noncharacters U+FFFE and U+FFFF
/// become U+FFFD.
pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('\u{FFFD}')),
            '\u{FFFE}' | '\u{FFFF}' => out.push('\u{FFFD}'),
            _ => out.push(c),
        }
    }
    out
}

/// Seconds with millisecond precision, the JUnit `time` attribute format.
fn junit_secs(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

/// Close an open `<testcase>`: its `ctx:log` lines then its `[[ATTACHMENT|file]]` lines, as `<system-out>` (after any outcome child, as the schema
/// orders them), one line each.
fn close_junit_case<W: Write>(w: &mut W, c: &JUnitCase) {
    let out: Vec<String> =
        c.logs.iter().cloned().chain(c.attachments.iter().map(|f| format!("[[ATTACHMENT|{f}]]"))).collect();
    if !out.is_empty() {
        let _ = writeln!(w, "      <system-out>{}</system-out>", xml_escape(&out.join("\n")));
    }
    let _ = writeln!(w, "    </testcase>");
}

/// Emit one `<testcase>` element. A pass self-closes; every other outcome carries a child:
/// failures a `<failure>`, skips and open promises a `<skipped>` whose message says why —
/// dashboards show a promise as not-run-to-success without failing the build.
fn write_junit_case<W: Write>(w: &mut W, c: &JUnitCase) {
    let mut head = format!(
        "    <testcase classname=\"{}\" name=\"{}\" time=\"{}\" assertions=\"{}\"",
        xml_escape(&c.classname),
        xml_escape(&c.name),
        junit_secs(c.duration),
        c.assertions
    );
    if let Some(file) = &c.file {
        head.push_str(&format!(" file=\"{}\"", xml_escape(file)));
    }
    if let Some(line) = c.line {
        head.push_str(&format!(" line=\"{line}\""));
    }
    match c.outcome {
        Outcome::Passed if c.logs.is_empty() && c.attachments.is_empty() => {
            let _ = writeln!(w, "{head}/>");
        }
        Outcome::Passed => {
            let _ = writeln!(w, "{head}>");
            close_junit_case(w, c);
        }
        Outcome::Skipped => {
            let _ = writeln!(w, "{head}>");
            match &c.message {
                Some(m) => {
                    let _ = writeln!(w, "      <skipped message=\"{}\"/>", xml_escape(m));
                }
                None => {
                    let _ = writeln!(w, "      <skipped/>");
                }
            }
            close_junit_case(w, c);
        }
        Outcome::Failed => {
            let _ = writeln!(w, "{head}>");
            match &c.infra {
                // JUnit's own distinction: <error> is the environment, <failure> an assertion.
                Some(kind) => {
                    // The headline in the attribute, the whole text (its traceback) in the body.
                    let msg = c.message.as_deref().unwrap_or("the environment failed");
                    let headline = msg.lines().next().unwrap_or(msg);
                    let _ = writeln!(
                        w,
                        "      <error message=\"{}\" type=\"{}\">{}</error>",
                        xml_escape(headline),
                        xml_escape(kind),
                        xml_escape(msg)
                    );
                    // Marked as prova's, so prova's own reader maps it back to infra whatever its kind.
                    let _ = writeln!(
                        w,
                        "      <properties><property name=\"{}\" value=\"{}\"/></properties>",
                        crate::modules::junit::CAUSE,
                        crate::modules::junit::INFRA
                    );
                }
                None => {
                    let msg = c.message.as_deref().unwrap_or("assertion failed");
                    let _ = writeln!(w, "      <failure message=\"{}\">{}</failure>", xml_escape(msg), xml_escape(msg));
                }
            }
            close_junit_case(w, c);
        }
        Outcome::Promised => {
            let _ = writeln!(w, "{head}>");
            let mut msg = String::from("open promise");
            if let Some(r) = c.promise_reason.as_deref().filter(|r| !r.is_empty()) {
                msg.push_str(&format!(": {r}"));
            }
            if let Some(m) = c.message.as_deref() {
                msg.push_str(&format!(" — {m}"));
            }
            let _ = writeln!(w, "      <skipped message=\"{}\"/>", xml_escape(&msg));
            close_junit_case(w, c);
        }
    }
}

impl<W: Write> JUnitReporter<W> {
    /// Write the whole document at run end: the suite header (with the run metadata as
    /// `<properties>`), every collected case, and the closing elements.
    /// The document is built whole, then redacted (crate::redact) before a byte is written: a JUnit
    /// report is a CI artifact, downloadable by anyone who can read the repository.
    fn write_report(&mut self, summary: &Summary) {
        let mut doc: Vec<u8> = Vec::new();
        self.write_document(&mut doc, summary);
        let identity = self.cases.iter().flat_map(|c| [c.classname.as_str(), c.name.as_str()]);
        let _ = self.writer.write_all(crate::redact::artifact(&String::from_utf8_lossy(&doc), identity).as_bytes());
    }

    fn write_document(&self, w: &mut Vec<u8>, summary: &Summary) {
        let total = self.cases.len();
        // A failure `prova.infra` raised is an <error> (the environment's), every other failure a
        // <failure>: the two counts split the run's failed total.
        let errors = self.cases.iter().filter(|c| c.outcome == Outcome::Failed && c.infra.is_some()).count();
        let failures = summary.failed.saturating_sub(errors);
        let _ = writeln!(w, "<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
        // Open specs count as skips at the JUnit level: not failures (CI green), but
        // visibly not-run-to-success. Their `<skipped>` message carries the spec detail.
        let skipped_attr = summary.skipped + summary.promised;
        let _ = writeln!(
            w,
            "<testsuites tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{}\">",
            total,
            failures,
            errors,
            skipped_attr,
            junit_secs(summary.duration)
        );
        let timestamp = self
            .started
            .map(|t| format!(" timestamp=\"{}\"", humantime::format_rfc3339_seconds(t)))
            .unwrap_or_default();
        let _ = writeln!(
            w,
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" skipped=\"{}\" time=\"{}\"{timestamp}>",
            xml_escape(&self.suite_name),
            total,
            failures,
            errors,
            skipped_attr,
            junit_secs(summary.duration)
        );
        if !self.properties.is_empty() {
            let _ = writeln!(w, "    <properties>");
            for (name, value) in &self.properties {
                let _ = writeln!(w, "      <property name=\"{}\" value=\"{}\"/>", xml_escape(name), xml_escape(value));
            }
            let _ = writeln!(w, "    </properties>");
        }
        for c in &self.cases {
            write_junit_case(w, c);
        }
        let _ = writeln!(w, "  </testsuite>");
        let _ = writeln!(w, "</testsuites>");
    }
}

impl<W: Write> Reporter for JUnitReporter<W> {
    fn event(&mut self, event: &Event) {
        match event {
            Event::RunStarted => {
                self.started = Some(std::time::SystemTime::now());
            }
            Event::Logged { path, lines } => {
                self.logged.entry((*path).to_string()).or_default().extend(lines.iter().cloned());
            }
            Event::Attached { path, file, .. } => {
                self.attached.entry((*path).to_string()).or_default().push((*file).to_string());
            }
            Event::NodeFinished {
                path,
                outcome,
                duration,
                assertions,
                message,
                file,
                line,
                promise_reason,
                infra,
                ..
            } => {
                let logs = self.logged.remove(*path).unwrap_or_default();
                let attachments = self.attached.remove(*path).unwrap_or_default();
                let (classname, name) = split_classname(path, &self.suite_name);
                self.cases.push(JUnitCase {
                    name,
                    classname,
                    outcome: *outcome,
                    duration: *duration,
                    message: message.map(str::to_string),
                    promise_reason: promise_reason.map(str::to_string),
                    assertions: *assertions,
                    file: file.map(str::to_string),
                    line: *line,
                    infra: infra.map(|i| i.kind.clone().unwrap_or_else(|| "infra".to_string())),
                    logs,
                    attachments,
                });
            }
            Event::RunFinished { summary } => {
                self.write_report(summary);
                let _ = self.writer.flush();
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// TAP (Test Anything Protocol) — a line-oriented stdout stream many harnesses and CI plugins read.
// ---------------------------------------------------------------------------------------------

/// Emits TAP version 13: a header, one `ok`/`not ok N - name` line per leaf as it finishes (with a
/// `# SKIP` directive for skips and a YAML diagnostic block for failures), and the `1..N` plan at the
/// end (a trailing plan is valid TAP and lets us stream without knowing the count up front).
pub struct TapReporter<W: Write> {
    writer: W,
    count: usize,
}

impl<W: Write> TapReporter<W> {
    pub fn new(writer: W) -> Self {
        Self { writer, count: 0 }
    }
}

impl<W: Write> Reporter for TapReporter<W> {
    fn event(&mut self, event: &Event) {
        match event {
            Event::RunStarted => {
                let _ = writeln!(self.writer, "TAP version 13");
            }
            Event::NodeFinished { path, outcome, message, file, line, promise_reason, .. } => {
                self.count += 1;
                let n = self.count;
                match outcome {
                    Outcome::Passed => {
                        let _ = writeln!(self.writer, "ok {n} - {path}");
                    }
                    Outcome::Skipped => {
                        let reason = message.map(|m| format!(" {m}")).unwrap_or_default();
                        let _ = writeln!(self.writer, "ok {n} - {path} # SKIP{reason}");
                    }
                    Outcome::Failed | Outcome::Promised => {
                        // An open promise is TAP's `# TODO` — the directive with exactly these
                        // semantics: an expected failure consumers do not count against the run.
                        let todo = match outcome {
                            Outcome::Promised => match promise_reason {
                                Some(r) if !r.is_empty() => format!(" # TODO {r}"),
                                _ => " # TODO".to_string(),
                            },
                            _ => String::new(),
                        };
                        let _ = writeln!(self.writer, "not ok {n} - {path}{todo}");
                        if message.is_some() || file.is_some() {
                            // A YAML diagnostic block — TAP consumers surface it as the failure detail.
                            let _ = writeln!(self.writer, "  ---");
                            if let Some(m) = message {
                                let _ = writeln!(self.writer, "  message: {}", tap_yaml_scalar(m));
                            }
                            if let Some(f) = file {
                                let _ = writeln!(self.writer, "  file: {}", tap_yaml_scalar(f));
                            }
                            if let Some(l) = line {
                                let _ = writeln!(self.writer, "  line: {l}");
                            }
                            let _ = writeln!(self.writer, "  ...");
                        }
                    }
                }
            }
            Event::RunFinished { .. } => {
                let _ = writeln!(self.writer, "1..{}", self.count);
                let _ = self.writer.flush();
            }
            _ => {}
        }
    }
}

/// Quote a TAP diagnostic message as a single-line YAML scalar (newlines flattened), so a multi-line
/// assertion message stays inside the one `message:` key.
fn tap_yaml_scalar(s: &str) -> String {
    let flattened = s.replace('\n', " ");
    format!("\"{}\"", flattened.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Parse a duration micro-format: `"500ms"`, `"30s"`, `"2m"`, or a bare number (seconds).
/// Parse a duration string, or say WHY it could not be — the refusing half of [`parse_duration`].
///
/// A duration that cannot be read is the one value where dropping it produces the exact failure
/// the option exists to prevent: `timeout = "30 seconds"` is a plausible spelling of a real
/// grammar, and best-effort parsing turns it into no bound at all, so the proof that meant to be
/// bounded waits forever instead. The key was already refused by name if misspelled
/// (`opts::Closed`); this closes the same hole one level down, at the VALUE.
///
/// `site` names the surface and `key` the option, so the message lands the fix in one jump.
pub fn require_duration(site: &str, key: &str, s: &str) -> Result<Duration, String> {
    parse_duration(s).ok_or_else(|| {
        format!(
            "{site}: `{key} = {s:?}` is not a duration — the grammar is a number with an optional \
             unit: \"250ms\", \"30s\", \"5m\", or a bare number read as seconds"
        )
    })
}

pub use prova_expect::parse_duration;

#[cfg(test)]
mod tests {
    use super::*;

    /// A representative run: one pass, one fail (with a message containing XML/TAP metacharacters),
    /// one skip, one open promise — driven through a reporter, capturing its bytes.
    fn drive<R: Reporter>(reporter: &mut R) {
        let d = Duration::from_millis(2);
        reporter.event(&Event::RunStarted);
        reporter.event(&Event::NodeFinished {
            path: "orders › creates a row",
            outcome: Outcome::Passed,
            duration: d,
            assertions: 1,
            asserted_red: false,
            message: None,
            file: Some("/proj/proofs/orders_test.lua"),
            line: Some(12),
            promise_reason: None,
            infra: None,
            tags: &[],
        });
        reporter.event(&Event::NodeFinished {
            path: "orders › rejects <bad> & \"quoted\"",
            outcome: Outcome::Failed,
            duration: d,
            assertions: 1,
            asserted_red: false,
            message: Some("expected 200 got 500 <tag> & \"q\""),
            file: Some("/proj/proofs/orders_test.lua"),
            line: Some(31),
            promise_reason: None,
            infra: None,
            tags: &[],
        });
        reporter.event(&Event::NodeFinished {
            path: "top-level check",
            outcome: Outcome::Skipped,
            duration: Duration::ZERO,
            assertions: 0,
            asserted_red: false,
            message: Some("docker unavailable"),
            file: None,
            line: None,
            promise_reason: None,
            infra: None,
            tags: &[],
        });
        reporter.event(&Event::NodeFinished {
            path: "formats › json round-trips",
            outcome: Outcome::Promised,
            duration: d,
            assertions: 1,
            asserted_red: false,
            message: Some("expected 2, got 1"),
            file: Some("/proj/proofs/formats_test.lua"),
            line: Some(7),
            promise_reason: Some("api-freeze §1"),
            infra: None,
            tags: &[],
        });
        let summary = Summary {
            passed: 1,
            failed: 1,
            skipped: 1,
            promised: 1,
            deselected: 0,
            deselected_paths: Vec::new(),
            claims_held_back: std::collections::BTreeMap::new(),
            pulled_in_paths: Vec::new(),
            reused: 0,
            reused_paths: Vec::new(),
            reused_inputs: std::collections::BTreeMap::new(),
            input_keys: std::collections::BTreeMap::new(),
            unanswered_inputs: std::collections::BTreeSet::new(),
            touched: None,
            switched_off: std::collections::BTreeMap::new(),
            switched_off_paths: std::collections::BTreeMap::new(),
            reminders_declared: 0,
            flaky: 0,
            flakes: Vec::new(),
            duration: Duration::from_millis(6),
            build_dir: None,
            dep_info_elsewhere: None,
        };
        reporter.event(&Event::RunFinished { summary: &summary });
    }

    /// What XML 1.0 cannot hold is written as a visible stand-in; tab, newline and return pass, and the five specials
    /// are entities.
    #[test]
    fn xml_escape_writes_what_xml_cannot_hold_as_a_stand_in() {
        assert_eq!(xml_escape("\u{1b}[31mx\u{1b}[0m\u{7}\u{0}"), "␛[31mx␛[0m␇␀");
        assert_eq!(xml_escape("a\tb\nc\rd"), "a\tb\nc\rd");
        assert_eq!(xml_escape("\u{FFFE}\u{FFFF}"), "\u{FFFD}\u{FFFD}");
        assert_eq!(xml_escape("<&>\"'"), "&lt;&amp;&gt;&quot;&apos;");
    }

    /// A failure `prova.infra` raised is JUnit's `<error>`, typed by its kind, and counted in `errors`, not
    /// `failures`: dashboards that read the standard tell a broken environment from a broken assertion.
    #[test]
    fn junit_writes_an_infra_failure_as_an_error_of_its_kind() {
        let mut buf: Vec<u8> = Vec::new();
        {
            let mut r = JUnitReporter::new(&mut buf, "prova");
            let registry = crate::ledger::Infra { line: "rate limited".into(), kind: Some("registry-refused".into()) };
            let bare = crate::ledger::Infra { line: "no cluster".into(), kind: None };
            r.event(&Event::RunStarted);
            for (path, message, infra) in [
                ("pulls › the image", "docker.pull: the registry's rate limit", Some(&registry)),
                ("boots › a cluster", "no cluster", Some(&bare)),
                ("asserts › a value", "expected 2, got 1", None),
            ] {
                r.event(&Event::NodeFinished {
                    path,
                    outcome: Outcome::Failed,
                    duration: Duration::from_millis(1),
                    assertions: 1,
                    asserted_red: false,
                    message: Some(message),
                    file: None,
                    line: None,
                    promise_reason: None,
                    infra,
                    tags: &[],
                });
            }
            let summary = Summary { failed: 3, ..Summary::default() };
            r.event(&Event::RunFinished { summary: &summary });
        }
        let xml = String::from_utf8(buf).unwrap();
        assert!(xml.contains(r#"<testsuites tests="3" failures="1" errors="2""#), "{xml}");
        assert!(xml.contains(r#"<testsuite name="prova" tests="3" failures="1" errors="2""#), "{xml}");
        assert!(
            xml.contains(r#"<error message="docker.pull: the registry&apos;s rate limit" type="registry-refused">"#)
                || xml.contains(r#"<error message="docker.pull: the registry's rate limit" type="registry-refused">"#),
            "{xml}"
        );
        assert!(xml.contains(r#"<error message="no cluster" type="infra">"#), "{xml}");
        assert!(xml.contains(r#"<failure message="expected 2, got 1">"#), "{xml}");
        assert_eq!(xml.matches("<failure").count(), 1, "{xml}");
    }

    #[test]
    fn junit_reports_cases_with_classname_split_and_xml_escaping() {
        // JUnitReporter writes on RunFinished; write into an owned Vec via a raw pointer-free path:
        let mut buf: Vec<u8> = Vec::new();
        {
            let mut r = JUnitReporter::new(&mut buf, "prova");
            drive(&mut r);
        }
        let xml = String::from_utf8(buf).unwrap();

        // Document + suite totals. The open promise counts into `skipped` (not-run-to-success,
        // never a failure), so dashboards stay green while the spec surface burns down.
        assert!(xml.contains(r#"<testsuites tests="4" failures="1" errors="0" skipped="2""#), "{xml}");
        assert!(xml.contains(r#"<testsuite name="prova" tests="4" failures="1" errors="0" skipped="2""#));
        // Path split: ancestors → classname, leaf → name.
        assert!(xml.contains(r#"classname="orders" name="creates a row""#), "{xml}");
        // Top-level leaf (no ancestors) → suite name as classname.
        assert!(xml.contains(r#"classname="prova" name="top-level check""#), "{xml}");
        // Failure element + XML escaping of metacharacters in the name and message.
        assert!(xml.contains("&lt;bad&gt; &amp; &quot;quoted&quot;"), "name escaped: {xml}");
        assert!(xml.contains(r#"<failure message="expected 200 got 500 &lt;tag&gt; &amp; &quot;q&quot;">"#), "{xml}");
        // Skipped element carries its reason.
        assert!(xml.contains(r#"<skipped message="docker unavailable"/>"#), "{xml}");
        // An open promise renders as a skip naming the flag's reason and the red detail.
        assert!(xml.contains(r#"<skipped message="open promise: api-freeze §1 — expected 2, got 1"/>"#), "{xml}");
        // Passed case is a self-closing testcase (no children), carrying its assertion count and
        // source location.
        assert!(
            xml.contains(
                r#"name="creates a row" time="0.002" assertions="1" file="/proj/proofs/orders_test.lua" line="12"/>"#
            ),
            "{xml}"
        );
        // A leaf without file backing omits the location attributes entirely.
        assert!(xml.contains(r#"name="top-level check" time="0.000" assertions="0">"#), "{xml}");
        // Run metadata: a timestamp captured at RunStarted, and errors="0" for dashboards.
        assert!(xml.contains(r#" timestamp=""#), "{xml}");
        assert!(xml.contains(r#" errors="0""#), "{xml}");
    }

    #[test]
    fn junit_emits_suite_properties_when_attached() {
        let mut buf: Vec<u8> = Vec::new();
        {
            let mut r = JUnitReporter::new(&mut buf, "prova").with_properties(vec![
                ("prova.version".into(), "0.4.0".into()),
                ("prova.profile".into(), "ci <&>".into()),
            ]);
            drive(&mut r);
        }
        let xml = String::from_utf8(buf).unwrap();
        assert!(xml.contains("<properties>"), "{xml}");
        assert!(xml.contains(r#"<property name="prova.version" value="0.4.0"/>"#), "{xml}");
        // Property values are XML-escaped like everything else.
        assert!(xml.contains(r#"<property name="prova.profile" value="ci &lt;&amp;&gt;"/>"#), "{xml}");
    }

    #[test]
    fn tap_streams_version_results_and_trailing_plan() {
        let mut buf: Vec<u8> = Vec::new();
        {
            let mut r = TapReporter::new(&mut buf);
            drive(&mut r);
        }
        let tap = String::from_utf8(buf).unwrap();
        let lines: Vec<&str> = tap.lines().collect();

        assert_eq!(lines[0], "TAP version 13");
        assert_eq!(lines[1], "ok 1 - orders › creates a row");
        assert_eq!(lines[2], "not ok 2 - orders › rejects <bad> & \"quoted\"");
        // Failure diagnostic YAML block: message flattened + quoted, plus the source location.
        assert_eq!(lines[3], "  ---");
        assert_eq!(lines[4], r#"  message: "expected 200 got 500 <tag> & \"q\"""#);
        assert_eq!(lines[5], r#"  file: "/proj/proofs/orders_test.lua""#);
        assert_eq!(lines[6], "  line: 31");
        assert_eq!(lines[7], "  ...");
        assert_eq!(lines[8], "ok 3 - top-level check # SKIP docker unavailable");
        // An open promise is TAP's `# TODO` directive — an expected failure consumers do not count
        // against the run — with the flag's reason as the directive text and the red detail in
        // the YAML diagnostic block.
        assert_eq!(lines[9], "not ok 4 - formats › json round-trips # TODO api-freeze §1");
        assert_eq!(lines[10], "  ---");
        assert_eq!(lines[11], r#"  message: "expected 2, got 1""#);
        assert_eq!(lines[12], r#"  file: "/proj/proofs/formats_test.lua""#);
        assert_eq!(lines[13], "  line: 7");
        assert_eq!(lines[14], "  ...");
        // Trailing plan reflects the count.
        assert_eq!(lines[15], "1..4");
    }

    #[test]
    fn split_classname_handles_nesting_and_top_level() {
        assert_eq!(split_classname("a › b › c", "prova"), ("a.b".into(), "c".into()));
        assert_eq!(split_classname("solo", "prova"), ("prova".into(), "solo".into()));
    }

    /// Every duration spelling a manifest, proof, or wait option accepts — and the ones that must
    /// refuse. The grammar every timeout in the system rides on.
    #[test]
    fn parse_duration_grammar() {
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("2s"), Some(Duration::from_secs(2)));
        assert_eq!(parse_duration("1.5s"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_duration("3m"), Some(Duration::from_secs(180)));
        assert_eq!(parse_duration("  10s  "), Some(Duration::from_secs(10)), "whitespace-tolerant");
        assert_eq!(parse_duration("7"), Some(Duration::from_secs(7)), "bare numbers are seconds");
        assert_eq!(parse_duration("fast"), None);
        assert_eq!(parse_duration(""), None);
    }
}

/// What `--touched` made of a run's plan (docs/plans/resume.md, "Touched"): how many leaves met
/// the change's paths, how many ran regardless (live, undeclared, naming a variable or `cargo:dep-info`), and how
/// many it left, each left one named among the record's deselected paths. `whole` says why every
/// leaf ran instead, when the change touched what any proof may read. `outside` counts the paths
/// that lie outside the package root, met only by what a link reaches, so a mistyped path is said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TouchedAccount {
    pub met: usize,
    pub regardless: usize,
    pub left: usize,
    pub whole: Option<String>,
    pub outside: usize,
}

impl TouchedAccount {
    /// Join another suite's account to this run's.
    pub fn absorb(this: &mut Option<TouchedAccount>, other: Option<TouchedAccount>) {
        let Some(other) = other else { return };
        let into = this.get_or_insert_with(TouchedAccount::default);
        into.met += other.met;
        into.regardless += other.regardless;
        into.left += other.left;
        into.outside = into.outside.max(other.outside);
        if into.whole.is_none() {
            into.whole = other.whole;
        }
    }
}
