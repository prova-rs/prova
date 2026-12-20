//! The `junit` namespace — the verdict-ingestion seam (docs/design/verifiers.md).
//!
//! JUnit XML is the de facto lingua franca of test results, which is what makes one tolerant
//! parser the highest-leverage integration prova can carry: `junit.load` turns result files into
//! named cases, `junit.verify` (a Lua recipe over it) conducts a deputy and adopts its verdict,
//! and `junit.ingest` files the cases into the run's deputed account for the record.
//!
//! Bundled and native, not a package: XML parsing cannot be written in Lua, and native code is
//! always first-party. The parser consumes only the format's stable core — suite/case names,
//! outcome, message, timing — and tolerates dialect drift (unknown elements and attributes are
//! ignored, nested `<testsuite>` groups are walked).
//!
//! One report that isn't XML is read too: Playwright's JSON report ([`playwright`]). Its JUnit
//! writes a test that passed on retry as a plain pass, so a gate reading JUnit never sees Playwright's
//! flakes; its JSON says `flaky`. A JSON document is read as that report, into the same cases, under the
//! same names its JUnit gives (`includeProjectInTestName`), so a claim bound to JUnit names holds over it.

use std::path::PathBuf;

use mlua::{Lua, Table};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::model::{AccountsRead, DeputedCase, DeputedRegistry};

mod playwright;

/// One parsed case, pre-Lua. `outcome` keeps JUnit's own vocabulary.
struct Case {
    suite: String,
    name: String,
    outcome: &'static str,
    message: Option<String>,
    /// The failure's `type` attribute (nextest's `test timeout` on a case it terminated): what kind of
    /// failure, when the output holds no panic to name it.
    kind: Option<String>,
    /// A failed case's captured text, every fragment in document order: a failure body (pytest)
    /// and nextest's `<system-out>`/`<system-err>`, where its empty `<failure/>` leaves the panic.
    /// Labelled once the case closes; its tail reaches the report ([`OUTPUT_TAIL`]).
    output: String,
    time_ms: Option<u64>,
    file: String,
    /// The run that produced this verdict, when it was carried forward rather than conducted here:
    /// the `prova.reused_from` property `junit.merge` writes (docs/plans/resume.md#phase-1b).
    reused_from: Option<String>,
    /// For a `flaky` case: the run whose failure it passed after — the `prova.flaky_from` property
    /// `junit.merge` writes when a re-run pass replaces a red. `None` for a deputy's own retry.
    flaky_from: Option<String>,
    /// How many tries of this case failed: its `<failure>`/`<error>` and each `<rerunFailure>`/`<rerunError>` nextest
    /// wrote for a retry that failed too. A capacity note covers one try, so a case is the host's only when every
    /// failed try was noted (D's must every-failed-try-was-noted).
    failed_tries: u32,
    /// The first other failed try (`<rerunFailure>`/`<rerunError>`) whose own message says no full disk: a case is the
    /// disk's only when there is none ([`full_disk`]).
    other_try: Option<String>,
    /// Why the case was skipped, when the report says it as a property rather than on `<skipped message>`:
    /// Playwright writes `test.skip(cond, reason)`'s reason as `<property name="skip" value="…">` (a `fixme`
    /// likewise). Becomes the skipped case's message when it closes with none of its own.
    skip_reason: Option<String>,
    /// The case carries prova's own [`CAUSE`] property set to `infra`: a nested prova judged it the environment's,
    /// so its `<error>`, whatever kind it is typed by, reads back as infra when the case closes.
    infra_cause: bool,
    /// What wrote the account ([`crate::DeputedCase::producer`]): the case's own [`PRODUCER`] property, else its root's.
    producer: Option<String>,
}

/// nextest's `type` on an `<error>` for a case it could not execute (its binary gone or unspawnable): the case
/// never ran. With nextest's double-spawn on, the same failure is a `<failure>` of exit code 70, so `shell.run`
/// spawns every argv `cargo nextest run` with `NEXTEST_DOUBLE_SPAWN=0` to keep it typed.
pub const EXECUTION_FAILURE: &str = "execution failure";

/// The `type` prova writes on an `<error>` for a failed case the host's capacity helper said never got its slot
/// ([`capacity_notes`]): the work under test never ran, so it is infra, typed, never read from the case's own words.
pub const CAPACITY_WAIT: &str = "capacity wait";

/// The variable a conduct's capacity helper notes a case on when it never had its slot (anemnez-swarm-testing's
/// `PROVA_INFRA_FILE`): `<exe>\t<test>\t<why>` a line ([`capacity_notes`]).
pub const PROVA_INFRA_FILE: &str = "PROVA_INFRA_FILE";

/// Whether this process has handed a `cargo nextest run` its run-scoped notes ([`fresh_run_notes`]): until it has,
/// [`run_notes`]'s file is another process's (a pid reused), never read.
static RUN_NOTES_HANDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Whether the infra count of the notes last handed was said: once per notes, never per read.
static RUN_NOTES_SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This run's own capacity notes (ergon:E/capacity-notes-run-scoped): what every `cargo nextest run` a run spawns is
/// handed as [`PROVA_INFRA_FILE`], whoever conducts it (prova.cargo's own, or a repo's hand-rolled `shell.run`), so a
/// row that never had the host's slot reads as infra through `junit.load` too, never only through `junit.capacity`.
fn run_notes() -> PathBuf {
    crate::scratch::owned_root("run").join("capacity-notes.tsv")
}

/// The run-scoped notes file, emptied for a `cargo nextest run` about to spawn: what `shell.run` hands it (a caller's
/// own `env` overlay still wins, as prova.cargo's per-conduct file does). Emptied at each spawn, so the file only ever
/// holds the latest conduct's notes: a lost note reads red, and a stale one never reads as infra (fail-safe).
pub(crate) fn fresh_run_notes() -> PathBuf {
    let path = run_notes();
    // Its directory is the run's own, which a run that needed no scratch yet hasn't made. Not made is a note with
    // nowhere to go: the row reads red, never infra.
    let _ = crate::scratch::run_root();
    let _ = std::fs::remove_file(&path);
    RUN_NOTES_HANDED.store(true, std::sync::atomic::Ordering::SeqCst);
    RUN_NOTES_SAID.store(false, std::sync::atomic::Ordering::SeqCst);
    path
}

/// Apply this run's capacity notes ([`run_notes`]) to `cases` as `junit.load` reads them, once a conduct was handed
/// them. Returns how many cases it read as infra, said on stderr as prova.cargo says its own.
fn apply_run_notes(cases: &mut [Case]) -> usize {
    if !RUN_NOTES_HANDED.load(std::sync::atomic::Ordering::SeqCst) {
        return 0;
    }
    let path = run_notes();
    let Ok(notes) = std::fs::read_to_string(&path) else { return 0 };
    let read = capacity_notes(cases, &notes);
    // Said once per notes handed: every junit.load of the account reads the same notes (11 times in one fabric gate's
    // log).
    if read > 0 && !RUN_NOTES_SAID.swap(true, std::sync::atomic::Ordering::SeqCst) {
        crate::errln!("prova: {read} case(s) never had the host's capacity slot, read as infra ({})", path.display());
    }
    read
}

/// The testcase property that marks a verdict carried forward by `junit.merge`.
const REUSED_FROM: &str = "prova.reused_from";
/// The testcase property that names the run a `flaky` case failed in, written by `junit.merge`.
const FLAKY_FROM: &str = "prova.flaky_from";
/// The testcase property naming what wrote a case's account, written by `junit.merge` so a merged account (whose
/// root is prova's own) still says it case by case.
const PRODUCER: &str = "prova.producer";
/// The root `<testsuites name>` nextest writes: read exactly, never guessed from a suite's name.
const NEXTEST_ROOT: &str = "nextest-run";
/// The testcase property prova writes beside a failure `prova.infra` raised (value [`INFRA`]), so its own reader
/// maps that `<error>` back to infra whatever kind types it (`registry-refused`). Public: the run report writes it.
pub const CAUSE: &str = "prova.cause";
/// [`CAUSE`]'s value for a failure that was the environment's.
pub const INFRA: &str = "infra";
/// The testcase properties that say why a case was skipped (Playwright's `skip` and `fixme` annotations).
const SKIP_REASONS: &[&str] = &["skip", "fixme"];

/// The longest label [`body_label`] keeps: a message names the failure, it is not the report.
const LABEL_MAX: usize = 400;

/// The most of a panic's message its label keeps: every line of it up to [`PANIC_LINES`], within [`PANIC_MAX`]
/// characters. An `assert_eq!` says what it compared on the lines after its first (`left:`, `right:`), and a test's own
/// message may carry the answer it read, so one line lost the one fact a triage needed
/// (ergon:E/prova-deputed-panic-message: artichoke f3f67515494e, agora read_plane 12-01).
const PANIC_LINES: usize = 16;
/// See [`PANIC_LINES`]: bounded, since a record crosses hosts inside one swarm value ([`OUTPUT_MAX_BYTES`]).
const PANIC_MAX: usize = 1600;

/// How many of a failed case's last output lines reach the report. A label names the failure;
/// the tail is the evidence, so a red read off CI says why without the junit file at hand.
const OUTPUT_TAIL: usize = 40;

/// The most of a failed case's output tail the run record keeps: a record crosses hosts inside one
/// swarm value (Herald's worker report), so a case's evidence is bounded where it is kept (E m/21943).
pub const OUTPUT_MAX_BYTES: usize = 4096;

/// `text`'s last [`OUTPUT_MAX_BYTES`], cut forward to a character's edge and said so when cut: the
/// end of the output is where the failure is.
fn bounded_tail(text: &str) -> String {
    if text.len() <= OUTPUT_MAX_BYTES {
        return text.to_string();
    }
    let mut start = text.len() - OUTPUT_MAX_BYTES;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("(the first {start} bytes cut) {}", &text[start..])
}

/// The last [`OUTPUT_TAIL`] lines of `text`.
fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(OUTPUT_TAIL)..].join("\n")
}

/// The label of a failure body that carries no `message` attribute. A Rust panic wins wherever it
/// sits: nextest's body is the test's whole captured output, whose first line is always `running 1
/// test`, so the first line would name nothing. The panic's location and the line after it (the
/// assertion's own message) are the label. Anything else keeps the first non-empty line (pytest's
/// `AssertionError: …`). Capped at [`LABEL_MAX`] characters.
///
/// With `place` (a bare header's [`panic_place`]), the panic AT that place wins when the output holds
/// it: a spawned thread's panic may come first, and the header names the test's own (D m/12079).
fn body_label(text: &str, place: Option<&str>) -> Option<String> {
    panic_label(text, place)
        .or_else(|| text.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| capped(l.to_string())))
}

/// A Rust panic's label in `text` ([`body_label`]'s first choice), or `None` when it holds no panic.
fn panic_label(text: &str, place: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at_place = place.and_then(|place| {
        lines.iter().position(|l| l.split_once("panicked at").is_some_and(|(_, p)| unended(p) == place))
    });
    let label = match at_place.or_else(|| lines.iter().position(|l| l.contains("panicked at"))) {
        Some(at) => {
            let place = lines[at].split_once("panicked at").map_or(lines[at], |(_, p)| p).trim();
            match panic_message(&lines[at + 1..]).as_slice() {
                [] => format!("panicked at {place}"),
                said => format!("panicked at {place} {}", said.join("\n")),
            }
        }
        None => return None,
    };
    Some(capped_at(label, PANIC_MAX))
}

/// A panic's message: the lines after its header, from the first that says anything to the first empty one, the
/// runtime's own note (`note: run with RUST_BACKTRACE`, `stack backtrace:`), the harness's own opening (`running 1 test`, the output nextest writes after the panic) or the
/// next panic, at most [`PANIC_LINES`].
fn panic_message<'a>(after: &[&'a str]) -> Vec<&'a str> {
    let ends = |l: &&str| {
        l.is_empty()
            || l.starts_with("note: run with `RUST_BACKTRACE")
            || l.starts_with("stack backtrace:")
            || says_nothing(l)
            || l.contains("panicked at")
    };
    after.iter().copied().skip_while(|l| l.is_empty()).take_while(|l| !ends(l)).take(PANIC_LINES).collect()
}

/// `label`, cut at [`LABEL_MAX`] characters.
fn capped(label: String) -> String {
    capped_at(label, LABEL_MAX)
}

/// `label`, cut at `max` characters, with an ellipsis when cut.
fn capped_at(label: String, max: usize) -> String {
    match label.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &label[..cut]),
        None => label,
    }
}

/// Whether a case's output names nothing of its failure: empty, or opening with only nextest's
/// `running N test(s)` header, so its first line would be the label. A pytest body (`AssertionError: …`)
/// names its failure and keeps its own first line.
fn says_nothing(output: &str) -> bool {
    output.lines().map(str::trim).find(|l| !l.is_empty()).is_none_or(|first| {
        first
            .strip_prefix("running ")
            .and_then(|r| r.split_once(' '))
            .is_some_and(|(n, rest)| n.bytes().all(|b| b.is_ascii_digit()) && matches!(rest, "test" | "tests"))
    })
}

/// What a terminated case was last waiting on, as its own output says it: the last line a wait wrote as
/// `awaiting: <what>`, else the last line it printed at all. The harness's own framing says nothing of the
/// case: `running 1 test`, and `test <name> has been running for over 60 seconds`.
fn last_said(output: &str) -> Option<String> {
    let framing = |l: &str| says_nothing(l) || (l.starts_with("test ") && l.contains(" has been running for over "));
    let lines = || output.lines().map(str::trim).filter(|l| !framing(l));
    if let Some(wait) = lines().rfind(|l| l.starts_with("awaiting: ")) {
        return Some(format!("it was {wait}"));
    }
    lines().next_back().map(|last| format!("it last printed: {last}"))
}

/// The label of a case whose failure has a `type` and no panic to name it: nextest's `test timeout` on a
/// case it terminated says so with how long it ran, never the output's first line (`running 1 test`,
/// substrate bridge_child_path_scope 2026-11-15, B m/13259: a 180 s hang read as a nameless failure).
fn kind_label(kind: &str, time_ms: Option<u64>) -> String {
    match time_ms {
        Some(ms) if kind.contains("timeout") => {
            format!("{kind}: terminated after {:.1} s, with no panic (a wait that never ended)", ms as f64 / 1000.0)
        }
        Some(ms) => format!("{kind} after {:.1} s", ms as f64 / 1000.0),
        None => kind.to_owned(),
    }
}

/// A `message` that is only a panic's header (`thread 't' panicked at a.rs:1:1`) says where, never
/// what: nextest takes the panic's first line, and since Rust 1.73 the panic's words are on the next.
/// Such a message is read again from the output, which has them ([`body_label`]).
fn is_bare_panic_header(message: &str) -> bool {
    panic_place(message).is_some()
}

/// Where a bare panic header says it panicked, `file:line:col`, or `None` when `message` says more than that. The
/// panic's own line ends it with a colon, and nextest 0.9.137's attribute leaves the colon off, so either is read. The
/// words before Rust 1.73 stood ahead of the place, quoted (`panicked at 'words', a.rs:1:1`): no bare header.
fn panic_place(message: &str) -> Option<&str> {
    let line = message.trim();
    let place = unended(line.split_once("panicked at")?.1);
    let mut parts = place.rsplitn(3, ':');
    let number = |n: Option<&str>| n.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let placed = number(parts.next()) && number(parts.next());
    let file = parts.next()?;
    (placed && !line.contains('\n') && !file.is_empty() && !file.starts_with('\'') && !file.contains(": "))
        .then_some(place)
}

/// A panic's place without the colon its own line ends with.
fn unended(place: &str) -> &str {
    let place = place.trim();
    place.strip_suffix(':').unwrap_or(place)
}

/// Apply one child element of an open `<testcase>` to it — the outcome vocabulary.
///
/// `failure`/`error`/`skipped` set the outcome outright. nextest's (and surefire's) retry elements
/// are the flake signal: `<flakyFailure>`/`<flakyError>` on a case with no `<failure>` means it failed
/// and then passed on a retry, which is FLAKY — never `passed` (a flake read as a pass is the silent
/// green this vocabulary exists to refuse). The FIRST flaky message is kept: it is the failure to
/// explain. `<rerunFailure>`/`<rerunError>` accompany a `<failure>` that stayed failed, so they change
/// nothing. A `<failure>` always wins over a flaky child, in either order.
fn apply_child(case: &mut Case, tag: &[u8], message: Option<String>, kind: Option<String>) {
    if matches!(tag, b"failure" | b"error" | b"rerunFailure" | b"rerunError") {
        case.failed_tries += 1;
    }
    if tag.starts_with(b"rerun") && case.other_try.is_none() && !message.as_deref().is_some_and(crate::disk_full::is) {
        case.other_try = Some(message.clone().unwrap_or_else(|| "another try of it failed, saying nothing".to_owned()));
    }
    match tag {
        b"failure" | b"error" | b"skipped" => {
            case.outcome = match tag {
                b"failure" => "failed",
                // A case whose binary could not be executed never ran: the environment's, by the deputy's own
                // type (nextest's `execution failure`), never read from text. It is neither red nor green, so it
                // never pairs with a later pass into a flake (ergon:E/prova-infra-never-a-flake).
                b"error" if matches!(kind.as_deref(), Some(EXECUTION_FAILURE | CAPACITY_WAIT)) => "infra",
                b"error" => "error",
                _ => "skipped",
            };
            case.message = message;
            case.kind = kind;
        }
        b"flakyFailure" | b"flakyError" if case.outcome == "passed" => {
            case.outcome = "flaky";
            case.message = message;
        }
        _ => {}
    }
}

/// An attribute's value, entities unescaped.
fn attr(e: &quick_xml::events::BytesStart, name: &str) -> Option<String> {
    e.attributes().flatten().find_map(|a| {
        (a.key.as_ref() == name.as_bytes()).then(|| {
            // Unescape entities — `&amp;` in a message must reach the report as `&`.
            a.unescape_value()
                .map(|v| v.into_owned())
                .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).into_owned())
        })
    })
}

/// An element inside an open case, opened (`<failure>…`) or closed (`<property …/>`) alike: a property
/// ([`apply_property`]) or an outcome child ([`apply_child`]).
fn apply_element(case: &mut Case, e: &quick_xml::events::BytesStart) {
    match e.name().as_ref() {
        b"property" => apply_property(case, attr(e, "name").as_deref(), attr(e, "value")),
        tag => apply_child(case, tag, attr(e, "message"), attr(e, "type")),
    }
}

/// A case's own `<property>` (a suite-level `<properties>` block has no open case). A writer may close it
/// (`<property …/>`) or not (`<property …></property>`); both events come here.
fn apply_property(case: &mut Case, name: Option<&str>, value: Option<String>) {
    match name {
        Some(REUSED_FROM) => case.reused_from = value,
        Some(FLAKY_FROM) => case.flaky_from = value,
        Some(PRODUCER) => case.producer = value,
        Some(CAUSE) => case.infra_cause = value.as_deref() == Some(INFRA),
        Some(name) if SKIP_REASONS.contains(&name) && case.skip_reason.is_none() => {
            case.skip_reason = value.filter(|v| !v.trim().is_empty());
        }
        _ => {}
    }
}

/// A case as its `</testcase>` closes it: an `<error>` prova marked as the environment's is infra ([`CAUSE`]), a skip with no message of its own takes its skip property's
/// reason, and a failure is labelled ([`label`]).
fn close(case: &mut Case) {
    if case.outcome == "error" && case.infra_cause {
        case.outcome = "infra";
    }
    if case.outcome == "skipped" && case.message.is_none() {
        case.message = case.skip_reason.take();
    }
    label(case);
    full_disk(case);
}

/// A failed case whose own message says a disk was full is the host's, kind
/// [`crate::ledger::INFRA_DISK_FULL`], the room said on its first line. Its captured output never decides: a
/// failure beside the words is evidence. One that failed more than once is the disk's only when every try was: else
/// it stays red, and says the try that makes it so, never the disk.
fn full_disk(case: &mut Case) {
    if !matches!(case.outcome, "failed" | "error") {
        return;
    }
    let Some(line) = case.message.as_deref().and_then(crate::disk_full::line) else { return };
    if let Some(other) = case.other_try.take() {
        case.message = Some(capped(other));
        return;
    }
    case.outcome = "infra";
    case.kind = Some(crate::ledger::INFRA_DISK_FULL.to_owned());
    case.message = Some(capped(match case.message.take() {
        Some(own) if !line.contains(own.trim()) => format!("{line}\n{own}"),
        _ => line,
    }));
}

/// Label a failed case once it closes: a bare panic header, or no message, is read again from the
/// output (a panic wins); a failure of a named kind whose output names nothing is named by its kind.
fn label(case: &mut Case) {
    if case.message.as_deref().is_none_or(is_bare_panic_header) {
        let place = case.message.as_deref().and_then(panic_place).map(str::to_owned);
        let kind = case.kind.as_deref().filter(|k| !k.is_empty());
        case.message = match (panic_label(&case.output, place.as_deref()), kind) {
            (Some(panic), _) => Some(panic),
            // A failure of a named kind with no panic (a terminated case) is named by its kind, never
            // by the output's first line.
            // A terminated case is a timeout whatever it printed first (D m/13309): its kind leads, and the
            // last thing its output says follows, since a wait that never ended is named where it stopped.
            (None, Some(kind)) if case.message.is_none() && kind.contains("timeout") => {
                let label = kind_label(kind, case.time_ms);
                Some(match last_said(&case.output) {
                    Some(last) => capped(format!("{label}; {last}")),
                    None => label,
                })
            }
            (None, Some(kind)) if case.message.is_none() && says_nothing(&case.output) => {
                Some(kind_label(kind, case.time_ms))
            }
            _ => body_label(&case.output, place.as_deref()).or(case.message.take()),
        };
    }
}

/// Parse one JUnit XML document, appending its cases. Tolerant by design: elements the stable
/// core doesn't include are skipped, a `<testcase>` with no failure/error/skipped child passed.
/// A document that is a JSON object is Playwright's JSON report instead ([`playwright::parse`]).
fn parse_document(xml: &str, file: &str, cases: &mut Vec<Case>) -> Result<(), String> {
    if xml.trim_start().starts_with('{') {
        return playwright::parse(xml, file, cases);
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    // The suite name in scope, from enclosing <testsuite name="..."> elements (they nest).
    let mut suite_stack: Vec<String> = Vec::new();
    // The case currently open, when <testcase> was not self-closing.
    let mut open: Option<Case> = None;
    // What wrote the account, from its root `<testsuites name>`: a case's own property comes later and wins.
    let mut root: Option<String> = None;

    let start_case = |e: &quick_xml::events::BytesStart, suite_stack: &[String], root: &Option<String>| -> Case {
        // `classname` is the case's own suite when present (the common dialect); the enclosing
        // <testsuite name> is the fallback.
        let suite = attr(e, "classname").or_else(|| suite_stack.last().cloned()).unwrap_or_default();
        let time_ms = attr(e, "time").and_then(|t| t.parse::<f64>().ok()).map(|secs| (secs * 1000.0) as u64);
        Case {
            suite,
            name: attr(e, "name").unwrap_or_default(),
            outcome: "passed",
            message: None,
            kind: None,
            output: String::new(),
            time_ms,
            file: file.to_string(),
            reused_from: None,
            flaky_from: None,
            failed_tries: 0,
            other_try: None,
            skip_reason: None,
            infra_cause: false,
            producer: root.clone(),
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"testsuites" => root = producer_of(&e),
                b"testsuite" => suite_stack.push(attr(&e, "name").unwrap_or_default()),
                b"testcase" => open = Some(start_case(&e, &suite_stack, &root)),
                _ => {
                    if let Some(case) = open.as_mut() {
                        apply_element(case, &e);
                    }
                }
            },
            Ok(Event::Empty(e)) => match e.name().as_ref() {
                b"testcase" => cases.push(start_case(&e, &suite_stack, &root)),
                _ => {
                    if let Some(case) = open.as_mut() {
                        apply_element(case, &e);
                    }
                }
            },
            Ok(Event::Text(t)) => {
                // A failure/error body carries its text as content (the pytest dialect), and
                // nextest's captured output follows its empty `<failure/>`. Every fragment is
                // kept and labelled at the case's end: labelling the first fragment alone lost
                // the assertion message after a panic line (row 28's sibling, 2026-11-02).
                if let Some(case) = open.as_mut() {
                    if case.outcome != "passed" {
                        if !case.output.is_empty() {
                            case.output.push('\n');
                        }
                        case.output.push_str(&t.unescape().unwrap_or_default());
                    }
                }
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"testsuite" => {
                    suite_stack.pop();
                }
                b"testcase" => {
                    if let Some(mut case) = open.take() {
                        close(&mut case);
                        cases.push(case);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("{file}: malformed XML: {e}")),
            Ok(_) => {}
        }
    }
    Ok(())
}

/// The producer a root `<testsuites>` names: nextest's own name, exactly, or none.
fn producer_of(e: &quick_xml::events::BytesStart) -> Option<String> {
    (attr(e, "name").as_deref() == Some(NEXTEST_ROOT)).then(|| crate::ledger::NEXTEST.to_string())
}

/// Build the report table `junit.load` returns: counts, files (path + mtime), and cases.
fn report_table(lua: &Lua, files: &[PathBuf], cases: &[Case]) -> mlua::Result<Table> {
    let report = lua.create_table()?;
    let count = |o: &str| cases.iter().filter(|c| c.outcome == o).count();
    report.set("total", cases.len())?;
    report.set("passed", count("passed"))?;
    report.set("failed", count("failed"))?;
    report.set("errors", count("error"))?;
    report.set("infra", count("infra"))?;
    report.set("skipped", count("skipped"))?;
    report.set("flaky", count("flaky"))?;

    report.set("files", super::ingest::files_table(lua, files)?)?;

    let cases_t = lua.create_table()?;
    for (i, c) in cases.iter().enumerate() {
        let row = lua.create_table()?;
        row.set("suite", c.suite.as_str())?;
        row.set("name", c.name.as_str())?;
        row.set("outcome", c.outcome)?;
        if let Some(k) = c.kind.as_deref().filter(|k| !k.is_empty()) {
            row.set("kind", k)?;
        }
        if let Some(m) = &c.message {
            row.set("message", m.as_str())?;
        }
        if let Some(t) = c.time_ms {
            row.set("time_ms", t)?;
        }
        if !c.output.trim().is_empty() {
            row.set("output", tail(&c.output))?;
        }
        row.set("file", c.file.as_str())?;
        if let Some(from) = &c.reused_from {
            row.set("reused_from", from.as_str())?;
        }
        if let Some(from) = &c.flaky_from {
            row.set("flaky_from", from.as_str())?;
        }
        if let Some(producer) = &c.producer {
            row.set("producer", producer.as_str())?;
        }
        cases_t.set(i + 1, row)?;
    }
    report.set("cases", cases_t)?;
    Ok(report)
}

/// The `junit.verify` facet — Lua over the primitives, exactly the shape verifier packages
/// follow. Kept as a recipe so the contract is readable at `prova learn`-level: run the deputy
/// tolerantly (its exit code is not the verdict — its results are), enforce freshness in run
/// mode, ingest, refuse vacuity, and fail with the deputed cases' own names.
const VERIFY_RECIPE: &str = r##"
-- The kind a leaf fails by when its only bad cases are the environment's: `disk-full` when each of them met a full
-- disk, else `never-ran`, each case's own line saying which.
local function infra_kind(full, all)
  return full == all and "disk-full" or "never-ran"
end

function junit.verify(t, opts)
  opts = opts or {}
  if not opts.results then
    error("junit.verify: results = <path or glob> is required — where the deputy writes its XML")
  end
  local started = os.time()
  if opts.run then
    -- Tolerant on purpose: mvn/gradle/pytest exit non-zero on a failing test, and the structured
    -- report is what we are here for. The verdict is judged from the cases, loudly, below.
    shell.run(opts.run, { cwd = opts.cwd, merge_stderr = true })
  end
  local report = junit.load(opts.results, { cwd = opts.cwd })
  if opts.run then
    if #report.files == 0 then
      error("junit.verify: the run produced no result files at " .. opts.results)
    end
    for _, f in ipairs(report.files) do
      if f.mtime + 1 < started then
        error("junit.verify: " .. f.path .. " predates the run command — a stale artifact is not this run's evidence")
      end
    end
  end
  junit.ingest(report)
  t:expect(report.total, "junit.verify: zero cases parsed from " .. tostring(opts.results)
    .. " — wrong glob, or the deputy ran nothing"):gt(0)
  local red, flaky, infra, full = {}, {}, {}, 0
  for _, c in ipairs(report.cases) do
    if c.outcome == "infra" then
      if c.kind == "disk-full" then full = full + 1 end
      infra[#infra + 1] = c.suite .. "#" .. c.name .. " — " .. (c.message or "its binary could not be executed")
    elseif c.outcome == "failed" or c.outcome == "error" then
      red[#red + 1] = c.suite .. "#" .. c.name .. " — " .. (c.message or c.outcome)
      if c.output then
        t:log("junit.verify: " .. c.suite .. "#" .. c.name .. ", the tail of its output:\n" .. c.output)
      end
    elseif c.outcome == "flaky" then
      flaky[#flaky + 1] = c.suite .. "#" .. c.name .. " — " .. (c.message or "failed, then passed")
    end
  end
  -- A flaky case is named, never counted red and never counted green: the run's account marks it
  -- FLAKY (and the run is not green), so the proof that adopted it is not where it fails.
  if #flaky > 0 then
    t:log("junit.verify: " .. #flaky .. " FLAKY deputed case(s):\n      " .. table.concat(flaky, "\n      "))
  end
  report.flaky_cases = flaky
  -- A case that never ran is the environment's: with no red beside it, the leaf fails as infra (by type), so a
  -- gate holds the run rather than bouncing it, and it never enters the flake ledger. A red beside it stands as red,
  -- with the infra said: what ran and failed is evidence, what never ran is not.
  if #infra > 0 then
    local said = #infra .. (full == #infra and " deputed case(s) met a full disk:\n  "
      or " deputed case(s) never ran (the deputy could not execute them, or the host never gave them"
        .. " their capacity slot) or met a full disk:\n  ")
      .. table.concat(infra, "\n  ", 1, math.min(#infra, 20)) .. (#infra > 20 and ("\n  and " .. (#infra - 20) .. " more") or "")
    if #red == 0 then
      prova.infra("junit.verify: " .. said, { kind = infra_kind(full, #infra) })
    end
    t:log("junit.verify: " .. said)
  end
  -- The count's "expected 0, got N" goes on a line of its own: after the last label it read as that
  -- panic's message (substrate 9ce6f90f, E 2026-11-14).
  t:expect(#red, "deputed failures:\n  " .. table.concat(red, "\n  ") .. "\nthe count of deputed failures"):equals(0)
  return report
end

-- A claim discharged by named cases in a deputy's account (D's ruling on ergon:E/infra-reaches-claim-rows; it was
-- hand-rolled as each repo's spoken_for). `results` is a path or glob, or a report junit.load returned; `cases` names
-- each case module-qualified, whole or by its trailing path (`mod::test`): a bare `test` would match any module's.
-- A named case that passed discharges it, and so does one that flaked (passed on a retry), said in the claim's log. One that never had
-- its capacity slot is infra by its own outcome, so with no red beside it the claim fails as infra and a gate holds it.
-- Any other outcome, or a case missing from the account, is red with the case named: a renamed test never orphans its
-- claim silently.
function junit.claim(t, results, cases, opts)
  opts = opts or {}
  if type(cases) ~= "table" or #cases == 0 then
    error("junit.claim: cases = { \"mod::test\", ... } is required: the unit tests that discharge the claim")
  end
  local report = type(results) == "table" and results or junit.load(results, { cwd = opts.cwd })
  local seen, red, infra, flaky, full = {}, {}, {}, {}, 0
  for _, c in ipairs(report.cases) do
    for _, wanted in ipairs(cases) do
      if c.name == wanted or c.name:sub(-#wanted - 2) == "::" .. wanted then
        seen[wanted] = true
        if c.outcome == "infra" then
          if c.kind == "disk-full" then full = full + 1 end
          infra[#infra + 1] = c.name .. " — " .. (c.message or "it never ran")
        elseif c.outcome == "flaky" then
          -- It passed, on a retry: it discharges the claim, said here, while the run's own account marks it FLAKY
          -- and the gate's flaky verdict tells its owner (D's should flaky-says-what-it-proves).
          flaky[#flaky + 1] = c.name .. " — " .. (c.message or "failed, then passed")
        elseif c.outcome ~= "passed" then
          red[#red + 1] = c.name .. " — " .. c.outcome .. (c.message and (": " .. c.message) or "")
        end
      end
    end
  end
  for _, wanted in ipairs(cases) do
    if not seen[wanted] then
      red[#red + 1] = wanted .. " is missing from the account"
    end
  end
  if #flaky > 0 then
    t:log("junit.claim: " .. #flaky .. " case(s) discharge it FLAKY, passing on a retry:\n  " .. table.concat(flaky, "\n  "))
  end
  if #infra > 0 then
    local said = #infra .. " case(s) discharging this claim " .. (full == #infra and "met a full disk" or "never ran")
      .. ":\n  " .. table.concat(infra, "\n  ")
    if #red == 0 then
      prova.infra("junit.claim: " .. said, { kind = infra_kind(full, #infra) })
    end
    t:log("junit.claim: " .. said)
  end
  t:expect(#red, "the claim's cases:\n  " .. table.concat(red, "\n  ") .. "\nthe count not passed"):equals(0)
  return report
end

-- Where a crate's tests live, read for `// claim:` markers: its src and its integration tests, never a target dir.
local CLAIM_SOURCES = { "src/**/*.rs", "tests/**/*.rs", "crates/**/src/**/*.rs", "crates/**/tests/**/*.rs" }

-- The package a source file is built in: the nearest Cargo.toml above it, up to `root`, that names a [package].
local function package_of(root, file, known)
  local dir = file:match("^(.*)/[^/]*$")
  while dir and #dir >= #root do
    if known[dir] == nil then
      local toml = fs.exists(dir .. "/Cargo.toml") and fs.read(dir .. "/Cargo.toml") or ""
      known[dir] = toml:match("%[package%][^%[]-\n%s*name%s*=%s*\"([^\"]+)\"") or false
    end
    if known[dir] then
      return known[dir], dir
    end
    dir = dir:match("^(.*)/[^/]*$")
  end
  return nil
end

-- Every `// claim: <anchor>` (or `// claim: <doc>#<anchor>`) under `root`, each bound to the fn the next item names:
-- `{ key, doc, anchor, at, package, suite, fn }`, `fn` nil where no fn follows. A marker sits among the test's
-- attributes and comments; a blank line or any other line ends its reach.
function junit.marked(root, opts)
  opts = opts or {}
  local seen, out, known = {}, {}, {}
  for _, pattern in ipairs(opts.sources or CLAIM_SOURCES) do
    for _, file in ipairs(fs.glob(root, pattern)) do
      if not seen[file] and not file:find("/target/", #root, true) then
        seen[file] = true
        local rel = file:sub(#root + 2)
        local pending, n = {}, 0
        for line in (fs.read(file) .. "\n"):gmatch("([^\n]*)\n") do
          n = n + 1
          local said = line:match("^%s*//%s*claim:%s*(%S+)%s*$")
          local fn = line:match("^[%w_%s()]-%f[%w_]fn%s+([%w_]+)")
          if said then
            pending[#pending + 1] = { said = said, at = rel .. ":" .. n }
          elseif fn or not (line:match("^%s*#") or line:match("^%s*//")) then
            for _, m in ipairs(pending) do
              local doc, anchor = m.said:match("^(.-)#(.+)$")
              doc, anchor = doc or opts.doc, anchor or m.said
              local package, dir = package_of(root, file, known)
              local suite = package
              local integration = package and file:sub(#dir + 2):match("^tests/([%w_%-]+)")
              if integration then
                suite = package .. "::" .. integration:gsub("%.rs$", "")
              end
              out[#out + 1] = { key = (doc or "") .. "#" .. anchor, doc = doc, anchor = anchor, at = m.at,
                package = package, suite = suite, fn = fn }
            end
            pending = {}
          end
        end
        for _, m in ipairs(pending) do
          out[#out + 1] = { key = "#" .. m.said, anchor = m.said, at = m.at }
        end
      end
    end
  end
  table.sort(out, function(a, b) return a.key < b.key or (a.key == b.key and a.at < b.at) end)
  return out
end

-- One claim per anchor the crate sources mark (`// claim: <anchor>` above a #[test], or `<doc>#<anchor>`), each
-- discharged by its marked cases in `deputy`'s account through junit.claim: the binding sits beside its test, so a
-- change adds or drops one with the test and never edits a shared list. A marker's fn is found in its own package's
-- suites (an integration test's by its file); a fn found twice there, a marker with no fn after it, or one naming no
-- doc where `opts.doc` gives none is red, by its file and line. `opts.requires` goes to each claim's test.
function junit.claims(deputy, opts)
  opts = opts or {}
  local root = opts.root or prova.root
  local by, order = {}, {}
  for _, m in ipairs(junit.marked(root, opts)) do
    if not by[m.key] then
      by[m.key] = {}
      order[#order + 1] = m.key
    end
    table.insert(by[m.key], m)
  end
  for _, key in ipairs(order) do
    local marks = by[key]
    local first = marks[1]
    prova.test("claim " .. first.anchor .. " — spoken for by its unit tests", {
      requires = opts.requires,
      covers = first.doc and (first.doc .. "#" .. first.anchor) or nil,
    }, function(t)
      local bad = {}
      for _, m in ipairs(marks) do
        if not m.fn then
          bad[#bad + 1] = m.at .. ": the marker binds no fn: put it among the test's attributes, with no blank line"
        elseif not m.doc then
          bad[#bad + 1] = m.at .. ": no doc for " .. m.anchor .. ": write `// claim: <doc>#" .. m.anchor
            .. "`, or give junit.claims a doc"
        end
      end
      t:expect(#bad, "claim markers:\n  " .. table.concat(bad, "\n  ") .. "\nthe count of unbound markers"):equals(0)
      local report = type(deputy) == "string" and junit.load(deputy) or t:use(deputy)
      if type(report) == "string" then
        report = junit.load(report)
      end
      local cases = {}
      for _, m in ipairs(marks) do
        local found = {}
        for _, c in ipairs(report.cases) do
          local suite = c.suite or ""
          local ours = suite == m.suite or (m.suite == m.package and suite:sub(1, #m.package + 6) == m.package .. "::bin/")
          if ours and (c.name == m.fn or c.name:sub(-#m.fn - 2) == "::" .. m.fn) then
            found[#found + 1] = c.name
          end
        end
        if #found > 1 then
          t:expect(#found, m.at .. ": " .. m.fn .. " is " .. table.concat(found, " and ") .. " in " .. tostring(m.suite)
            .. ": rename one, so the marker names one case"):equals(1)
        end
        -- Absent from the account: a name no case has, so junit.claim says it missing, never a near match.
        cases[#cases + 1] = found[1] or (tostring(m.suite) .. " " .. m.fn .. " (" .. m.at .. ")")
      end
      return junit.claim(t, report, cases)
    end)
  end
  return #order
end
"##;

/// Note that the account at `pattern` held `cases`: the most any load of it found this run.
fn note_read(accounts: &Option<AccountsRead>, pattern: &str, cwd: Option<&str>, cases: usize) {
    let Some(accounts) = accounts else { return };
    let at = std::path::Path::new(cwd.unwrap_or_default()).join(pattern).to_string_lossy().into_owned();
    let mut held = accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let most = held.entry(at).or_default();
    *most = cases.max(*most);
}

pub(crate) fn make(lua: &Lua, deputed: Option<DeputedRegistry>, accounts: Option<AccountsRead>) -> mlua::Result<Table> {
    let junit = lua.create_table()?;

    junit.set(
        "load",
        lua.create_function(move |lua, (pattern, opts): (String, Option<Table>)| {
            let cwd: Option<String> = match &opts {
                Some(o) => o.get("cwd")?,
                None => None,
            };
            let files = super::ingest::resolve_files(&pattern, cwd.as_deref(), "junit.load")
                .map_err(mlua::Error::RuntimeError)?;
            let mut cases = Vec::new();
            for f in &files {
                let xml = std::fs::read_to_string(f)
                    .map_err(|e| mlua::Error::RuntimeError(format!("junit.load: cannot read {}: {e}", f.display())))?;
                parse_document(&xml, &f.to_string_lossy(), &mut cases).map_err(mlua::Error::RuntimeError)?;
            }
            apply_run_notes(&mut cases);
            note_read(&accounts, &pattern, cwd.as_deref(), cases.len());
            report_table(lua, &files, &cases)
        })?,
    )?;

    // ingest(report) — file the report's cases into the run's deputed account. What `verify`
    // calls after loading; a no-op when no registry is attached (an `eval`, a bare embedder), so
    // querying with `junit.load` never pollutes anything.
    junit.set(
        "ingest",
        lua.create_function(move |_, report: Table| {
            let Some(registry) = deputed.as_ref() else {
                return Ok(0usize);
            };
            let cases: Table = report.get("cases")?;
            let mut rows = Vec::new();
            for entry in cases.sequence_values::<Table>() {
                let c = entry?;
                rows.push(DeputedCase {
                    verifier: "junit".to_string(),
                    suite: c.get::<Option<String>>("suite")?.unwrap_or_default(),
                    name: c.get::<Option<String>>("name")?.unwrap_or_default(),
                    outcome: c.get::<Option<String>>("outcome")?.unwrap_or_default(),
                    message: c.get("message")?,
                    time_ms: c.get("time_ms")?,
                    file: c.get::<Option<String>>("file")?.unwrap_or_default(),
                    reused_from: c.get("reused_from")?,
                    flaky_from: c.get("flaky_from")?,
                    producer: c.get("producer")?,
                    output: c.get::<Option<String>>("output")?.map(|o| bounded_tail(&o)),
                    node: crate::engine::running_leaf(),
                });
            }
            let n = rows.len();
            // Recover a poisoned lock: the account is a plain Vec, valid at every step.
            registry.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(rows);
            Ok(n)
        })?,
    )?;

    // merge(prior, rerun?, { reused_from, out }) — a deputy's full account after a resumed run
    // re-ran only its failures (docs/plans/resume.md#phase-1b). Every case of `prior` the rerun
    // did not re-run is carried forward and MARKED with the run it came from; a re-run case
    // replaces its prior verdict; the result is written to `out` and its path returned, so readers
    // that parse the artifact see the whole account and can tell carried from conducted.
    junit.set(
        "merge",
        lua.create_function(|_, (prior, rerun, opts): (String, Option<String>, Table)| {
            let reused_from: String = opts.get::<Option<String>>("reused_from")?.ok_or_else(|| {
                mlua::Error::RuntimeError(
                    "junit.merge: reused_from = <the run the prior account came from> is required".into(),
                )
            })?;
            let out: String = opts
                .get::<Option<String>>("out")?
                .ok_or_else(|| mlua::Error::RuntimeError("junit.merge: out = <path to write> is required".into()))?;
            let load = |path: &str| -> mlua::Result<Vec<Case>> {
                let xml = std::fs::read_to_string(path)
                    .map_err(|e| mlua::Error::RuntimeError(format!("junit.merge: cannot read {path}: {e}")))?;
                let mut cases = Vec::new();
                parse_document(&xml, path, &mut cases).map_err(mlua::Error::RuntimeError)?;
                Ok(cases)
            };
            let prior_cases = load(&prior)?;
            let rerun_cases = match &rerun {
                Some(p) => load(p)?,
                None => Vec::new(),
            };
            let xml = merge_accounts(prior_cases, rerun_cases, &reused_from);
            std::fs::write(&out, xml)
                .map_err(|e| mlua::Error::RuntimeError(format!("junit.merge: cannot write {out}: {e}")))?;
            Ok(out)
        })?,
    )?;

    register_union(lua, &junit)?;
    register_select(lua, &junit)?;
    register_capacity(lua, &junit)?;

    Ok(junit)
}

/// `junit.select(path, { suites, out })` — the part of one account whose suites are named: a suite
/// `s` in `suites` takes the suite `s` itself and every `s::…` (nextest names a binary
/// `<package>::<binary>`), so one batched conduct splits into per-module accounts
/// (docs/plans/module-proofs.md#3-cache-the-conduct-never-the-proof). Every case keeps its verdict
/// and origin. Returns the number of cases written, so an empty selection is visible to its caller.
fn register_select(lua: &Lua, junit: &Table) -> mlua::Result<()> {
    junit.set(
        "select",
        lua.create_function(|_, (path, opts): (String, Table)| {
            let suites: Vec<String> = opts.get::<Option<Vec<String>>>("suites")?.ok_or_else(|| {
                mlua::Error::RuntimeError("junit.select: suites = { <suite or package>, … } is required".into())
            })?;
            let out: String = opts
                .get::<Option<String>>("out")?
                .ok_or_else(|| mlua::Error::RuntimeError("junit.select: out = <path to write> is required".into()))?;
            let xml = std::fs::read_to_string(&path)
                .map_err(|e| mlua::Error::RuntimeError(format!("junit.select: cannot read {path}: {e}")))?;
            let mut cases = Vec::new();
            parse_document(&xml, &path, &mut cases).map_err(mlua::Error::RuntimeError)?;
            let named = |suite: &str| {
                suites.iter().any(|s| suite == s || suite.strip_prefix(s.as_str()).is_some_and(|r| r.starts_with("::")))
            };
            let kept: Vec<Case> = cases.into_iter().filter(|c| named(&c.suite)).collect();
            std::fs::write(&out, render_account(&kept))
                .map_err(|e| mlua::Error::RuntimeError(format!("junit.select: cannot write {out}: {e}")))?;
            Ok(kept.len())
        })?,
    )?;
    Ok(())
}

/// `junit.capacity(path, notes, { out })`: the account at `path` with every failed case the capacity notes at `notes`
/// name read as infra, typed [`CAPACITY_WAIT`] and labelled with the note's why ([`capacity_notes`]). Absent notes
/// change nothing. Returns how many cases it read as infra.
fn register_capacity(lua: &Lua, junit: &Table) -> mlua::Result<()> {
    junit.set(
        "capacity",
        lua.create_function(|_, (path, notes, opts): (String, String, Table)| {
            let out: String = opts
                .get::<Option<String>>("out")?
                .ok_or_else(|| mlua::Error::RuntimeError("junit.capacity: out = <path to write> is required".into()))?;
            let said = match std::fs::read_to_string(&notes) {
                Ok(said) => said,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(mlua::Error::RuntimeError(format!("junit.capacity: cannot read {notes}: {e}"))),
            };
            let xml = std::fs::read_to_string(&path)
                .map_err(|e| mlua::Error::RuntimeError(format!("junit.capacity: cannot read {path}: {e}")))?;
            let mut cases = Vec::new();
            parse_document(&xml, &path, &mut cases).map_err(mlua::Error::RuntimeError)?;
            let read = capacity_notes(&mut cases, &said);
            std::fs::write(&out, render_account(&cases))
                .map_err(|e| mlua::Error::RuntimeError(format!("junit.capacity: cannot write {out}: {e}")))?;
            Ok(read)
        })?,
    )
}

/// Whether the test executable `exe` (its file name, `<name>-<16 hex>` as cargo writes it) is the binary nextest calls
/// `suite` (`<package>` for a library's tests, `<package>::<binary>` for an integration test's, and
/// `<package>::<kind>/<name>` for a binary's, an example's or a bench's), `-` and `_` alike.
fn exe_is_suite(exe: &str, suite: &str) -> bool {
    let stem = exe
        .rsplit_once('-')
        .filter(|(_, h)| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or(exe, |(s, _)| s);
    let binary = suite.rsplit_once("::").map_or(suite, |(_, b)| b);
    let binary = binary.rsplit_once('/').map_or(binary, |(_, name)| name);
    stem.replace('-', "_") == binary.replace('-', "_")
}

/// Read each failed case the capacity notes name as infra: typed [`CAPACITY_WAIT`], its message the note's why. A note
/// is `<exe>\t<test>\t<why>`, written to the conduct's `PROVA_INFRA_FILE` by the shared capacity helper alone
/// (anemnez-swarm-testing's real-swarm slot), so no row excuses its own red by its wording
/// (ergon:E/capacity-wait-is-typed-infra); a line of another shape is skipped. A case that passed, was
/// skipped or flaked keeps its verdict: a note says only that one try never had its slot, and what ran is evidence.
/// So a failed case is infra only when its notes cover every failed try (D's must every-failed-try-was-noted): under
/// nextest's retries, one try can wait out its slot while another gets it and fails on a real bug, and that case stays
/// red, its note said beside its own failure. Returns how many cases it read as infra.
fn capacity_notes(cases: &mut [Case], notes: &str) -> usize {
    let noted: Vec<(&str, &str, &str)> = notes
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t');
            Some((f.next()?, f.next()?, f.next().unwrap_or("").trim()))
        })
        .filter(|(exe, test, _)| !exe.is_empty() && !test.is_empty())
        .collect();
    let mut read = 0;
    for c in cases.iter_mut().filter(|c| matches!(c.outcome, "failed" | "error")) {
        let mine: Vec<&str> = noted
            .iter()
            .filter(|(exe, test, _)| *test == c.name && exe_is_suite(exe, &c.suite))
            .map(|(_, _, why)| *why)
            .collect();
        let Some(why) = mine.first().copied() else { continue };
        let tries = usize::try_from(c.failed_tries.max(1)).unwrap_or(usize::MAX);
        if mine.len() < tries {
            // A failed try the helper never noted ran and failed: the case's red stands, the wait said beside it.
            let said = format!("{} of {tries} failed tries never had the host's capacity slot ({why})", mine.len());
            c.message = Some(capped(match c.message.take() {
                Some(own) => format!("{own}\n{said}"),
                None => said,
            }));
            continue;
        }
        c.outcome = "infra";
        c.kind = Some(CAPACITY_WAIT.to_owned());
        let why = if why.is_empty() { "it never had its capacity slot" } else { why };
        c.message = Some(capped(format!("{CAPACITY_WAIT}: {why}")));
        read += 1;
    }
    read
}

/// `junit.union(paths, { out })` — disjoint accounts made one: the slices of one partitioned
/// conduct (`nextest --partition`), whose readers see one account. A case in two of them is
/// REFUSED: slices never overlap, so a duplicate is a broken partition, never a re-run (`merge`).
fn register_union(lua: &Lua, junit: &Table) -> mlua::Result<()> {
    junit.set(
        "union",
        lua.create_function(|_, (paths, opts): (Vec<String>, Table)| {
            let out: String = opts
                .get::<Option<String>>("out")?
                .ok_or_else(|| mlua::Error::RuntimeError("junit.union: out = <path to write> is required".into()))?;
            let mut slices = Vec::new();
            for path in &paths {
                let xml = std::fs::read_to_string(path)
                    .map_err(|e| mlua::Error::RuntimeError(format!("junit.union: cannot read {path}: {e}")))?;
                let mut cases = Vec::new();
                parse_document(&xml, path, &mut cases).map_err(mlua::Error::RuntimeError)?;
                slices.push(cases);
            }
            let xml = union_accounts(slices).map_err(mlua::Error::RuntimeError)?;
            std::fs::write(&out, xml)
                .map_err(|e| mlua::Error::RuntimeError(format!("junit.union: cannot write {out}: {e}")))?;
            Ok(out)
        })?,
    )
}

/// Disjoint accounts made one, in slice order. A (suite, name) in two slices is an error naming
/// both files: a partition's slices never overlap.
fn union_accounts(slices: Vec<Vec<Case>>) -> Result<String, String> {
    let mut seen: std::collections::HashMap<(String, String), String> = std::collections::HashMap::new();
    let mut all = Vec::new();
    for slice in slices {
        for c in slice {
            let key = (c.suite.clone(), c.name.clone());
            if let Some(first) = seen.insert(key, c.file.clone()) {
                return Err(format!(
                    "junit.union: {} {} is in two slices ({first} and {}): a partition's slices never overlap",
                    c.suite, c.name, c.file
                ));
            }
            all.push(c);
        }
    }
    Ok(render_account(&all))
}

/// Merge a prior account with the cases re-run over it. The prior's order is kept; a re-run case
/// replaces its (suite, name) twin; a re-run case the prior never had is appended. Every carried
/// case keeps the origin it already had (a resume of a resume names the run that CONDUCTED it) or
/// takes `reused_from`. Carried failures stay failures: a merge carries verdicts forward, and only
/// passes are evidence — a red that nobody re-ran is still red.
///
/// A re-run PASS over a prior red is not a pass: the same tree failed it and passed it, so the
/// merged case is `flaky`, keeps the prior failure as its message (`<flakyFailure message=…>`), and
/// names the run that failed it (`prova.flaky_from`). A merge that greened it would hide a
/// concurrency defect behind a resume.
fn merge_accounts(prior: Vec<Case>, rerun: Vec<Case>, reused_from: &str) -> String {
    let mut fresh: std::collections::HashMap<(String, String), Case> =
        rerun.into_iter().map(|c| ((c.suite.clone(), c.name.clone()), c)).collect();
    let mut order: Vec<Case> = Vec::new();
    for mut c in prior {
        match fresh.remove(&(c.suite.clone(), c.name.clone())) {
            Some(mut again) => {
                let was_red = matches!(c.outcome, "failed" | "error" | "flaky");
                if was_red && matches!(again.outcome, "passed" | "flaky") {
                    again.outcome = "flaky";
                    again.message = c.message.clone().or(again.message);
                    // The run that FAILED it: an older flake keeps its origin, a carried red names
                    // the run that conducted it, and a red this resume read is the resumed run's.
                    again.flaky_from = c
                        .flaky_from
                        .clone()
                        .or_else(|| c.reused_from.clone())
                        .or_else(|| Some(reused_from.to_string()));
                }
                order.push(again)
            }
            None => {
                c.reused_from.get_or_insert_with(|| reused_from.to_string());
                order.push(c);
            }
        }
    }
    let mut left: Vec<Case> = fresh.into_values().collect();
    left.sort_by(|a, b| (&a.suite, &a.name).cmp(&(&b.suite, &b.name)));
    order.extend(left);
    render_account(&order)
}

/// Render cases as one JUnit document, grouped into suites in first-seen order.
fn render_account(cases: &[Case]) -> String {
    use crate::model::xml_escape as escape;
    let mut suites: Vec<(&str, Vec<&Case>)> = Vec::new();
    for c in cases {
        match suites.iter_mut().find(|(s, _)| *s == c.suite) {
            Some((_, v)) => v.push(c),
            None => suites.push((c.suite.as_str(), vec![c])),
        }
    }
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"prova-merged\">\n");
    for (suite, members) in suites {
        xml.push_str(&format!("  <testsuite name=\"{}\" tests=\"{}\">\n", escape(suite), members.len()));
        for c in members {
            let time = c.time_ms.map(|t| format!(" time=\"{:.3}\"", t as f64 / 1000.0)).unwrap_or_default();
            xml.push_str(&format!(
                "    <testcase name=\"{}\" classname=\"{}\"{time}>\n",
                escape(&c.name),
                escape(&c.suite)
            ));
            let message = c.message.as_deref().map(|m| format!(" message=\"{}\"", escape(m))).unwrap_or_default();
            match c.outcome {
                "failed" => xml.push_str(&format!("      <failure{message}/>\n")),
                "error" => xml.push_str(&format!("      <error{message}/>\n")),
                // Written back as the deputy typed it, so a merged account reads as infra again.
                "infra" => {
                    let kind = c.kind.as_deref().filter(|k| !k.is_empty()).unwrap_or(EXECUTION_FAILURE);
                    xml.push_str(&format!("      <error type=\"{}\"{message}/>\n", escape(kind)));
                }
                "skipped" => xml.push_str("      <skipped/>\n"),
                // nextest's own spelling of failed-then-passed, so every JUnit reader that knows
                // retries reads it as a flake rather than a plain pass.
                "flaky" => xml.push_str(&format!("      <flakyFailure{message}/>\n")),
                _ => {}
            }
            // A red's evidence goes with it: an account made from another is the only one its readers see.
            if matches!(c.outcome, "failed" | "error") && !c.output.trim().is_empty() {
                let said = c.output.trim_end();
                xml.push_str(&format!("      <system-out>{}</system-out>\n", escape(said)));
            }
            let cause = (c.outcome == "infra").then(|| INFRA.to_owned());
            let props: Vec<String> =
                [(REUSED_FROM, &c.reused_from), (FLAKY_FROM, &c.flaky_from), (CAUSE, &cause), (PRODUCER, &c.producer)]
                    .into_iter()
                    .filter_map(|(name, v)| {
                        v.as_ref().map(|v| format!("<property name=\"{name}\" value=\"{}\"/>", escape(v)))
                    })
                    .collect();
            if !props.is_empty() {
                xml.push_str(&format!("      <properties>{}</properties>\n", props.concat()));
            }
            xml.push_str("    </testcase>\n");
        }
        xml.push_str("  </testsuite>\n");
    }
    xml.push_str("</testsuites>\n");
    xml
}

/// Load the `junit.verify` recipe — after `make`'s table is installed as the global.
pub(crate) fn install_recipe(lua: &Lua) -> mlua::Result<()> {
    lua.load(VERIFY_RECIPE).set_name("@prova/junit").exec()
}

#[cfg(test)]
mod tests;
