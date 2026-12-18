//! The run record — what a run actually executed, and what it did not.
//!
//! This is the library-side, path-injected version of the run record. Callers supply the path to
//! the record they want to read; this module does not know about project roots, `Home`, or the
//! CLI's `var/` layout.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// What became of one leaf that actually ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Executed {
    Passed,
    Failed,
    /// An open promise: red by definition, and therefore not evidence of anything working.
    /// Serializes as `"promised"`; `alias = "spec"` still reads a pre-rename (schema 1) record so a
    /// stale run record loads rather than erroring until the next run rewrites it.
    #[serde(alias = "spec")]
    Promised,
    /// Did not run HERE: `--resume` carried a pass forward from an earlier run of the same lane over
    /// the identical tree, or `--reuse` carried one whose declared inputs are byte-identical
    /// (docs/plans/resume.md, phases 1a and 2). Evidence, because the bytes it read produced it;
    /// never spelled `passed`, because it did not execute in this run. `Record::reused_from` names
    /// the run that did, and `Record::reused_inputs` says which kind of warrant carried it.
    Reused,
    /// Executed and passed HERE, but a failure is recorded for it on the same tree digest and the
    /// same prova binary — an earlier run, the run this one resumed, or a retry. A flake is a
    /// concurrency defect, never load, so it is spelled apart from `passed` and is never evidence:
    /// `attest` reads it as red. `Record::flakes` names the run that failed and its first failure.
    Flaky,
}

/// A leaf that ran into a gate before its body — and the gate's own words for why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub path: String,
    /// The skip reason as reported (`requires "docker" (…unavailable)`, a failed dependency, …).
    /// Verbatim, because a reason paraphrased by the recorder is a reason nobody can act on.
    pub reason: String,
    /// The `requires` expression this host answered no to, when that is why it skipped: by value,
    /// never read back from `reason`, because it is what lets `attest` say GATED rather than NOT
    /// (docs/plans/attest-gated-claims.md). Absent for every other skip, for a check that could not
    /// answer, and in an older record (readers first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
}

/// A leaf a switch held back: never run, and never deselected by a selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchedOff {
    pub path: String,
    /// The first of its switches this run did not throw.
    pub switch: String,
}

/// A red leaf's own words — kept in the record so a red can be read once the console is gone
/// (E m/14546: Herald and Horai read the record, never the scrollback).
///
/// Written for each `Executed::Failed` leaf (its failure here) and each `Executed::Flaky` leaf (the
/// first line of the failure it passed after, the only words the flake history keeps).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// The failure text as reported, capped at [`FAILURE_MESSAGE_AT_MOST`] bytes with the TAIL kept
    /// (the assertion and traceback end there). A cut message begins with [`FAILURE_CUT_MARK`] and
    /// `cut` says how many bytes went.
    pub message: String,
    /// Bytes dropped from the head of `message`; absent when nothing was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<u64>,
    /// 1-based line of the leaf's declaration, when the run had a file behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The typed cause, when the failure carries one: [`CAUSE_INFRA`] for a `prova.infra(msg)`
    /// failure (the environment's, typed by the error) or one that met a full disk ([`INFRA_DISK_FULL`], the one kind
    /// read from the failure's text). A string, not an
    /// enum: a cause a later prova adds must read as itself in an older reader, never fail the parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// An infra failure's named kind, when `prova.infra(msg, { kind = … })` gave one: [`INFRA_NEVER_RAN`] for deputed
    /// cases their deputy could not execute, [`INFRA_REQUIRES_UNMET`] for a leaf `--requires=strict` would not skip. Absent for every other failure, and in an older record (readers first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub infra_kind: Option<String>,
    /// What the leaf attached (`t:attach`, often from a `ctx:on_failure` handler): each name and its copy's path under
    /// the run's attachment directory. Absent when none, and in an older record (readers first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

/// One `t:attach` a failure's record names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub file: String,
}

/// `Failure::cause` for a `prova.infra(msg)` failure; the JSON reporter's `cause` spells it the same.
pub const CAUSE_INFRA: &str = "infra";

/// `Failure::infra_kind` for deputed cases that never ran: their deputy could not execute them (nextest's `execution
/// failure`). A gate reads it with the run's [`Record::build_dir`] to tell a head whose binaries don't execute from
/// a build dir taken under the run (L m/34449).
pub const INFRA_NEVER_RAN: &str = "never-ran";

/// `Failure::infra_kind` for a leaf whose `requires` this host does not meet, under `--requires=strict` (a gate's
/// mode): the tool is the host's to provide, so a gate holds the head rather than bouncing its author, and never
/// reads the leaf as the skip a person's host would make of it.
pub const INFRA_REQUIRES_UNMET: &str = "requires-unmet";

/// `Failure::infra_kind` for a leaf whose lock another process held past the wait's bound
/// ([`crate::locks::WaitPolicy`]): the holder is the host's, never the change's, so a gate holds the head rather than
/// bouncing its author, and the failure names the holder (house rule 4).
pub const INFRA_LOCK_WAIT_PASSED: &str = "lock-wait-passed";

/// `Failure::infra_kind` for a container Docker started but that was still not ready at its bound (`docker.run`'s
/// readiness wait): the host did not bring it up in time, so the node is the environment's, never the change's red.
/// A container that EXITED before ready is no infra: that is a crash, and stays a plain failure.
pub const INFRA_DOCKER_NOT_READY: &str = "docker-not-ready";

/// `Failure::infra_kind` for an image pull (or a build's base image) the registry refused for rate, or
/// never reached: the host's, never the change's. A registry that answered "not found" is no infra: a
/// wrong image name stays a plain failure.
pub const INFRA_REGISTRY_REFUSED: &str = "registry-refused";

/// `Failure::infra_kind` for a failure whose own message carries the operating system's words for a full disk or a
/// quota reached: the room was the host's to give. A change can cause it too, by writing more than it should, so a
/// gate that tries elsewhere bounds how often it does.
pub const INFRA_DISK_FULL: &str = "disk-full";

/// A `prova.infra` cause as it travels from the body to the reporters: its first line and, when given, its kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Infra {
    pub line: String,
    pub kind: Option<String>,
}

/// The most bytes of one failure's message the record keeps.
pub const FAILURE_MESSAGE_AT_MOST: usize = 4096;

/// What a cut message begins with.
pub const FAILURE_CUT_MARK: &str = "… ";

impl Failure {
    /// One failure, its message capped at [`FAILURE_MESSAGE_AT_MOST`] bytes, the tail kept and the cut
    /// said (on a char boundary, so the kept text is still the leaf's own UTF-8).
    pub fn new(message: &str, line: Option<u32>, cause: Option<&str>) -> Failure {
        let keep = FAILURE_MESSAGE_AT_MOST - FAILURE_CUT_MARK.len();
        let (message, cut) = if message.len() <= FAILURE_MESSAGE_AT_MOST {
            (message.to_string(), None)
        } else {
            let mut from = message.len() - keep;
            while !message.is_char_boundary(from) {
                from += 1;
            }
            (format!("{FAILURE_CUT_MARK}{}", &message[from..]), Some(from as u64))
        };
        Failure { message, cut, line, cause: cause.map(str::to_string), infra_kind: None, attachments: Vec::new() }
    }
}

/// Run totals. Mirrors `prova_core::Summary`, minus the parts that are not durable facts.
/// Every field is defaulted on read: a record written before a count existed (schema 1 predates
/// `promised`) must LOAD — the same stale-record tolerance as `Executed`'s `spec` alias, and
/// without it that alias is dead code: the summary's parse failure silently reads as "no run
/// recorded" before the alias ever gets its chance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Counts {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub promised: usize,
    pub deselected: usize,
    /// Leaves `--resume` or `--reuse` carried forward instead of executing (docs/plans/resume.md).
    pub reused: usize,
    /// Of `reused`, how many input-keyed reuse carried (`--reuse`, docs/plans/resume.md#phase-2);
    /// the rest were carried over the identical tree.
    pub reused_inputs: usize,
    /// Flake events this run recorded (`Record::flakes`): leaves that are `Executed::Flaky` plus
    /// deputed cases whose outcome is `"flaky"`. A flaky leaf is NOT also in `passed`.
    pub flaky: usize,
}

/// One reminder, as the run evaluated it — the attention account's row in the record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReminderEntry {
    pub name: String,
    /// `"watching"` | `"due"` | `"unevaluated"`. A string, not an enum: the record is a wire format
    /// other tools read, and an unknown future state should render as itself, not fail the parse.
    pub state: String,
    /// For `due`: the condition's own report of what the world did. For `unevaluated`: the reason
    /// it could not look. Absent for `watching`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The instruction — what to do when this fires.
    pub message: String,
    /// Free-form tags (same grammar as tests), so a context can heed a subset of DUE reminders by
    /// name or tag. Defaulted so records from before tags existed still parse.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
}

impl ReminderEntry {
    pub fn is_due(&self) -> bool {
        self.state == "due"
    }
}

/// One deputed case — a verdict another verifier produced, conducted by a proof and adopted
/// into this run's account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeputedRow {
    /// Which verifier produced it (`"junit"` today).
    pub verifier: String,
    pub suite: String,
    pub name: String,
    /// The deputy's own vocabulary, kept: `"passed"` | `"failed"` | `"error"` | `"skipped"` — plus
    /// `"flaky"`: it passed here, and a failure is recorded for it on the same tree (a retry, the run
    /// a resume re-ran it from, an earlier run). Never evidence, never red. And `"infra"`: the deputy could not
    /// execute it (nextest's `execution failure`), so it never ran, or it met a full disk; never red, and a record holding one lends no
    /// failure to the flake check. A reader that predates it reads an unknown outcome as neither red nor green.
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_ms: Option<u64>,
    /// The artifact file the verdict was read from — the provenance of the adoption.
    pub file: String,
    /// The run that conducted it, when a resumed deputy carried it forward instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reused_from: Option<String>,
    /// For a `"flaky"` case: the run whose failure it passed after (`prova.flaky_from`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flaky_from: Option<String>,
    /// A failed case's output tail, bounded (`DeputedCase::output`): what a reader of this record
    /// alone, on another host, reads a red by. Additive: an older record has none. It CROSSES
    /// HOSTS (Herald's worker report carries it), so a row's output must print no secret: a value
    /// is never printed (Ladon's rule), and what a test prints is now read beyond its host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

/// Where a carried leaf's deputed cases are: the run that conducted them, and how many it adopted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeputedElsewhere {
    pub run: String,
    pub cases: u64,
}

/// The most output, summed over every deputed row's `output`, that one record keeps (D m/21985):
/// a record crosses hosts inside one swarm value, and the store caps a value at 64 KiB, so the
/// evidence is bounded where it is kept. Room is left for the record's other fields.
pub const DEPUTED_OUTPUT_BUDGET: usize = 32 * 1024;

/// Keep `rows`' output tails, in order, until [`DEPUTED_OUTPUT_BUDGET`] is spent; the rest lose
/// theirs. Returns how many lost one, for `Record::deputed_output_unkept`.
pub fn bound_deputed_output(rows: &mut [DeputedRow]) -> u64 {
    let mut spent = 0usize;
    let mut unkept = 0u64;
    let mut full = false;
    for row in rows.iter_mut() {
        let Some(out) = &row.output else { continue };
        // The first N in order, never a later one that happens to fit (L m/22013).
        if !full && spent + out.len() <= DEPUTED_OUTPUT_BUDGET {
            spent += out.len();
        } else {
            full = true;
            row.output = None;
            unkept += 1;
        }
    }
    unkept
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// Which deputed case a flake is, when it is one (`FlakeEvent::deputed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeputedRef {
    pub verifier: String,
    pub suite: String,
    pub name: String,
    /// What wrote the account: `"nextest"`, or [`UNKNOWN`] for a producer prova doesn't name. Absent on a line an
    /// older prova wrote, before it recorded one: [`FlakeEvent::producer_recorded`] says so, never "another deputy".
    /// Optional and additive, so an older reader skips it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<String>,
    /// The account file the case was read from, when it was read from one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// [`DeputedRef::producer`] for an account nextest wrote.
pub const NEXTEST: &str = "nextest";
/// [`DeputedRef::producer`] for an account whose producer prova doesn't name.
pub const UNKNOWN: &str = "unknown";

impl FlakeEvent {
    /// Whether this flake is a deputed case of a producer prova doesn't know: all that is known of it is that it
    /// failed and passed on one tree, never that it is a concurrency defect or how to stress it.
    /// A line whose producer was never recorded counts too: it can't be shown to be nextest's.
    pub fn of_another_deputy(&self) -> bool {
        self.deputed.as_ref().is_some_and(|d| d.producer.as_deref() != Some(NEXTEST))
    }

    /// Whether a deputed flake's line records what wrote its account. False only for a line an older prova wrote.
    pub fn producer_recorded(&self) -> bool {
        self.deputed.as_ref().is_none_or(|d| d.producer.is_some())
    }
}

/// One flake event — a line of `.prova/var/flakes.jsonl` and a row of `Record::flakes`.
///
/// THE RULE: a test is flaky when a failure and a pass are recorded for it on the same tree digest
/// and the same prova binary (the `--resume` soundness key). Its sources: `"rerun"` (an earlier run
/// of the same tree failed it), `"resume"` (the run a `--resume` re-executed it from, or a
/// `junit.merge` that replaced a red with a re-run pass), `"junit-retry"` (the deputy retried it
/// itself — nextest's `<flakyFailure>`), `"stress"` (copies of one `prova stress` run disagreed).
/// Herald and other readers key on these names; they are a wire format.
///
/// A planted tree (`<clean>+plant:<sha256 of the patch>`, `prova tests falsify --patch`) is its own
/// tree: never equal to the clean tree it was planted on, so a planted red is never a flake of the clean
/// tree, and nothing keyed on a tree (this ledger, `--resume`, the flake history) crosses between them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlakeEvent {
    pub schema: u32,
    /// Always `"flake"` — so the ledger can carry other kinds later without a reader guessing.
    pub kind: String,
    /// The record key of the test: a file-qualified leaf path, or `suite#name` for a deputed case.
    pub test: String,
    /// The deputed case, when the flake is one; `null` for a prova leaf.
    pub deputed: Option<DeputedRef>,
    /// The tree digest both verdicts were recorded over; `null` when the run had none.
    pub tree: Option<String>,
    /// The prova binary fingerprint both verdicts were recorded under.
    pub binary: String,
    pub failed_run: String,
    pub passed_run: String,
    /// The first line of the failure, when one was recorded.
    pub first_failure: Option<String>,
    /// `"resume"` | `"rerun"` | `"junit-retry"` | `"stress"`.
    pub source: String,
    /// RFC 3339, when this event was recorded.
    pub at: String,
    /// The raw node path a `--node` rerun matches, for the console recap. Not part of the wire format.
    #[serde(skip)]
    pub node: Option<String>,
}

/// The current `FlakeEvent::schema`.
pub const FLAKE_SCHEMA: u32 = 1;

/// The ledger's basename under `var/` (the file store's [`crate::state_store::Kind::Flakes`] log).
pub const FLAKES_LEDGER: &str = "flakes.jsonl";

/// The classes a flake is named by once its fix shows what it was (GATE_RELIABILITY's classes: each flake a latent
/// bug, each class made impossible), each with the one line that says it. A reader counts flakes by class: a review
/// node's tally of "asked, answered yes, then flaked in this class" reads them here. A new class is a row here.
pub const FLAKE_CLASSES: &[(&str, &str)] = &[
    ("event-not-time", "a proof asserted before the event that makes its claim true: it waited on time, a count of yields, or a read the system may already have consumed"),
    ("two-readings", "a wait on one representation of a fact and an assert on another (an in-memory settled, a durable record)"),
    ("leaky-world", "a process outlived its test, a path worked only when tidy, or a resource was shared (a port, a build, a scratch dir)"),
    ("product-race", "a real race in the product the flake exposed: a lost update, work spawned after the reply that reports it"),
    ("clock-as-verdict", "elapsed time stood in for a property (linear, prompt, served by an index)"),
    ("evidence-lost", "the red could not be diagnosed: a failure mislabelled, output elided, a killed test left nothing"),
    ("machine", "the machine, not the code: a full disk, paused processes, load from outside"),
];

/// The record kind of a [`FlakeClassed`] row in the flake ledger.
pub const CLASSED_KIND: &str = "classed";

/// A flake named by its class, appended to the flake ledger beside the event it names (by `test` and `failed_run`).
/// The ledger stays append-only: a later row for the same event names it again, and the latest stands. Readers that
/// count flakes read `kind = "flake"` rows alone, so a classed row never counts as a flake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlakeClassed {
    pub schema: u32,
    /// Always [`CLASSED_KIND`].
    pub kind: String,
    /// The flake event's test, as its row names it.
    pub test: String,
    /// The flake event's failed run, as its row names it.
    pub failed_run: String,
    /// One of [`FLAKE_CLASSES`].
    pub class: String,
    /// What showed it: the fix, its commit, the review.
    pub why: String,
    /// RFC 3339, when it was named.
    pub at: String,
}

/// The flake ledger read whole: its flake events in order, and the latest class named for each, by (test, failed_run).
/// Rows of another kind or schema are skipped, so a ledger a newer prova wrote still reads.
#[derive(Debug, Default)]
pub struct FlakeLedger {
    pub events: Vec<FlakeEvent>,
    pub classes: std::collections::BTreeMap<(String, String), FlakeClassed>,
    /// Each leaf's seen state ([`crate::seen`]): the greatest its rows name.
    pub seen: std::collections::BTreeMap<String, crate::seen::Seen>,
}

impl FlakeLedger {
    /// Read a ledger's text.
    pub fn read(text: &str) -> FlakeLedger {
        let mut ledger = FlakeLedger::default();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            if row["schema"].as_u64() != Some(u64::from(FLAKE_SCHEMA)) {
                continue;
            }
            match row["kind"].as_str() {
                Some("flake") => ledger.events.extend(serde_json::from_value::<FlakeEvent>(row).ok()),
                Some(CLASSED_KIND) => {
                    if let Ok(classed) = serde_json::from_value::<FlakeClassed>(row) {
                        ledger.classes.insert((classed.test.clone(), classed.failed_run.clone()), classed);
                    }
                }
                Some(crate::seen::SEEN_KIND) => {
                    if let Ok(row) = serde_json::from_value::<crate::seen::SeenRow>(row) {
                        crate::seen::fold(&mut ledger.seen, &row);
                    }
                }
                _ => {}
            }
        }
        ledger
    }

    /// The class named for `event`, if one is.
    pub fn class_of(&self, event: &FlakeEvent) -> Option<&FlakeClassed> {
        self.classes.get(&(event.test.clone(), event.failed_run.clone()))
    }
}

/// Name a flake's class: refused unless `class` is one of [`FLAKE_CLASSES`] and the ledger holds a flake event for
/// `test` in `failed_run`, each refusal naming what would be accepted.
pub fn classify(
    ledger: &FlakeLedger,
    test: &str,
    failed_run: &str,
    class: &str,
    why: &str,
    at: &str,
) -> Result<FlakeClassed, String> {
    if !FLAKE_CLASSES.iter().any(|(name, _)| *name == class) {
        let names: Vec<&str> = FLAKE_CLASSES.iter().map(|(name, _)| *name).collect();
        return Err(format!("{class:?} is no flake class: one of {}", names.join(", ")));
    }
    if why.trim().is_empty() {
        return Err("a class says what showed it: --why \"<the fix, its commit or review>\"".to_owned());
    }
    if !ledger.events.iter().any(|e| e.test == test && e.failed_run == failed_run) {
        return Err(format!(
            "the ledger holds no flake of {test:?} failed in {failed_run}: `prova flakes` lists each by its test and failed run"
        ));
    }
    Ok(FlakeClassed {
        schema: FLAKE_SCHEMA,
        kind: CLASSED_KIND.to_owned(),
        test: test.to_owned(),
        failed_run: failed_run.to_owned(),
        class: class.to_owned(),
        why: why.to_owned(),
        at: at.to_owned(),
    })
}

/// Append a class row to the store's flake ledger, one line in one append.
pub fn append_classed(
    store: &dyn crate::state_store::StateStore,
    classed: &FlakeClassed,
) -> crate::state_store::StateResult<()> {
    let mut text = serde_json::to_string(classed).map_err(std::io::Error::other)?;
    text.push('\n');
    let identity = [classed.test.as_str(), classed.failed_run.as_str()];
    store.append(crate::state_store::Kind::Flakes, crate::redact::artifact(&text, identity).as_bytes())
}

/// Append flake events to the store's flake ledger — append-only, never truncated: the ledger is the
/// history that lets "red in run A, green in run B" outlive both runs' records. All of `events` go
/// in one append, so concurrent appenders (a stress run beside a gate) never interleave inside a line.
pub fn append_flakes(
    store: &dyn crate::state_store::StateStore,
    events: &[FlakeEvent],
) -> crate::state_store::StateResult<()> {
    if events.is_empty() {
        return Ok(());
    }
    let mut text = String::new();
    for e in events {
        text.push_str(&serde_json::to_string(e).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    let identity = events.iter().flat_map(|e| {
        [e.test.as_str(), e.failed_run.as_str(), e.passed_run.as_str(), e.binary.as_str()]
            .into_iter()
            .chain(e.tree.as_deref())
            .chain(e.deputed.iter().flat_map(|d| [d.verifier.as_str(), d.suite.as_str(), d.name.as_str()]))
    });
    store.append(crate::state_store::Kind::Flakes, crate::redact::artifact(&text, identity).as_bytes())
}

/// Append seen rows ([`crate::seen`]) to the store's flake ledger, all in one append, as [`append_flakes`] does.
pub fn append_seen(
    store: &dyn crate::state_store::StateStore,
    rows: &[crate::seen::SeenRow],
) -> crate::state_store::StateResult<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut text = String::new();
    for r in rows {
        text.push_str(&serde_json::to_string(r).map_err(std::io::Error::other)?);
        text.push('\n');
    }
    let identity = rows.iter().flat_map(|r| [r.test.as_str(), r.run.as_str()]);
    store.append(crate::state_store::Kind::Flakes, crate::redact::artifact(&text, identity).as_bytes())
}

/// The run's verdict, as `last-run.json` spells it: `"red"` when anything failed, else `"flaky"`
/// when any flake was recorded, else `"green"`. Flaky is never green.
pub fn verdict(failed: usize, flaky: usize) -> &'static str {
    if failed > 0 {
        "red"
    } else if flaky > 0 {
        "flaky"
    } else {
        "green"
    }
}
/// One recorded measurement — a named scalar this run observed, with which way is better and which
/// baseline set it belongs to. History for the record, and the source `--update-baseline` reads
/// when asked to move a baseline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasurementRow {
    pub name: String,
    pub value: f64,
    /// `"lower_is_better"` | `"higher_is_better"`.
    pub direction: String,
    /// The baseline set this belongs to (`.prova/baselines/<set>.json`).
    pub set: String,
}

/// One published report — an artifact this run produced and took custody of, with the one line that
/// says what it shows and every form it is available in.
///
/// The record is what makes this equally useful to a person and to an agent: the `summary` answers
/// without opening anything, and `forms` lets each reader take the rendering that suits it — a
/// program reads the `json`, a person opens the `html`, and neither has to cope with the other's.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportRow {
    pub name: String,
    pub summary: String,
    /// Measurements this artifact is the evidence for, so a red ratchet can name where to look.
    #[serde(default)]
    pub explains: Vec<String>,
    /// `kind` → path, sorted by kind. A map because one kind per report is every case so far, and
    /// it is what a chooser (`prova reports <name> --kind html`) keys on.
    pub forms: BTreeMap<String, String>,
}

/// One run, as a durable fact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    /// Schema version of this file, so a future reader can refuse an unfamiliar shape rather than
    /// silently misread it.
    pub schema: u32,
    /// The prova version that produced it.
    pub version: String,
    /// Which build of the binary produced it.
    pub binary: String,
    /// This run's identity, so a reused verdict can name the run that executed it. Defaulted so
    /// records from before it existed parse (they can never be resumed from: no id, no tree).
    #[serde(default)]
    pub run_id: String,
    /// The digest of every file the VCS tracks, taken at the start of the run and confirmed at its
    /// end (docs/plans/resume.md#phase-1a). `None` when there is no VCS, or when the tree CHANGED
    /// during the run — a record whose verdicts belong to no single tree cannot be resumed from.
    #[serde(default)]
    pub tree: Option<String>,
    /// The commit the run was for, so an auditor joins a record to its pull request without
    /// recomputing the tree: a pull request's head on GitHub's pull_request events, else GITHUB_SHA,
    /// else a clean working copy's commit. `None` when none is known, or the working copy has
    /// changes the commit doesn't hold. Optional and unversioned: an older reader ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// For every `Executed::Reused` leaf: the run that actually executed it.
    #[serde(default)]
    pub reused_from: BTreeMap<String, String>,
    /// The `Executed::Reused` leaves carried by INPUT-keyed reuse (`--reuse`,
    /// docs/plans/resume.md#phase-2), each with the key it matched; every other reused leaf was
    /// carried over the identical tree. The two vouch for different things — only the leaf's
    /// declared inputs, versus every tracked byte — so no reader may take one for the other.
    #[serde(default)]
    pub reused_inputs: BTreeMap<String, String>,
    /// How the run was narrowed, spelled as it was asked for. Empty means "everything".
    pub selection: Vec<String>,
    pub duration_ms: u64,
    pub summary: Counts,
    /// Every leaf that ran, and what became of it.
    pub executed: BTreeMap<String, Executed>,
    /// For each `failed` or `flaky` leaf in `executed`, its own words (keyed alike). Defaulted, so an
    /// older record without it loads, and an older reader skips it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub failures: BTreeMap<String, Failure>,
    /// Each leaf this run executed, keyed as `executed` is, with its own wall time in milliseconds,
    /// so a reader can price a leaf without the human lines. A reused leaf has none: it did not run
    /// here. Defaulted, so an older record loads, and an older reader skips it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub executed_ms: BTreeMap<String, u64>,
    /// Named, not summed — the whole point of the record.
    pub skipped: Vec<Skipped>,
    /// Named, not summed. Deselection and skipping have different causes and one consequence.
    pub deselected: Vec<String>,
    /// The measurement account: every scalar a `measure.record`/`measure.ratchet` call took this
    /// run, with its direction and baseline set. Defaulted so records from before it existed parse.
    #[serde(default)]
    pub measurements: Vec<MeasurementRow>,
    /// Held topologies this run ATTACHED to instead of provisioning
    /// (docs/design/topologies.md#attach-is-recorded). Live-state evidence is legitimately weaker
    /// than hermetic evidence — the environment was not built by this run and may carry state from
    /// prior ones — so the provenance is on the record for `attest`/`evidence` to weigh. Defaulted
    /// so records from before attach existed still parse.
    #[serde(default)]
    pub attached: Vec<String>,
    /// Run-scoped dependency overrides (`prova --dep`, `PROVA_DEP_<NAME>`), one line each:
    /// `standards: tag v1.3.0 -> tag v1.4.0 (--dep)`. The evidence names the version that was
    /// judged when it was not the manifest's. Defaulted so records from before it existed parse.
    #[serde(default)]
    pub dependency_overrides: Vec<String>,
    /// The sources this run rendered from local checkouts (`prova --local`, `local = true`). A run
    /// that has any proves code on one machine that no one pushed: it records no tree, and attest
    /// refuses it as evidence, naming these. Defaulted so records from before it existed parse.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_renders: Vec<String>,
    /// The leaves this run ran that have never failed by their own assertion ([`crate::seen`]): a note, never a
    /// verdict. Defaulted and skipped when empty, so an older record loads and an older reader skips it (no schema
    /// bump: it restricts nothing).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never_seen_red: Vec<String>,
    /// On a fresh seen ledger, how many leaves this run adopted as proven ([`crate::seen`]). Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_adopted: Option<usize>,
    /// The leaves this run passed for the first time since they were seen red ([`crate::seen`]): each asked, once,
    /// what broken system would still pass it. A note; defaulted and skipped when empty, as `never_seen_red` is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub first_green: Vec<String>,
    /// The report account: every artifact a conduct published this run, in custody. Defaulted so
    /// records written before reports existed still parse.
    #[serde(default)]
    pub reports: Vec<ReportRow>,

    /// The attention account: every reminder with its evaluated state.
    #[serde(default)]
    pub reminders: Vec<ReminderEntry>,
    /// The deputed account: every case a verifier facet ingested this run, with provenance.
    #[serde(default)]
    pub deputed: Vec<DeputedRow>,
    /// True when the run that adopted these cases was SELECTED (`-k`/`--node`/`--tags`): a
    /// narrowed run may have narrowed its deputies' conducts too
    /// (docs/design/verifiers.md#selection-pushdown-into-conducts), so this deputed account is
    /// partial — honest for what it lists, silent about what the narrowing excluded. Attest and
    /// evidence surface it; the unnarrowed CI run records false here. A run scoped by named paths
    /// (`prova proofs/x.prova.lua`) is not counted (L's nit claims-narrowed-scope): its record holds those files'
    /// leaves alone, so a reader that judges a whole account reads a run of the whole package or profile.
    #[serde(default)]
    pub deputed_narrowed: bool,
    /// For each leaf this run carried that had adopted deputed cases: the run whose `deputed` holds them, and how
    /// many (R m/87582). A carried leaf conducts nothing, so `deputed` has none of its cases, and without this an
    /// empty one reads as no cases at all. Skipped when empty, so older records and readers are unchanged; a leaf
    /// carried from a run whose journal or store an older build wrote isn't here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub deputed_elsewhere: BTreeMap<String, DeputedElsewhere>,
    /// How many failed deputed cases' output tails were NOT kept, past [`DEPUTED_OUTPUT_BUDGET`]:
    /// the record crosses hosts in one swarm value, so its output is bounded as a whole, the first
    /// failed cases in record order keeping theirs (D m/21985). Their junit artifact has them.
    /// Defaulted, and skipped when 0, so older records and readers are unchanged.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub deputed_output_unkept: u64,
    /// `"green"` | `"flaky"` | `"red"` (see [`verdict`]). Empty in a record from before it existed.
    #[serde(default)]
    pub verdict: String,
    /// Every flake this run recorded, in the ledger's own shape.
    #[serde(default)]
    pub flakes: Vec<FlakeEvent>,
    /// The build dir whose `.space-lease` the run held (its cargo build_directory), when it held one: a gate tells two
    /// runs' build dirs apart by it (L m/34449). Absent in an older record, and when no lease was held.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_dir: Option<String>,
    /// What the plant this run was part of proved (`prova tests falsify --patch`), stamped once the plant ended and
    /// its tree was restored. A planted record (its tree says `+plant:`) without one proves nothing: the plant was
    /// stopped, its tree is not back, or a prova from before stamps wrote it. Absent on every other run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<PlantStamp>,
    /// Each claim a leaf spoke for by its `claim:<id>` tag, and what it came to ([`verdicts`]; R m/83596): the one
    /// field a reader that judges claims reads (Herald's verdict facts). Defaulted, and skipped when empty, so an
    /// older record loads and an older reader skips it (no schema bump: it restricts nothing).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub claims: BTreeMap<String, ClaimVerdict>,
    /// True when the run was SELECTED (`-k`, `--node`, `--tags`): a claim's leaves the selection left out never spoke,
    /// so `claims` is honest for what ran and silent about the rest, as [`Record::deputed_narrowed`] is, and like it
    /// not counting a run scoped by named paths (`prova proofs/x.prova.lua`): a claim's leaves in other files never
    /// spoke there, so a reader that judges claims reads a run of the whole package or profile. Skipped when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub claims_narrowed: bool,
    /// Each claim this run held a leaf of back from (a switch not thrown, a profile's tags, a selection), and those
    /// leaves: the claims in no `claims` row are here, and one in both was judged by only some of its leaves. So a
    /// reader judges each claim by value, where `claims_narrowed` says only that some claim may be short. Empty: no
    /// leaf of any claim was held back. Absent: a prova from before this field wrote the record, and nobody said. A
    /// file the run never loaded (one scoped by named paths) isn't known here, as for `claims`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claims_not_run: Option<BTreeMap<String, Vec<String>>>,
    /// The rows in the run only because a selected one depends on them, as they came out: a plant inverts and judges
    /// none of them (docs/design/lifecycle.md#falsify-judges-the-selected). Defaulted, and skipped when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pulled_in: Vec<String>,
    /// The leaves a switch held back, each with the switch: they are in `deselected` too, which a
    /// selection also fills, so this is how `attest` tells "not thrown" from "not selected". Defaulted,
    /// and skipped when empty; an older record has none, so its deselections read as NOT, never GATED.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub switched_off: Vec<SwitchedOff>,
}

/// What a whole plant proved, over every one of its runs; the same stamp is on each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantStamp {
    pub id: String,
    /// `"red"` | `"vacuous"` | `"hang"` | `"no-build"`.
    pub verdict: String,
    /// The plant's runs, in order.
    pub runs: Vec<String>,
    /// How many of its runs were red for everything selected, of how many.
    pub red_on: usize,
    pub of: usize,
    /// Always true: a plant whose tree is not back stamps nothing.
    pub restored: bool,
    pub patch_sha256: String,
    /// The files the defect was planted in.
    pub files: Vec<PlantedFile>,
    /// Each selected row: `"red"` in every run, or `"survived"` | `"hung"` | `"unjudged"`.
    pub rows: BTreeMap<String, String>,
    /// Each adopted case, by `suite#name`, the same way.
    #[serde(default)]
    pub cases: BTreeMap<String, String>,
}

/// A file a plant changed, and how: `"modified"` | `"created"` | `"deleted"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlantedFile {
    pub path: String,
    pub change: String,
}

pub mod claims;
pub mod verdicts;

pub use verdicts::{claim_of, claim_verdicts, ClaimVerdict, CLAIM_TAG};

pub use claims::{
    backlog, digest, matching_id, pin, promote, reconcile, scan, scan_reporting, split_pin, Claim, ClaimError, Kind,
    Owed, Status,
};

impl Record {
    /// The filters that narrowed the run (`-k`, `--tags`, `--node`, `--promises`, `--falsify`), as they were spelled.
    /// Explicit paths are in [`Record::selection`] too and are no filter: the files they name ran whole.
    pub fn filters(&self) -> impl Iterator<Item = &str> {
        self.selection.iter().map(String::as_str).filter(|s| s.starts_with('-'))
    }
}

/// Read the record at the given path.
pub fn read_record(path: &Path) -> Result<Record, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("cannot parse {}: {e}", path.display()))
}

/// The verdict for one obligation, against one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attested {
    /// A covering proof ran and passed.
    Yes { path: String },
    /// A covering proof ran and did not pass.
    Red { path: String, outcome: Executed },
    /// A covering proof exists, and did not run.
    NoEvidence { path: String, why: String },
    /// Every covering proof that did not pass was held back by this host alone: a `requires` it
    /// answered no to, or a switch not thrown (docs/plans/attest-gated-claims.md). Not attested; a
    /// gate may accept it per run (`--gated=warn`), never by setting. `why` names the gate.
    Gated { path: String, why: String },
    /// Nothing claims to discharge this address at all.
    Unbound,
}

/// Why a covering proof was held back by this host alone, read by value from the record: the
/// `requires` on its skip, or its switch. `None` for every other reason it did not run.
fn gated_in(record: &Record, binding: &str) -> Option<String> {
    if let Some(requires) = record.skipped.iter().find(|s| s.path == binding).and_then(|s| s.requires.as_deref()) {
        return Some(format!("needs {requires:?}, which this host answered no to"));
    }
    record.switched_off.iter().find(|s| s.path == binding).map(|s| format!("switch {:?} not thrown", s.switch))
}

impl Attested {
    /// Only an executed, passing proof attests. Everything else — red, skipped, deselected, absent,
    /// unbound — is the absence of evidence, and exiting 0 on "I found nothing to check" is the
    /// vacuous pass this whole line of work exists to refuse.
    pub fn is_attested(&self) -> bool {
        matches!(self, Attested::Yes { .. })
    }
}

/// Reconcile one obligation address against a run record.
///
/// `bindings` are the node paths of the proofs that claim to cover the address (pins already
/// stripped by the caller — a pin says which prose was accepted, not which proof ran).
///
/// Resolved worst-first: if ANY covering proof failed to produce evidence, the obligation is not
/// attested, even when a sibling passed. Two proofs covering one claim are two things that must
/// hold, not a menu.
pub fn attest(record: &Record, bindings: &[String]) -> Attested {
    if bindings.is_empty() {
        return Attested::Unbound;
    }
    // Held, not returned: GATED is the one verdict that softens a fail, so any other covering proof
    // that is red or missing still wins.
    let mut gated: Option<Attested> = None;
    for binding in bindings {
        if let Some(why) = gated_in(record, binding) {
            gated.get_or_insert(Attested::Gated { path: binding.clone(), why });
            continue;
        }
        if let Some(skipped) = record.skipped.iter().find(|s| &s.path == binding) {
            return Attested::NoEvidence { path: binding.clone(), why: skipped.reason.clone() };
        }
        if record.deselected.iter().any(|d| d == binding) {
            return Attested::NoEvidence {
                path: binding.clone(),
                why: "deselected by the run's selection".to_string(),
            };
        }
        match record.executed.get(binding) {
            // A reused pass is a pass over these same bytes, carried forward from the run that
            // executed it: `--resume` refuses any tree, binary or selection mismatch before reusing
            // anything, and `--reuse` carries only a leaf whose DECLARED inputs, declaring file and
            // prova version are byte-identical — the author's declaration is the warrant there.
            Some(Executed::Passed) | Some(Executed::Reused) => {}
            Some(&outcome) => return Attested::Red { path: binding.clone(), outcome },
            // Absent from a record that names its skips and deselections: this proof was not in the
            // run at all. A record from before the proof was written looks exactly like this, which
            // is the correct reading — that run is not evidence for it.
            None => {
                return Attested::NoEvidence {
                    path: binding.clone(),
                    why: "not present in the recorded run".to_string(),
                }
            }
        }
    }
    gated.unwrap_or_else(|| Attested::Yes { path: bindings[0].clone() })
}

/// The verdict for one obligation over several records — one per CI job or leg
/// (docs/plans/attest-across-records.md). Each variant names the run it speaks for, so a reader can
/// find the job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JointAttested {
    /// Every covering proof passed in at least one record and was red in none. `run` is the run
    /// that executed the first binding: for a reused pass, the run it was reused FROM.
    Yes { path: String, run: String },
    /// A covering proof was red in some record. `passed_in` names a record it passed in, when one
    /// did: two legs disagreeing is a platform failure, said with both outcomes.
    Red { path: String, outcome: Executed, run: String, passed_in: Option<String> },
    /// A covering proof executed in no record. `why` gives each record's own reason, or the runs an
    /// infra case came from.
    NoEvidence { path: String, why: String },
    /// A covering proof was held back by its host in EVERY record (`Attested::Gated`), and no other
    /// covering proof is red or missing. One leg that could run it and didn't pass it is NOT.
    Gated { path: String, why: String },
    /// Nothing claims to discharge this address at all.
    Unbound,
}

impl JointAttested {
    pub fn is_attested(&self) -> bool {
        matches!(self, JointAttested::Yes { .. })
    }
}

/// Every record must be a whole run of what it names, on one tree: a pass on another tree is not evidence for this one,
/// and a filtered run may have filtered the cases its leaves adopted, so a leaf's pass there can stand for a few of
/// them. `Err` names the first record that was filtered, the first that differs, or the first with no tree at all.
pub fn one_tree(records: &[Record]) -> Result<(), String> {
    let Some(first) = records.first() else { return Ok(()) };
    if records.len() == 1 {
        return Ok(());
    }
    if let Some(r) = records.iter().find(|r| r.filters().next().is_some()) {
        let by = r.filters().collect::<Vec<_>>().join(" ");
        return Err(format!("run {} was narrowed ({by}), so it can't be joined with another record", r.run_id));
    }
    let Some(tree) = first.tree.as_deref() else {
        return Err(format!("run {} recorded no tree, so it can't be joined with another record", first.run_id));
    };
    for r in &records[1..] {
        match r.tree.as_deref() {
            Some(t) if t == tree => {}
            Some(t) => {
                return Err(format!(
                    "the records ran on different trees: run {} on {tree}, run {} on {t}",
                    first.run_id, r.run_id
                ))
            }
            None => {
                return Err(format!("run {} recorded no tree, so it can't be joined with another record", r.run_id))
            }
        }
    }
    Ok(())
}

/// Reconcile one obligation address over several records (the callers check [`one_tree`] first).
///
/// Per covering proof: red in ANY record wins; otherwise a pass (or reuse) in any record is evidence,
/// and a skip or deselection elsewhere doesn't veto it. An infra failure (`cause = "infra"`: a missed
/// slot, a host errno, an unmet `requires` under strict) is neither red nor evidence: the host could
/// not judge. Across proofs it stays worst-first, as [`attest`] is: two covering proofs are two
/// things that must hold.
pub fn attest_over(records: &[Record], bindings: &[String]) -> JointAttested {
    let mut first_yes: Option<JointAttested> = None;
    let mut gated: Option<JointAttested> = None;
    for binding in bindings {
        let verdict = attest_one_over(records, binding);
        match verdict {
            JointAttested::Yes { .. } => {
                first_yes.get_or_insert(verdict);
            }
            JointAttested::Gated { .. } => {
                gated.get_or_insert(verdict);
            }
            _ => return verdict,
        }
    }
    gated.or(first_yes).unwrap_or(JointAttested::Unbound)
}

/// One covering proof over every record: red anywhere wins, then a pass anywhere, then infra, then
/// each record's own reason it did not execute.
fn attest_one_over(records: &[Record], binding: &str) -> JointAttested {
    let mut passed: Option<String> = None;
    let mut red: Option<(Executed, String)> = None;
    let mut infra: Vec<String> = Vec::new();
    let mut absent: Vec<String> = Vec::new();
    let mut gated: Vec<String> = Vec::new();
    for r in records {
        if let Some(why) = gated_in(r, binding) {
            gated.push(format!("{why} in {}", r.run_id));
            continue;
        }
        if let Some(s) = r.skipped.iter().find(|s| s.path == binding) {
            absent.push(format!("skipped in {}: {}", r.run_id, s.reason));
            continue;
        }
        if r.deselected.iter().any(|d| d == binding) {
            absent.push(format!("deselected in {}", r.run_id));
            continue;
        }
        match r.executed.get(binding) {
            Some(Executed::Passed) => {
                passed.get_or_insert_with(|| r.run_id.clone());
            }
            Some(Executed::Reused) => {
                passed.get_or_insert_with(|| r.reused_from.get(binding).cloned().unwrap_or_else(|| r.run_id.clone()));
            }
            Some(Executed::Failed) if r.failures.get(binding).and_then(|f| f.cause.as_deref()) == Some(CAUSE_INFRA) => {
                infra.push(r.run_id.clone());
            }
            Some(&outcome) => {
                red.get_or_insert_with(|| (outcome, r.run_id.clone()));
            }
            None => absent.push(format!("not present in {}", r.run_id)),
        }
    }
    let path = binding.to_string();
    match (red, passed) {
        (Some((outcome, run)), passed_in) => JointAttested::Red { path, outcome, run, passed_in },
        (None, Some(run)) => JointAttested::Yes { path, run },
        (None, None) if !infra.is_empty() => {
            JointAttested::NoEvidence { path, why: format!("infra in {}", infra.join(", ")) }
        }
        (None, None) if absent.is_empty() => JointAttested::Gated { path, why: gated.join("; ") },
        (None, None) => {
            JointAttested::NoEvidence { path, why: absent.into_iter().chain(gated).collect::<Vec<_>>().join("; ") }
        }
    }
}
/// A deputed case's verdict over several records (`attest junit:<suite>#<case> --record ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeputedOver {
    /// It passed in at least one record and failed in none; `run` conducted the first pass (for a resumed deputy,
    /// the run it was carried from), `file` is the artifact it was read from.
    Yes { run: String, file: String },
    /// It failed or errored in some record; `passed_in` names a record it passed in, when one did.
    Red { outcome: String, message: Option<String>, run: String, passed_in: Option<String> },
    /// It passed and failed in no record: each record's own reason (skipped, flaky, infra, not ingested).
    NoEvidence { why: String },
}

/// One deputed case over `records`, joined as claims are: a failure or an error in any record wins, a pass in any
/// is evidence, and anything else (skipped, flaky, infra, absent) is neither, said per record.
pub fn deputed_over(records: &[Record], verifier: &str, suite: &str, name: &str) -> DeputedOver {
    let mut passed: Option<(String, String)> = None;
    let mut red: Option<(String, Option<String>, String)> = None;
    let mut neither: Vec<String> = Vec::new();
    for r in records {
        match r.deputed.iter().find(|d| d.verifier == verifier && d.suite == suite && d.name == name) {
            Some(d) if d.outcome == "passed" => {
                let run = d.reused_from.clone().unwrap_or_else(|| r.run_id.clone());
                passed.get_or_insert((run, d.file.clone()));
            }
            Some(d) if d.outcome == "failed" || d.outcome == "error" => {
                red.get_or_insert((d.outcome.clone(), d.message.clone(), r.run_id.clone()));
            }
            Some(d) => neither.push(format!("{} in {}", d.outcome, r.run_id)),
            None if r.deputed_narrowed => neither.push(format!("not conducted in {} (a NARROWED run)", r.run_id)),
            None => neither.push(format!("not ingested in {}", r.run_id)),
        }
    }
    match (red, passed) {
        (Some((outcome, message, run)), passed_in) => {
            DeputedOver::Red { outcome, message, run, passed_in: passed_in.map(|(r, _)| r) }
        }
        (None, Some((run, file))) => DeputedOver::Yes { run, file },
        (None, None) => DeputedOver::NoEvidence { why: neither.join("; ") },
    }
}

/// The whole account, computed once — every stage of the lifecycle with its count, plus the
/// debts. The stages, statically: a claim is BOUND when at least one proof covers it. PROMISED is
/// the open surface across every origin (claim-covering or not — an open promise is owed either
/// way). ATTESTED needs the record, and its absence is `None` — a stated fact, never a zero.
#[derive(Debug, Clone, Serialize)]
pub struct Account {
    pub claimed: usize,
    pub bound: usize,
    pub promised: usize,
    pub attested: Option<usize>,
    pub owed: Vec<Owed>,
}

/// What an account reads: this checkout's last run, judged by [`attest`], or the records `--record` named, joined by
/// [`attest_over`] even when only one is named, so `evidence --record a.json` says what `attest --record a.json` says.
#[derive(Clone, Copy)]
enum Reading<'a> {
    Last(&'a Record),
    Named(&'a [Record]),
}

impl Reading<'_> {
    fn attested(self, bindings: &[String]) -> bool {
        match self {
            Reading::Last(r) => attest(r, bindings).is_attested(),
            Reading::Named(records) => attest_over(records, bindings).is_attested(),
        }
    }

    /// The proof that held the claim back by its host alone, where, and why; `None` when it isn't GATED.
    fn gated(self, bindings: &[String]) -> Option<(String, String, String)> {
        match self {
            Reading::Last(r) => match attest(r, bindings) {
                Attested::Gated { path, why } => Some((path, format!("run {}", r.run_id), why)),
                _ => None,
            },
            Reading::Named(records) => match attest_over(records, bindings) {
                JointAttested::Gated { path, why } => Some((path, "any record named".to_string(), why)),
                _ => None,
            },
        }
    }
}

/// Reconcile claims, obligations and an optional run record into the whole account.
pub fn account(claims: &[Claim], proofs: &[crate::ProofObligation], record: Option<&Record>) -> Account {
    account_reading(claims, proofs, record.map(Reading::Last))
}

/// The account over the records named (one CI job's each), joined as `attest --record` joins them: red in any wins,
/// a pass in any is evidence, infra is neither. No records is no run: ATTESTED is `None`, never a zero. The caller
/// checks the records share one tree ([`one_tree`]).
pub fn account_over(claims: &[Claim], proofs: &[crate::ProofObligation], records: &[Record]) -> Account {
    account_reading(claims, proofs, (!records.is_empty()).then_some(Reading::Named(records)))
}

fn account_reading(claims: &[Claim], proofs: &[crate::ProofObligation], reading: Option<Reading<'_>>) -> Account {
    let bindings_for = |address: &str| bindings(proofs, address);
    // The account speaks only of claims. Backlog items are the muted state — captured, but not part
    // of what is CLAIMED/BOUND/ATTESTED — so they are filtered out here exactly as they are from
    // `owed`. `reconcile` still sees them all: a proof covering a cold item is worth a BACKLOGGED row.
    let active = || claims.iter().filter(|c| c.kind == Kind::Claim);
    let claimed = active().count();
    let bound = active().filter(|c| !bindings_for(&c.address).is_empty()).count();
    let promised = proofs.iter().filter(|p| p.promises.is_some()).count();
    let attested = reading.map(|r| active().filter(|c| r.attested(&bindings_for(&c.address))).count());
    let mut owed = reconcile(claims, proofs);
    if let Some(r) = reading {
        owed.extend(gated_reading(claims, proofs, r));
    }
    Account { claimed, bound, promised, attested, owed }
}

/// The proofs that cover `address`, by path.
fn bindings(proofs: &[crate::ProofObligation], address: &str) -> Vec<String> {
    proofs.iter().filter(|p| p.covers.iter().any(|c| split_pin(c).0 == address)).map(|p| p.path.clone()).collect()
}

/// A GATED row for each claim the record held back by its host alone: with
/// `--gated=warn` on every leg, nothing else would say that no run anywhere proves it.
pub fn gated_owed(claims: &[Claim], proofs: &[crate::ProofObligation], record: &Record) -> Vec<Owed> {
    gated_reading(claims, proofs, Reading::Last(record))
}

/// [`gated_owed`] over the records named: a claim is owed as GATED only when every record held its proof back,
/// so one job that proved it leaves nothing owed. No records owe nothing.
pub fn gated_owed_over(claims: &[Claim], proofs: &[crate::ProofObligation], records: &[Record]) -> Vec<Owed> {
    if records.is_empty() {
        return Vec::new();
    }
    gated_reading(claims, proofs, Reading::Named(records))
}

fn gated_reading(claims: &[Claim], proofs: &[crate::ProofObligation], reading: Reading<'_>) -> Vec<Owed> {
    claims
        .iter()
        .filter(|c| c.kind == Kind::Claim)
        .filter_map(|c| {
            reading.gated(&bindings(proofs, &c.address)).map(|(path, in_what, why)| Owed {
                status: Status::Gated,
                subject: c.address.clone(),
                detail: format!("{path} was not run in {in_what} ({why}); no run here has proven it"),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ledger reads its flakes and the latest class of each, and skips what it can't read: a row of another
    /// kind or a newer schema (a newer prova's), and a line that isn't JSON, so a reader never fails on the ledger.
    #[test]
    fn the_ledger_reads_flakes_and_the_latest_class_and_skips_what_it_cannot_read() {
        let flake = r#"{"schema":1,"kind":"flake","test":"a","deputed":null,"tree":null,"binary":"b","failed_run":"run-1","passed_run":"run-2","first_failure":null,"source":"rerun","at":"t"}"#;
        let classed = |class: &str| {
            format!(
                r#"{{"schema":1,"kind":"classed","test":"a","failed_run":"run-1","class":"{class}","why":"w","at":"t"}}"#
            )
        };
        let text = [
            flake.to_owned(),
            classed("machine"),
            classed("event-not-time"),
            r#"{"schema":2,"kind":"flake","test":"newer"}"#.to_owned(),
            r#"{"schema":1,"kind":"note","test":"a"}"#.to_owned(),
            "not json".to_owned(),
        ]
        .join("\n");
        let ledger = FlakeLedger::read(&text);
        assert_eq!(ledger.events.len(), 1);
        assert_eq!(ledger.class_of(&ledger.events[0]).map(|c| c.class.as_str()), Some("event-not-time"));
    }

    /// The schema-1 back-compat contract: `"promised"` is the current spelling, and a pre-rename
    /// record's `"spec"` still loads (until the next run rewrites it) — a stale record must load,
    /// never error. Unknown spellings refuse rather than silently misread.
    #[test]
    fn executed_reads_both_spellings_and_refuses_unknown() {
        assert_eq!(serde_json::to_string(&Executed::Promised).unwrap(), "\"promised\"");
        assert_eq!(serde_json::from_str::<Executed>("\"promised\"").unwrap(), Executed::Promised);
        assert_eq!(serde_json::from_str::<Executed>("\"spec\"").unwrap(), Executed::Promised);
        assert_eq!(serde_json::from_str::<Executed>("\"passed\"").unwrap(), Executed::Passed);
        assert!(serde_json::from_str::<Executed>("\"exploded\"").is_err());
    }

    /// A record from before `measurements`/`deputed`/`reminders` existed still parses — the
    /// defaulted fields are what let an old var/ record survive an upgrade.
    #[test]
    fn a_minimal_old_record_still_parses() {
        let old = r#"{
            "schema": 1, "version": "0.11.0", "binary": "x", "selection": [],
            "duration_ms": 5, "summary": {},
            "executed": { "a › b": "spec" }, "skipped": [], "deselected": []
        }"#;
        let rec: Record = serde_json::from_str(old).unwrap();
        assert_eq!(rec.executed["a › b"], Executed::Promised);
        assert!(rec.measurements.is_empty());
    }

    /// E m/14546: `failures` is additive. A record written before it loads with none, and one that
    /// has none writes none, so an older reader meets nothing new on a green run.
    #[test]
    fn a_record_from_before_failures_loads_and_an_empty_map_is_not_written() {
        let old = r#"{
            "schema": 5, "version": "0.30.0", "binary": "x", "selection": [],
            "duration_ms": 5, "summary": { "failed": 1 },
            "executed": { "f › red": "failed" }, "skipped": [], "deselected": []
        }"#;
        let rec: Record = serde_json::from_str(old).unwrap();
        assert!(rec.failures.is_empty());
        assert!(!serde_json::to_string(&rec).unwrap().contains("failures"));
    }

    /// The cap keeps the tail on a char boundary, says the cut, and leaves a short message whole.
    #[test]
    fn a_failure_message_is_capped_from_the_head_on_a_char_boundary() {
        let short = Failure::new("boom", Some(3), Some(CAUSE_INFRA));
        assert_eq!((short.message.as_str(), short.cut, short.line), ("boom", None, Some(3)));
        assert_eq!(short.cause.as_deref(), Some(CAUSE_INFRA));

        for pad in 0..4 {
            let long = format!("{}{}tail", "x".repeat(pad), "é".repeat(FAILURE_MESSAGE_AT_MOST));
            let cut = Failure::new(&long, None, None);
            assert!(cut.message.len() <= FAILURE_MESSAGE_AT_MOST, "{}", cut.message.len());
            assert!(cut.message.starts_with(FAILURE_CUT_MARK) && cut.message.ends_with("tail"));
            let kept = cut.message.len() - FAILURE_CUT_MARK.len();
            assert_eq!(cut.cut, Some((long.len() - kept) as u64), "the cut counts what went");
        }
        let exact = "y".repeat(FAILURE_MESSAGE_AT_MOST);
        assert_eq!(Failure::new(&exact, None, None).cut, None, "at the cap is whole");
    }

    fn record_with(executed: &[(&str, Executed)], skipped: &[(&str, &str)], desel: &[&str]) -> Record {
        Record {
            schema: 1,
            version: "test".into(),
            binary: "test".into(),
            run_id: String::new(),
            tree: None,
            commit: None,
            reused_from: BTreeMap::new(),
            reused_inputs: BTreeMap::new(),
            selection: Vec::new(),
            duration_ms: 0,
            summary: Counts::default(),
            executed: executed.iter().map(|(p, o)| (p.to_string(), *o)).collect(),
            failures: BTreeMap::new(),
            executed_ms: Default::default(),
            skipped: skipped
                .iter()
                .map(|(p, r)| Skipped { path: p.to_string(), reason: r.to_string(), requires: None })
                .collect(),
            deselected: desel.iter().map(|d| d.to_string()).collect(),
            reminders: Vec::new(),
            deputed: Vec::new(),
            deputed_narrowed: false,
            deputed_elsewhere: BTreeMap::new(),
            deputed_output_unkept: 0,
            build_dir: None,
            plant: None,
            claims: BTreeMap::new(),
            claims_narrowed: false,
            claims_not_run: None,
            pulled_in: Vec::new(),
            switched_off: Vec::new(),
            verdict: String::new(),
            flakes: Vec::new(),
            measurements: Vec::new(),
            attached: Vec::new(),
            dependency_overrides: Vec::new(),
            local_renders: Vec::new(),
            never_seen_red: Vec::new(),
            seen_adopted: None,
            first_green: Vec::new(),
            reports: Vec::new(),
        }
    }

    #[test]
    fn deselected_and_absent_proofs_attest_nothing() {
        let desel = record_with(&[], &[], &["busy"]);
        assert!(!attest(&desel, &["busy".to_string()]).is_attested());

        let absent = record_with(&[("other", Executed::Passed)], &[], &[]);
        assert!(!attest(&absent, &["busy".to_string()]).is_attested());
    }

    #[test]
    fn an_open_spec_never_attests() {
        let r = record_with(&[("drain", Executed::Promised)], &[], &[]);
        assert!(!attest(&r, &["drain".to_string()]).is_attested());
    }

    #[test]
    fn an_unbound_address_is_not_a_pass() {
        let r = record_with(&[("busy", Executed::Passed)], &[], &[]);
        assert_eq!(attest(&r, &[]), Attested::Unbound);
        assert!(!Attested::Unbound.is_attested());
    }

    #[test]
    fn every_binding_must_produce_evidence_not_just_one() {
        let r = record_with(&[("a", Executed::Passed)], &[("b", "no docker")], &[]);
        assert!(!attest(&r, &["a".to_string(), "b".to_string()]).is_attested());
    }

    #[test]
    fn an_executed_passing_proof_attests() {
        let r = record_with(&[("busy", Executed::Passed)], &[], &[]);
        assert!(attest(&r, &["busy".to_string()]).is_attested());
    }

    /// A pass `--resume` carried forward is evidence (the same tree produced it) under its own
    /// spelling — `"reused"`, never `"passed"` — so no reader mistakes it for this run's execution.
    #[test]
    fn a_reused_pass_attests_and_is_spelled_reused() {
        let r = record_with(&[("busy", Executed::Reused)], &[], &[]);
        assert!(attest(&r, &["busy".to_string()]).is_attested());
        assert_eq!(serde_json::to_string(&Executed::Reused).unwrap(), "\"reused\"");
        assert_eq!(serde_json::from_str::<Executed>("\"reused\"").unwrap(), Executed::Reused);
    }

    /// A flaky pass is spelled `"flaky"` and attests NOTHING: a test that failed and passed on one
    /// tree is a defect, not evidence.
    #[test]
    fn a_flaky_pass_never_attests() {
        let r = record_with(&[("busy", Executed::Flaky)], &[], &[]);
        assert_eq!(attest(&r, &["busy".to_string()]), Attested::Red { path: "busy".into(), outcome: Executed::Flaky });
        assert_eq!(serde_json::to_string(&Executed::Flaky).unwrap(), "\"flaky\"");
    }

    #[test]
    fn the_verdict_is_never_green_with_a_flake() {
        assert_eq!(verdict(0, 0), "green");
        assert_eq!(verdict(0, 2), "flaky");
        assert_eq!(verdict(1, 2), "red");
    }

    /// The ledger appends: a second write keeps the first line, and each line is one parseable event.
    #[test]
    fn the_flake_ledger_appends_and_never_truncates() {
        let dir = std::env::temp_dir().join(format!("prova-flakes-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(FLAKES_LEDGER);
        let store = crate::state_store::FileStore::new(&dir, dir.join("reuse"));
        let ev = |test: &str| FlakeEvent {
            schema: FLAKE_SCHEMA,
            kind: "flake".into(),
            test: test.into(),
            deputed: None,
            tree: Some("jj:abc".into()),
            binary: "b".into(),
            failed_run: "run-1".into(),
            passed_run: "run-2".into(),
            first_failure: Some("boom".into()),
            source: "rerun".into(),
            at: "2026-10-30T00:00:00Z".into(),
            node: None,
        };
        append_flakes(&store, &[ev("a")]).unwrap();
        append_flakes(&store, &[ev("b")]).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<FlakeEvent> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.iter().map(|e| e.test.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(text.contains("\"deputed\":null"), "a leaf flake says so: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D m/21985: a record's output is bounded as a whole. Past the budget, the first failed cases
    /// in record order keep their tails and the rest keep none, counted for the record.
    #[test]
    fn a_records_output_is_bounded_as_a_whole_and_the_unkept_are_counted() {
        let row = |n: usize| DeputedRow {
            verifier: "junit".into(),
            suite: "s".into(),
            name: format!("case_{n}"),
            outcome: "failed".into(),
            message: None,
            time_ms: None,
            file: "j.xml".into(),
            reused_from: None,
            flaky_from: None,
            output: Some("x".repeat(4096)),
        };
        let mut rows: Vec<DeputedRow> = (0..300).map(row).collect();
        let unkept = bound_deputed_output(&mut rows);
        let kept: usize = rows.iter().filter_map(|r| r.output.as_ref()).map(String::len).sum();
        assert!(kept <= DEPUTED_OUTPUT_BUDGET, "bounded: {kept}");
        assert_eq!(unkept, 300 - (DEPUTED_OUTPUT_BUDGET / 4096) as u64, "the rest counted");
        assert!(rows[0].output.is_some() && rows[299].output.is_none(), "the first keep theirs");
        // A small tail after the budget is passed is still not kept: the first N, in order.
        let mut rows: Vec<DeputedRow> = (0..10).map(row).collect();
        rows[9].output = Some("small".into());
        assert_eq!(bound_deputed_output(&mut rows), 2, "8 fit; the 9th and the small 10th are dropped");
        assert!(rows[9].output.is_none(), "never a later one that happens to fit");
    }
}
