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
//! One report that isn't XML is read too: Playwright's JSON report ([`parse_playwright`]). Its JUnit
//! writes a test that passed on retry as a plain pass, so a gate reading JUnit never sees Playwright's
//! flakes; its JSON says `flaky`. A JSON document is read as that report, into the same cases, under the
//! same names its JUnit gives (`includeProjectInTestName`), so a claim bound to JUnit names holds over it.

use std::path::PathBuf;

use mlua::{Lua, Table};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::model::{AccountsRead, DeputedCase, DeputedRegistry};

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
    /// Why the case was skipped, when the report says it as a property rather than on `<skipped message>`:
    /// Playwright writes `test.skip(cond, reason)`'s reason as `<property name="skip" value="…">` (a `fixme`
    /// likewise). Becomes the skipped case's message when it closes with none of its own.
    skip_reason: Option<String>,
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
    std::env::temp_dir().join(format!("prova-capacity-notes-{}.tsv", std::process::id()))
}

/// The run-scoped notes file, emptied for a `cargo nextest run` about to spawn: what `shell.run` hands it (a caller's
/// own `env` overlay still wins, as prova.cargo's per-conduct file does). Emptied at each spawn, so the file only ever
/// holds the latest conduct's notes: a lost note reads red, and a stale one never reads as infra (fail-safe).
pub(crate) fn fresh_run_notes() -> PathBuf {
    let path = run_notes();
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
        eprintln!("prova: {read} case(s) never had the host's capacity slot, read as infra ({})", path.display());
    }
    read
}

/// The testcase property that marks a verdict carried forward by `junit.merge`.
const REUSED_FROM: &str = "prova.reused_from";
/// The testcase property that names the run a `flaky` case failed in, written by `junit.merge`.
const FLAKY_FROM: &str = "prova.flaky_from";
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
/// With `place` (a bare header's `file:line:col:`), the panic AT that place wins when the output holds
/// it: a spawned thread's panic may come first, and the header names the test's own (D m/12079).
fn body_label(text: &str, place: Option<&str>) -> Option<String> {
    panic_label(text, place)
        .or_else(|| text.lines().map(str::trim).find(|l| !l.is_empty()).map(|l| capped(l.to_string())))
}

/// A Rust panic's label in `text` ([`body_label`]'s first choice), or `None` when it holds no panic.
fn panic_label(text: &str, place: Option<&str>) -> Option<String> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at_place = place.and_then(|place| {
        lines.iter().position(|l| l.split_once("panicked at").is_some_and(|(_, p)| p.trim() == place))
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
/// runtime's own note (`note: run with RUST_BACKTRACE`, `stack backtrace:`) or the next panic, at most [`PANIC_LINES`].
fn panic_message<'a>(after: &[&'a str]) -> Vec<&'a str> {
    let ends = |l: &&str| {
        l.is_empty()
            || l.starts_with("note: run with `RUST_BACKTRACE")
            || l.starts_with("stack backtrace:")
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

/// The first non-empty line of `output`, trimmed.
fn first_line(output: &str) -> Option<&str> {
    output.lines().map(str::trim).find(|l| !l.is_empty())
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

/// A `message` that is only a panic's header (`thread 't' panicked at a.rs:1:1:`) says where, never
/// what: nextest takes the panic's first line, and since Rust 1.73 the panic's words are on the next.
/// Such a message is read again from the output, which has them ([`body_label`]).
fn is_bare_panic_header(message: &str) -> bool {
    let line = message.trim();
    line.contains("panicked at") && line.ends_with(':') && !line.contains('\n')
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

/// Label a failed case once it closes: a bare panic header, or no message, is read again from the
/// output (a panic wins); a failure of a named kind whose output names nothing is named by its kind.
fn label(case: &mut Case) {
    if case.message.as_deref().is_none_or(is_bare_panic_header) {
        let place = case.message.as_deref().and_then(|m| m.split_once("panicked at")).map(|(_, p)| p.trim().to_owned());
        let kind = case.kind.as_deref().filter(|k| !k.is_empty());
        case.message = match (panic_label(&case.output, place.as_deref()), kind) {
            (Some(panic), _) => Some(panic),
            // A failure of a named kind with no panic (a terminated case) is named by its kind, never
            // by the output's first line.
            // A terminated case is a timeout whatever it printed first (D m/13309): its kind leads, and the
            // output's first line, when it says something, follows as context.
            (None, Some(kind)) if case.message.is_none() && kind.contains("timeout") => {
                let label = kind_label(kind, case.time_ms);
                Some(match first_line(&case.output).filter(|_| !says_nothing(&case.output)) {
                    Some(first) => capped(format!("{label}; it first printed: {first}")),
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
/// A document that is a JSON object is Playwright's JSON report instead ([`parse_playwright`]).
fn parse_document(xml: &str, file: &str, cases: &mut Vec<Case>) -> Result<(), String> {
    if xml.trim_start().starts_with('{') {
        return parse_playwright(xml, file, cases);
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    // The suite name in scope, from enclosing <testsuite name="..."> elements (they nest).
    let mut suite_stack: Vec<String> = Vec::new();
    // The case currently open, when <testcase> was not self-closing.
    let mut open: Option<Case> = None;

    let attr = |e: &quick_xml::events::BytesStart, name: &str| -> Option<String> {
        e.attributes().flatten().find_map(|a| {
            (a.key.as_ref() == name.as_bytes()).then(|| {
                // Unescape entities — `&amp;` in a message must reach the report as `&`.
                a.unescape_value()
                    .map(|v| v.into_owned())
                    .unwrap_or_else(|_| String::from_utf8_lossy(&a.value).into_owned())
            })
        })
    };
    let start_case = |e: &quick_xml::events::BytesStart, suite_stack: &[String]| -> Case {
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
            skip_reason: None,
        }
    };
    // Only a case's own property: a suite-level <properties> block has no open case. A writer may close it
    // (`<property …/>`) or not (`<property …></property>`), so both events read it here.
    let property = |e: &quick_xml::events::BytesStart, case: &mut Case| match attr(e, "name").as_deref() {
        Some(REUSED_FROM) => case.reused_from = attr(e, "value"),
        Some(FLAKY_FROM) => case.flaky_from = attr(e, "value"),
        Some(name) if SKIP_REASONS.contains(&name) && case.skip_reason.is_none() => {
            case.skip_reason = attr(e, "value").filter(|v| !v.trim().is_empty())
        }
        _ => {}
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"testsuite" => suite_stack.push(attr(&e, "name").unwrap_or_default()),
                b"testcase" => open = Some(start_case(&e, &suite_stack)),
                b"property" => {
                    if let Some(case) = open.as_mut() {
                        property(&e, case);
                    }
                }
                tag => {
                    if let Some(case) = open.as_mut() {
                        apply_child(case, tag, attr(&e, "message"), attr(&e, "type"));
                    }
                }
            },
            Ok(Event::Empty(e)) => match e.name().as_ref() {
                b"testcase" => cases.push(start_case(&e, &suite_stack)),
                b"property" => {
                    if let Some(case) = open.as_mut() {
                        property(&e, case);
                    }
                }
                tag => {
                    if let Some(case) = open.as_mut() {
                        apply_child(case, tag, attr(&e, "message"), attr(&e, "type"));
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
                        if case.outcome == "skipped" && case.message.is_none() {
                            case.message = case.skip_reason.take();
                        }
                        label(&mut case);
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

/// Read Playwright's JSON report (`reporter: [['json', { outputFile }]]`) into cases, one per test per
/// project, named as its JUnit names them with `includeProjectInTestName`: `[project] Describe › … › title`,
/// the spec's file as the suite. A test's `status` is Playwright's own verdict over its retries:
/// `expected` passed (or skipped, when a skip was expected), `unexpected` failed, `skipped` skipped (its
/// `skip` or `fixme` annotation the reason), and `flaky`, a failure then a pass on retry, is `flaky`: the
/// outcome a deputy's own retry already reads as (nextest's `<flakyFailure>`), never red, never evidence
/// of a failure it recovered from. A failure's message is its error's first line; its whole text is the
/// case's output.
fn parse_playwright(json: &str, file: &str, cases: &mut Vec<Case>) -> Result<(), String> {
    use serde_json::Value;
    let doc: Value = serde_json::from_str(json).map_err(|e| format!("{file}: malformed JSON: {e}"))?;
    let Some(suites) = doc.get("suites").and_then(Value::as_array) else {
        return Err(format!("{file}: a JSON report prova reads is Playwright's, with a top-level `suites` list"));
    };
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let error_text = |r: &Value| r.get("error").and_then(|e| e.get("message")).and_then(Value::as_str).map(strip_ansi);
    let headline = |full: &str| {
        let line = full.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
        capped(line.strip_prefix("Error: ").unwrap_or(line).to_owned())
    };

    // Depth-first: a file's suite (its title is the file, which JUnit names as the suite, not in the
    // name), then its describe blocks, whose titles lead each spec's.
    fn walk<'v>(suite: &'v Value, titles: &mut Vec<&'v str>, top: bool, out: &mut Vec<(Vec<&'v str>, &'v Value)>) {
        let own = suite.get("title").and_then(Value::as_str).filter(|_| !top);
        if let Some(t) = own {
            titles.push(t);
        }
        for spec in suite.get("specs").and_then(Value::as_array).into_iter().flatten() {
            out.push((titles.clone(), spec));
        }
        for child in suite.get("suites").and_then(Value::as_array).into_iter().flatten() {
            walk(child, titles, false, out);
        }
        if own.is_some() {
            titles.pop();
        }
    }
    let mut specs = Vec::new();
    for suite in suites {
        walk(suite, &mut Vec::new(), true, &mut specs);
    }

    for (titles, spec) in specs {
        let title = spec.get("title").and_then(Value::as_str).unwrap_or_default();
        let path: Vec<&str> = titles.iter().copied().chain(std::iter::once(title)).collect();
        for test in spec.get("tests").and_then(Value::as_array).into_iter().flatten() {
            let project = test.get("projectName").and_then(Value::as_str).unwrap_or_default();
            let prefix = if project.is_empty() { String::new() } else { format!("[{project}] ") };
            let results: &[Value] = test.get("results").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            let failed: Vec<&Value> = results
                .iter()
                .filter(|r| !matches!(r.get("status").and_then(Value::as_str), Some("passed" | "skipped")))
                .collect();
            let ms: u64 = results
                .iter()
                .filter_map(|r| r.get("duration").and_then(Value::as_f64))
                .map(|d| d.max(0.0) as u64)
                .sum();
            let mut case = Case {
                suite: text(spec, "file").unwrap_or_default(),
                name: format!("{prefix}{}", path.join(" › ")),
                outcome: "passed",
                message: None,
                kind: None,
                output: String::new(),
                time_ms: (!results.is_empty()).then_some(ms),
                file: file.to_string(),
                reused_from: None,
                flaky_from: None,
                failed_tries: failed.len() as u32,
                skip_reason: None,
            };
            let expected = test.get("expectedStatus").and_then(Value::as_str);
            match test.get("status").and_then(Value::as_str) {
                Some("unexpected") => {
                    case.outcome = "failed";
                    // The last try's error: the one that decided it.
                    let full = failed.iter().rev().find_map(|r| error_text(r)).unwrap_or_default();
                    case.message = Some(headline(&full)).filter(|m| !m.is_empty());
                    case.kind = failed.last().and_then(|r| text(r, "status")).filter(|s| s != "failed");
                    case.output = full;
                }
                Some("flaky") => {
                    case.outcome = "flaky";
                    // The first failure is the one it recovered from: the flake's message (as `<flakyFailure>`).
                    case.message = failed.iter().find_map(|r| error_text(r)).map(|f| headline(&f));
                }
                Some("skipped") => case.outcome = "skipped",
                Some("expected") if expected == Some("skipped") => case.outcome = "skipped",
                _ => {}
            }
            if case.outcome == "skipped" {
                case.message = test
                    .get("annotations")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|a| a.get("type").and_then(Value::as_str).is_some_and(|t| SKIP_REASONS.contains(&t)))
                    .find_map(|a| text(a, "description").filter(|d| !d.trim().is_empty()));
            }
            cases.push(case);
        }
    }
    Ok(())
}

/// Text without its terminal colour codes: Playwright's error messages carry ANSI SGR sequences.
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            // Parameters and intermediates, then one final byte in @..~.
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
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
  local red, flaky, infra = {}, {}, {}
  for _, c in ipairs(report.cases) do
    if c.outcome == "infra" then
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
    local said = #infra .. " deputed case(s) never ran (the deputy could not execute them, or the host never gave them"
      .. " their capacity slot):\n  "
      .. table.concat(infra, "\n  ", 1, math.min(#infra, 20)) .. (#infra > 20 and ("\n  and " .. (#infra - 20) .. " more") or "")
    if #red == 0 then
      prova.infra("junit.verify: " .. said, { kind = "never-ran" })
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
  local seen, red, infra, flaky = {}, {}, {}, {}
  for _, c in ipairs(report.cases) do
    for _, wanted in ipairs(cases) do
      if c.name == wanted or c.name:sub(-#wanted - 2) == "::" .. wanted then
        seen[wanted] = true
        if c.outcome == "infra" then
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
    local said = #infra .. " case(s) discharging this claim never ran:\n  " .. table.concat(infra, "\n  ")
    if #red == 0 then
      prova.infra("junit.claim: " .. said, { kind = "never-ran" })
    end
    t:log("junit.claim: " .. said)
  end
  t:expect(#red, "the claim's cases:\n  " .. table.concat(red, "\n  ") .. "\nthe count not passed"):equals(0)
  return report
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
                    output: c.get::<Option<String>>("output")?.map(|o| bounded_tail(&o)),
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
    use quick_xml::escape::escape;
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
                    let kind = if c.kind.as_deref() == Some(CAPACITY_WAIT) { CAPACITY_WAIT } else { EXECUTION_FAILURE };
                    xml.push_str(&format!("      <error type=\"{kind}\"{message}/>\n"));
                }
                "skipped" => xml.push_str("      <skipped/>\n"),
                // nextest's own spelling of failed-then-passed, so every JUnit reader that knows
                // retries reads it as a flake rather than a plain pass.
                "flaky" => xml.push_str(&format!("      <flakyFailure{message}/>\n")),
                _ => {}
            }
            let props: Vec<String> = [(REUSED_FROM, &c.reused_from), (FLAKY_FROM, &c.flaky_from)]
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
mod tests {
    use super::*;

    fn slice(xml: &str, file: &str) -> Vec<Case> {
        let mut cases = Vec::new();
        parse_document(xml, file, &mut cases).expect("parses");
        cases
    }

    /// Playwright writes `test.skip(cond, reason)`'s reason as a testcase property, not on `<skipped>`
    /// (ybor-studio-frontend#513's gate). A skipped case keeps it as its message, in either property spelling
    /// and either order; `<skipped message>` still wins; a passed case's annotation is no message.
    /// What the real 1.66 report in proofs/spec/engine doesn't show: an expected failure (`test.fail()`) is a
    /// pass, a project with no name adds no prefix, a timed-out try keeps its kind, a skip Playwright expected
    /// is a skip, and a JSON file that isn't Playwright's report is refused by name.
    #[test]
    fn playwright_json_reads_expected_failures_unnamed_projects_and_timeouts() {
        let json = r#"{"suites":[{"title":"a.spec.ts","file":"a.spec.ts","specs":[
  {"title":"known bug","file":"a.spec.ts","tests":[{"projectName":"","expectedStatus":"failed","status":"expected","annotations":[],
    "results":[{"status":"failed","duration":5,"error":{"message":"Error: still broken"}}]}]},
  {"title":"slow","file":"a.spec.ts","tests":[{"projectName":"","expectedStatus":"passed","status":"unexpected","annotations":[],
    "results":[{"status":"timedOut","duration":30000,"error":{"message":"\u001b[31mTest timeout of 30000ms exceeded.\u001b[39m"}}]}]},
  {"title":"fixme","file":"a.spec.ts","tests":[{"projectName":"","expectedStatus":"skipped","status":"expected",
    "annotations":[{"type":"fixme","description":"waits on YP-1"}],"results":[]}]}
]}]}"#;
        let cases = slice(json, "pw.json");
        let by = |n: &str| cases.iter().find(|c| c.name == n).expect(n);
        assert_eq!(by("known bug").outcome, "passed", "test.fail() that failed is what was expected");
        assert_eq!(by("slow").outcome, "failed");
        assert_eq!(by("slow").message.as_deref(), Some("Test timeout of 30000ms exceeded."));
        assert_eq!(by("slow").kind.as_deref(), Some("timedOut"));
        assert_eq!(by("slow").time_ms, Some(30000));
        assert_eq!(by("fixme").outcome, "skipped");
        assert_eq!(by("fixme").message.as_deref(), Some("waits on YP-1"));
        assert_eq!(by("fixme").time_ms, None, "no try ran");

        let mut none = Vec::new();
        let refused = parse_document(r#"{"tests": []}"#, "other.json", &mut none).unwrap_err();
        assert!(refused.contains("Playwright's"), "{refused}");
        assert!(parse_document("{ not json", "bad.json", &mut none).unwrap_err().contains("malformed JSON"));
    }

    #[test]
    fn a_skipped_case_keeps_the_reason_its_skip_property_gives() {
        let xml = r#"<testsuites><testsuite name="s">
<testcase name="closed property" classname="a.spec.ts"><properties><property name="skip" value="Fewer than two users to select"/></properties><skipped/></testcase>
<testcase name="open property" classname="a.spec.ts"><skipped></skipped><properties><property name="fixme" value="flaky on dev"></property></properties></testcase>
<testcase name="own message" classname="a.spec.ts"><properties><property name="skip" value="the property"/></properties><skipped message="the element"/></testcase>
<testcase name="passed" classname="a.spec.ts"><properties><property name="skip" value="never taken"/></properties></testcase>
<testcase name="bare" classname="a.spec.ts"><skipped/></testcase>
</testsuite></testsuites>"#;
        let cases = slice(xml, "report.xml");
        let by = |n: &str| cases.iter().find(|c| c.name == n).expect(n);
        assert_eq!(by("closed property").outcome, "skipped");
        assert_eq!(by("closed property").message.as_deref(), Some("Fewer than two users to select"));
        assert_eq!(by("open property").message.as_deref(), Some("flaky on dev"));
        assert_eq!(by("own message").message.as_deref(), Some("the element"));
        assert_eq!(by("passed").outcome, "passed");
        assert_eq!(by("passed").message, None);
        assert_eq!(by("bare").message, None);
    }

    /// ergon:E/capacity-wait-is-typed-infra: a failed case the capacity helper noted is infra, typed, and a merged
    /// account keeps it so. Its binary is matched by the executable's name (hash and `-`/`_` aside), its test by name,
    /// and nothing else moves: a passed case named in the notes stays a pass, a red of another binary stays red, and a
    /// malformed note is skipped.
    #[test]
    fn a_failed_case_the_capacity_helper_noted_is_infra_by_type() {
        let xml = r#"<testsuites>
          <testsuite name="horai::shadow_live">
            <testcase name="an_act_on_a_stale_term_differs"><failure message="thread panicked"/></testcase>
            <testcase name="a_fresh_act_lands"/>
          </testsuite>
          <testsuite name="prova-core">
            <testcase name="an_act_on_a_stale_term_differs"><failure message="its own red"/></testcase>
          </testsuite>
        </testsuites>"#;
        let mut cases = slice(xml, "a.xml");
        let notes = "shadow_live-0123456789abcdef\tan_act_on_a_stale_term_differs\tslot held by 28900 tree\n\
                     shadow_live-0123456789abcdef\ta_fresh_act_lands\tslot held\n\
                     a line of another shape\n";
        assert_eq!(capacity_notes(&mut cases, notes), 1);
        let outcomes: Vec<_> = cases.iter().map(|c| c.outcome).collect();
        assert_eq!(outcomes, ["infra", "passed", "failed"], "only the noted red of the noted binary");
        assert_eq!(cases[0].message.as_deref(), Some("capacity wait: slot held by 28900 tree"));
        let kept = slice(&render_account(&cases), "k.xml");
        assert_eq!((kept[0].outcome, kept[0].kind.as_deref()), ("infra", Some(CAPACITY_WAIT)), "kept typed");
        assert_eq!(kept[0].message.as_deref(), Some("capacity wait: slot held by 28900 tree"));
        assert!(exe_is_suite("prova_core-0123456789abcdef", "prova-core"), "a library's tests by package");
        assert!(!exe_is_suite("shadow_live-0123456789abcdef", "horai::shadow_lives"));
        // A binary target's tests are `<package>::bin/<name>` (stoa cced104b61fc, 12-05: stoad's slot waits read red).
        assert!(exe_is_suite("stoad-0123456789abcdef", "stoa::bin/stoad"), "a binary's tests by its name");
        assert!(exe_is_suite("soak-0123456789abcdef", "k::bench/soak"), "a bench's");
        assert!(!exe_is_suite("stoad-0123456789abcdef", "stoa::bin/stoa"), "another binary's");
    }

    /// D's must every-failed-try-was-noted: under nextest's retries, one try waits out its slot (noted) while the next
    /// gets it and fails on a real bug. The case's red stands, the wait said beside it; noted on both tries, it's infra.
    #[test]
    fn a_retried_case_is_infra_only_when_every_failed_try_was_noted() {
        let xml = r#"<testsuites><testsuite name="horai::shadow_live">
            <testcase name="retried"><failure message="a real bug"/><rerunFailure message="slot wait"/></testcase>
          </testsuite></testsuites>"#;
        let note = "shadow_live-0123456789abcdef\tretried\tslot held by 28900 tree\n";
        let mut once = slice(xml, "a.xml");
        assert_eq!(once[0].failed_tries, 2, "the failure and its rerun");
        assert_eq!(capacity_notes(&mut once, note), 0, "one of two tries noted");
        assert_eq!(once[0].outcome, "failed", "a real red stays red");
        let said = once[0].message.as_deref().unwrap_or_default();
        assert!(said.starts_with("a real bug") && said.contains("1 of 2 failed tries"), "{said}");
        let mut both = slice(xml, "a.xml");
        assert_eq!(capacity_notes(&mut both, &format!("{note}{note}")), 1, "both tries noted");
        assert_eq!(both[0].outcome, "infra");
    }

    /// A case nextest could not execute is infra by nextest's own type; any other `<error>` stays an error. A merged
    /// account writes infra back typed, and a re-run pass over it is a pass, never a flake: it never failed, it never
    /// ran (ergon:E/prova-infra-never-a-flake).
    #[test]
    fn a_case_never_executed_is_infra_by_type_and_a_pass_over_it_is_no_flake() {
        let prior = slice(
            r#"<testsuites><testsuite name="k"><testcase name="gone" classname="k"><error message="error spawning child process" type="execution failure"/></testcase><testcase name="erred" classname="k"><error message="setup panicked" type="test error"/></testcase></testsuite></testsuites>"#,
            "p.xml",
        );
        let outcomes: Vec<&str> = prior.iter().map(|c| c.outcome).collect();
        assert_eq!(outcomes, ["infra", "error"]);
        let kept = merge_accounts(prior, Vec::new(), "run-0");
        assert_eq!(slice(&kept, "k.xml")[0].outcome, "infra", "{kept}");
        let prior = slice(&kept, "k.xml");
        let rerun = slice(
            r#"<testsuites><testsuite name="k"><testcase name="gone" classname="k"/></testsuite></testsuites>"#,
            "r.xml",
        );
        let merged = slice(&merge_accounts(prior, rerun, "run-0"), "m.xml");
        assert_eq!(
            (merged[0].name.as_str(), merged[0].outcome, merged[0].flaky_from.as_deref()),
            ("gone", "passed", None)
        );
    }

    /// A partitioned conduct's slices are one account to its readers, and a case two slices both
    /// claim is a broken partition, refused by name.
    #[test]
    fn union_makes_disjoint_slices_one_account_and_refuses_an_overlap() {
        let first = r#"<testsuites><testsuite name="k::b"><testcase name="one" classname="k::b"/><testcase name="two" classname="k::b"><failure message="boom"/></testcase></testsuite></testsuites>"#;
        let a = slice(first, "s1.xml");
        let b = slice(
            r#"<testsuites><testsuite name="k::b"><testcase name="three" classname="k::b"/></testsuite></testsuites>"#,
            "s2.xml",
        );
        let xml = union_accounts(vec![a, b]).expect("disjoint");
        let back = slice(&xml, "u.xml");
        let names: Vec<(&str, &str)> = back.iter().map(|c| (c.name.as_str(), c.outcome)).collect();
        assert_eq!(names, vec![("one", "passed"), ("two", "failed"), ("three", "passed")], "{xml}");
        let err = union_accounts(vec![slice(first, "s1.xml"), slice(first, "s1b.xml")]).expect_err("an overlap");
        assert!(err.contains("two slices") && err.contains("s1.xml"), "{err}");
    }

    const SUREFIRE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<testsuite name="com.acme.OrderTest" tests="3" failures="1" errors="0" skipped="1" time="0.31">
  <testcase name="drains" classname="com.acme.OrderTest" time="0.10"/>
  <testcase name="rejects" classname="com.acme.OrderTest" time="0.12">
    <failure message="expected 400 &amp; got 500" type="AssertionError"/>
  </testcase>
  <testcase name="windows only" classname="com.acme.OrderTest" time="0">
    <skipped/>
  </testcase>
</testsuite>"#;

    #[test]
    fn parses_the_stable_core_of_a_surefire_document() {
        let mut cases = Vec::new();
        parse_document(SUREFIRE, "r.xml", &mut cases).unwrap();
        assert_eq!(cases.len(), 3);
        assert_eq!(
            (cases[0].suite.as_str(), cases[0].name.as_str(), cases[0].outcome),
            ("com.acme.OrderTest", "drains", "passed")
        );
        assert_eq!(cases[0].time_ms, Some(100));
        assert_eq!(cases[1].outcome, "failed");
        // XML entities decode — the escaping rules are why this is a crate, not a hand-roll.
        assert_eq!(cases[1].message.as_deref(), Some("expected 400 & got 500"));
        assert_eq!(cases[2].outcome, "skipped");
    }

    /// The pytest dialect: message as element text, cases under nested <testsuites>.
    #[test]
    fn tolerates_nested_suites_and_text_bodied_failures() {
        let xml = r#"<testsuites><testsuite name="pytest">
          <testcase name="test_ok" time="0.01"></testcase>
          <testcase name="test_boom"><failure>AssertionError: nope
trace line</failure></testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "py.xml", &mut cases).unwrap();
        assert_eq!(cases.len(), 2);
        // No classname → the enclosing suite's name.
        assert_eq!(cases[1].suite, "pytest");
        assert_eq!(cases[1].outcome, "failed");
        // First line only — a message is a label, not a traceback.
        assert_eq!(cases[1].message.as_deref(), Some("AssertionError: nope"));
    }

    /// nextest's dialect: the body is the captured output, opening with `running 1 test`. The
    /// label is the panic — where, and what the assertion said — never that first line.
    #[test]
    fn a_nextest_body_is_labelled_by_its_panic() {
        let xml = r#"<testsuites><testsuite name="cos-daemon::reaped_watch_path">
          <testcase name="the_watch_path" classname="cos-daemon::reaped_watch_path"><failure type="test failure with exit code 101">running 1 test

thread 'the_watch_path' panicked at crates/cos-daemon/tests/reaped_watch_path.rs:120:5:
end_session reaps the settled child: 0199
note: run with `RUST_BACKTRACE=1`</failure></testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "nextest.xml", &mut cases).unwrap();
        assert_eq!(
            cases[0].message.as_deref(),
            Some("panicked at crates/cos-daemon/tests/reaped_watch_path.rs:120:5: end_session reaps the settled child: 0199")
        );
        let long = format!("thread 't' panicked at a.rs:1:1:\n{}", "x".repeat(3000));
        let label = body_label(&long, None).unwrap();
        assert_eq!(label.chars().count(), PANIC_MAX + 1, "capped, with an ellipsis: {label}");
        assert!(label.ends_with('…'));
    }

    /// B m/13259 (substrate bridge_child_path_scope, 2026-11-15): nextest terminated a case that hung, and
    /// wrote `<failure type="test timeout"/>` with no panic in its output. The label names the timeout and how
    /// long it ran, never the output's first line (`running 1 test`). A panic, when there is one, still wins,
    /// and a pytest body that names its failure keeps its own line.
    #[test]
    fn a_terminated_case_is_named_by_its_timeout_never_by_its_first_line() {
        let xml = r#"<testsuites><testsuite name="cos-daemon::bridge_child_path_scope">
          <testcase name="hung" classname="cos-daemon::bridge_child_path_scope" time="180.011"><failure type="test timeout"/>
            <system-out>running 1 test
test hung has been running for over 60 seconds</system-out>
            <system-err>INFO cos_daemon::state: session created</system-err>
          </testcase>
          <testcase name="panicked" classname="c" time="181.0"><failure type="test timeout"/>
            <system-out>running 1 test
thread 'panicked' panicked at a.rs:3:4:
the Ask never parked</system-out>
          </testcase>
          <testcase name="py" classname="p" time="0.2"><failure type="AssertionError">AssertionError: 1 != 2</failure></testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "nextest.xml", &mut cases).unwrap();
        assert_eq!(
            cases[0].message.as_deref(),
            Some("test timeout: terminated after 180.0 s, with no panic (a wait that never ended)")
        );
        assert_eq!(cases[1].message.as_deref(), Some("panicked at a.rs:3:4: the Ask never parked"));
        assert_eq!(cases[2].message.as_deref(), Some("AssertionError: 1 != 2"));
        // D m/13309: a hung case whose output opens with a log line is still named a timeout first.
        let logged = r#"<testsuites><testsuite name="s">
          <testcase name="hung" classname="s" time="180.0"><failure type="test timeout"/>
            <system-out>INFO booted the daemon</system-out>
          </testcase></testsuite></testsuites>"#;
        let mut more = Vec::new();
        parse_document(logged, "nextest.xml", &mut more).unwrap();
        assert_eq!(
            more[0].message.as_deref(),
            Some("test timeout: terminated after 180.0 s, with no panic (a wait that never ended); it first printed: INFO booted the daemon")
        );
        assert!(says_nothing("running 12 tests\nok") && says_nothing("") && !says_nothing("running late"));
    }

    /// E m/21943: the run record keeps a failed case's output tail bounded, so a record that crosses
    /// hosts in one swarm value carries its evidence. The end is kept, cut on a character's edge, and
    /// the cut is said.
    #[test]
    fn a_failed_cases_output_is_kept_bounded_at_its_end_and_the_cut_said() {
        assert_eq!(bounded_tail("short"), "short", "what fits is kept whole");
        let long = format!("{}the panic", "é".repeat(OUTPUT_MAX_BYTES));
        let kept = bounded_tail(&long);
        assert!(kept.ends_with("the panic"), "the end is where the failure is");
        assert!(kept.starts_with("(the first "), "the cut is said");
        assert!(kept.len() <= OUTPUT_MAX_BYTES + 48, "bounded: {}", kept.len());
    }

    /// nextest's own shape: an empty `<failure/>`, the panic in `<system-out>` and its message in
    /// `<system-err>`. The label reads both, and the output's tail is kept as evidence.
    #[test]
    fn a_nextest_panic_split_across_its_output_is_labelled_whole_and_its_tail_kept() {
        let xml = r#"<testsuites><testsuite name="prova-core::docker">
          <testcase name="t" classname="prova-core::docker"><failure type="test failure with exit code 101"/>
            <system-out>running 1 test
thread 't' (8989) panicked at crates/prova-core/tests/common/mod.rs:49:5:</system-out>
            <system-err>docker_failure_reporting.lua reported 1 failure(s):
  - a container that exits: names the exit code</system-err>
          </testcase>
          <testcase name="ok" classname="prova-core::docker"><system-out>quiet</system-out></testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "nextest.xml", &mut cases).unwrap();
        assert_eq!(
            cases[0].message.as_deref(),
            Some(
                "panicked at crates/prova-core/tests/common/mod.rs:49:5: docker_failure_reporting.lua reported 1 failure(s):\n- \
                 a container that exits: names the exit code"
            ),
            "every line of the message, not only its first"
        );
        assert!(
            tail(&cases[0].output).ends_with("- a container that exits: names the exit code"),
            "{}",
            cases[0].output
        );
        assert!(cases[1].output.is_empty(), "a passing case keeps no output");
        let long = (0..100).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
        assert_eq!(tail(&long).lines().count(), OUTPUT_TAIL);
        assert!(tail(&long).ends_with("99"));
    }

    /// nextest's `message` attribute is the panic's FIRST line, and since Rust 1.73 that line ends at
    /// the location: the panic's own words are on the next line, in the output. A bare header like
    /// that names no failure, so the label is read from the output, where the words are. Before,
    /// the header was the label and the count's own "expected 0, got 1" read as the panic's message
    /// (substrate 9ce6f90f: the panic said "TaskSystem.list RPC failed: Unauthenticated", E 2026-11-14).
    #[test]
    fn a_panic_header_for_a_message_is_labelled_by_the_words_after_it() {
        let xml = r#"<testsuites><testsuite name="cos-daemon">
          <testcase name="t" classname="cos-daemon"><failure message="thread 't' (598013239) panicked at crates/cos-daemon/src/session_teardown_tests.rs:238:25:" type="test failure with exit code 101"/>
            <system-err>noise before
thread 't' (598013239) panicked at crates/cos-daemon/src/session_teardown_tests.rs:238:25:
TaskSystem.list RPC failed: status: Unauthenticated
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace</system-err>
          </testcase>
          <testcase name="said" classname="cos-daemon"><failure message="thread 'said' panicked at a.rs:1:1: its own words" type="x"/>
            <system-err>thread 'said' panicked at a.rs:1:1:
other words</system-err>
          </testcase>
          <testcase name="none" classname="cos-daemon"><failure message="thread 'none' panicked at a.rs:2:2:" type="x"/></testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "nextest.xml", &mut cases).unwrap();
        assert_eq!(
            cases[0].message.as_deref(),
            Some("panicked at crates/cos-daemon/src/session_teardown_tests.rs:238:25: TaskSystem.list RPC failed: status: Unauthenticated")
        );
        assert_eq!(
            cases[1].message.as_deref(),
            Some("thread 'said' panicked at a.rs:1:1: its own words"),
            "a message that says something is kept as it is"
        );
        assert_eq!(
            cases[2].message.as_deref(),
            Some("thread 'none' panicked at a.rs:2:2:"),
            "with no output to read, the header is still better than nothing"
        );
    }

    /// ergon:E/prova-deputed-panic-message: an `assert_eq!` says what it compared on the lines after its first, so the
    /// label keeps every line of the panic's message, up to the runtime's note; a blank line ends it, and the next
    /// panic never joins it. Red with the label taking only the first line.
    #[test]
    fn a_panics_whole_message_is_its_label_up_to_the_runtimes_note() {
        let xml = r#"<testsuites><testsuite name="agora">
          <testcase name="read_plane" classname="agora"><failure message="thread 'read_plane' panicked at src/read_plane_tests.rs:93:5:" type="x"/>
            <system-err>thread 'read_plane' panicked at src/read_plane_tests.rs:93:5:
assertion `left == right` failed: the read answers its own rows
  left: Some(Unclear("reach timed out after 5s"))
 right: Some(Rows(3))
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace

thread 'tokio-runtime-worker' panicked at src/other.rs:1:1:
a later panic's words</system-err>
          </testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "nextest.xml", &mut cases).unwrap();
        assert_eq!(
            cases[0].message.as_deref(),
            Some(
                "panicked at src/read_plane_tests.rs:93:5: assertion `left == right` failed: the read answers its own \
                 rows\nleft: Some(Unclear(\"reach timed out after 5s\"))\nright: Some(Rows(3))"
            )
        );
        let many =
            format!("thread 't' panicked at a.rs:1:1:\n{}", (0..40).map(|i| format!("line {i}\n")).collect::<String>());
        let label = body_label(&many, None).unwrap();
        assert_eq!(label.lines().count(), PANIC_LINES, "at most {PANIC_LINES} lines: {label}");
    }

    /// Two panics in one output (a spawned thread's before the test's own): the header names its
    /// location, so the label is the panic AT that location, never merely the first (D m/12079).
    #[test]
    fn a_panic_header_is_matched_to_its_own_panic_in_the_output() {
        let xml = r#"<testsuites><testsuite name="s">
          <testcase name="t" classname="s"><failure message="thread 't' panicked at src/t.rs:9:5:" type="x"/>
            <system-err>thread 'tokio-runtime-worker' panicked at src/spawned.rs:3:1:
a spawned task's words
thread 't' panicked at src/t.rs:9:5:
the test's own words</system-err>
          </testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "nextest.xml", &mut cases).unwrap();
        assert_eq!(cases[0].message.as_deref(), Some("panicked at src/t.rs:9:5: the test's own words"));
    }

    /// A resumed deputy's account: the re-run case replaces its prior red, every other case is
    /// carried and MARKED, an origin already carried is kept, a red nobody re-ran stays red — and
    /// the merged document parses back to exactly that.
    #[test]
    fn a_merge_carries_marked_verdicts_and_replaces_what_was_re_run() {
        let prior = r#"<testsuites><testsuite name="cos-daemon">
          <testcase name="tests::ok" classname="cos-daemon" time="0.5"/>
          <testcase name="tests::flaky" classname="cos-daemon"><failure message="timed out &amp; gone"/></testcase>
          <testcase name="tests::still_red" classname="cos-daemon"><failure message="real"/></testcase>
          <testcase name="tests::older" classname="cos-daemon"><properties><property name="prova.reused_from" value="run-0"/></properties></testcase>
        </testsuite></testsuites>"#;
        let rerun = r#"<testsuites><testsuite name="cos-daemon">
          <testcase name="tests::flaky" classname="cos-daemon" time="0.2"/>
        </testsuite></testsuites>"#;
        let mut p = Vec::new();
        parse_document(prior, "prior.xml", &mut p).unwrap();
        assert_eq!(p[3].reused_from.as_deref(), Some("run-0"), "the property parses");
        let mut r = Vec::new();
        parse_document(rerun, "rerun.xml", &mut r).unwrap();

        let merged = merge_accounts(p, r, "run-1");
        let mut back = Vec::new();
        parse_document(&merged, "merged.xml", &mut back).unwrap();
        let by = |name: &str| back.iter().find(|c| c.name == name).unwrap();
        assert_eq!(back.len(), 4);
        assert_eq!((by("tests::ok").outcome, by("tests::ok").reused_from.as_deref()), ("passed", Some("run-1")));
        assert_eq!(by("tests::ok").time_ms, Some(500), "timing survives the round trip");
        assert_eq!(
            (by("tests::flaky").outcome, by("tests::flaky").reused_from.as_deref()),
            ("flaky", None),
            "re-run: conducted here, not carried — and a pass over a red is FLAKY, never passed"
        );
        assert_eq!(by("tests::flaky").flaky_from.as_deref(), Some("run-1"), "names the run that failed it");
        assert_eq!(by("tests::flaky").message.as_deref(), Some("timed out & gone"), "keeps the first failure");
        assert!(merged.contains("<flakyFailure message=\"timed out &amp; gone\"/>"), "{merged}");
        assert!(merged.contains("prova.flaky_from"), "{merged}");
        assert_eq!(by("tests::still_red").outcome, "failed", "a red nobody re-ran stays red");
        assert_eq!(by("tests::still_red").message.as_deref(), Some("real"));
        assert_eq!(by("tests::older").reused_from.as_deref(), Some("run-0"), "an older origin is kept");
    }

    /// nextest's retry dialect: a case that failed then passed on retry carries `<flakyFailure>` and
    /// no `<failure>` — FLAKY with the first message, never passed. One that failed every attempt
    /// carries `<failure>` plus `<rerunFailure>` — still failed.
    #[test]
    fn a_retried_case_reads_flaky_and_a_failed_retry_stays_failed() {
        let xml = r#"<testsuites><testsuite name="cos-daemon">
          <testcase name="tests::flake" classname="cos-daemon">
            <flakyFailure message="first: socket refused" type="test failure"><system-out>x</system-out></flakyFailure>
            <flakyFailure message="second: timeout" type="test failure"/>
          </testcase>
          <testcase name="tests::red" classname="cos-daemon">
            <failure message="final" type="test failure"/>
            <rerunFailure message="retry" type="test failure"/>
          </testcase>
          <testcase name="tests::flaky_error" classname="cos-daemon"><flakyError message="crashed"/></testcase>
        </testsuite></testsuites>"#;
        let mut cases = Vec::new();
        parse_document(xml, "n.xml", &mut cases).unwrap();
        assert_eq!((cases[0].outcome, cases[0].message.as_deref()), ("flaky", Some("first: socket refused")));
        assert_eq!((cases[1].outcome, cases[1].message.as_deref()), ("failed", Some("final")));
        assert_eq!(cases[2].outcome, "flaky");
    }

    /// A merged flaky case round-trips: its `prova.flaky_from` and `prova.reused_from` both parse back.
    #[test]
    fn a_merged_flake_round_trips_its_origin() {
        let prior = r#"<testsuites><testsuite name="s"><testcase name="t" classname="s"><failure message="m"/><properties><property name="prova.reused_from" value="run-0"/></properties></testcase></testsuite></testsuites>"#;
        let rerun = r#"<testsuites><testsuite name="s"><testcase name="t" classname="s"/></testsuite></testsuites>"#;
        let (mut p, mut r) = (Vec::new(), Vec::new());
        parse_document(prior, "p.xml", &mut p).unwrap();
        parse_document(rerun, "r.xml", &mut r).unwrap();
        let merged = merge_accounts(p, r, "run-1");
        let mut back = Vec::new();
        parse_document(&merged, "m.xml", &mut back).unwrap();
        assert_eq!(back[0].outcome, "flaky");
        assert_eq!(back[0].flaky_from.as_deref(), Some("run-0"), "the run that conducted the red");
    }

    #[test]
    fn malformed_xml_is_a_loud_error_never_an_empty_green_report() {
        let mut cases = Vec::new();
        let err = parse_document("<testsuite><testcase", "bad.xml", &mut cases).unwrap_err();
        assert!(err.contains("bad.xml"), "{err}");
    }
}
