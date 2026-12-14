//! Playwright's JSON report, read into the same cases as a JUnit file ([`super::parse_document`] sends a
//! JSON document here). Its own module so junit.rs stays one format's parser.

use serde_json::Value;

use super::{capped, Case, SKIP_REASONS};

/// Read Playwright's JSON report (`reporter: [['json', { outputFile }]]`) into cases, one per test per
/// project, named as its JUnit names them with `includeProjectInTestName`: `[project] Describe › … › title`,
/// the spec's file as the suite. A test's `status` is Playwright's own verdict over its retries:
/// `expected` passed (or skipped, when a skip was expected), `unexpected` failed, `skipped` skipped (its
/// `skip` or `fixme` annotation the reason), and `flaky`, a failure then a pass on retry, is `flaky`: the
/// outcome a deputy's own retry already reads as (nextest's `<flakyFailure>`), never red, never evidence
/// of a failure it recovered from. A failure's message is its error's first line; its whole text is the
/// case's output.
pub(super) fn parse(json: &str, file: &str, cases: &mut Vec<Case>) -> Result<(), String> {
    let doc: Value = serde_json::from_str(json).map_err(|e| format!("{file}: malformed JSON: {e}"))?;
    let Some(suites) = doc.get("suites").and_then(Value::as_array) else {
        return Err(format!("{file}: a JSON report prova reads is Playwright's, with a top-level `suites` list"));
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
            cases.push(case_of(test, spec, &path, file));
        }
    }
    // What failed outside any test: a global setup that threw, a spec file that failed to import.
    // Playwright reports it only here, with `suites` short or empty, so without it the run reads as
    // fewer cases, all green. Each is a case of its own, an error, so the report is red by value.
    let root = doc.pointer("/config/rootDir").and_then(Value::as_str).unwrap_or_default();
    for error in doc.get("errors").and_then(Value::as_array).into_iter().flatten() {
        cases.push(run_error(error, root, file));
    }
    Ok(())
}

/// One of the report's top-level `errors` as a case: outcome `error`, named for where it was thrown
/// (relative to the test directory, or the file's name when it lies outside it, as a global setup
/// does), its message the error's first line.
fn run_error(error: &Value, root: &str, file: &str) -> Case {
    let full = error.get("message").and_then(Value::as_str).map(strip_ansi).unwrap_or_default();
    let location = error.get("location").and_then(|l| {
        let path = l.get("file").and_then(Value::as_str)?;
        let shown = path
            // A directory's own files: the slash after it too, so `tests` never takes `tests-old/`.
            .strip_prefix(root.trim_end_matches('/'))
            .filter(|_| !root.is_empty())
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path));
        Some(match l.get("line").and_then(Value::as_u64) {
            Some(line) => format!("{shown}:{line}"),
            None => shown.to_string(),
        })
    });
    Case {
        suite: String::new(),
        name: match location {
            Some(at) => format!("Playwright error at {at}"),
            None => "Playwright error".to_string(),
        },
        outcome: "error",
        message: Some(headline(&full)).filter(|m| !m.is_empty()),
        kind: None,
        output: full,
        time_ms: None,
        file: file.to_string(),
        reused_from: None,
        flaky_from: None,
        failed_tries: 0,
        other_try: None,
        skip_reason: None,
        infra_cause: false,
        producer: None,
    }
}

/// A failure's headline: its first non-empty line, without the `Error: ` every JS error leads with.
fn headline(full: &str) -> String {
    let line = full.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    capped(line.strip_prefix("Error: ").unwrap_or(line).to_owned())
}

/// One test of one project as a case: its name, outcome, message and timing (see [`parse`]).
fn case_of(test: &Value, spec: &Value, path: &[&str], file: &str) -> Case {
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let error_text = |r: &Value| r.get("error").and_then(|e| e.get("message")).and_then(Value::as_str).map(strip_ansi);

    let project = test.get("projectName").and_then(Value::as_str).unwrap_or_default();
    let prefix = if project.is_empty() { String::new() } else { format!("[{project}] ") };
    let results: &[Value] = test.get("results").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let failed: Vec<&Value> = results
        .iter()
        .filter(|r| !matches!(r.get("status").and_then(Value::as_str), Some("passed" | "skipped")))
        .collect();
    let ms: u64 =
        results.iter().filter_map(|r| r.get("duration").and_then(Value::as_f64)).map(|d| d.max(0.0) as u64).sum();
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
        other_try: None,
        skip_reason: None,
        infra_cause: false,
        producer: None,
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
            // Every try but the last, which is the message's own (`super::full_disk`).
            let earlier = failed.len().saturating_sub(1);
            case.other_try = failed
                .iter()
                .take(earlier)
                .map(|r| headline(&error_text(r).unwrap_or_default()))
                .find(|m| !crate::disk_full::is(m));
            super::full_disk(&mut case);
        }
        Some("flaky") => {
            case.outcome = "flaky";
            // The first failure is the one it recovered from: the flake's message (as `<flakyFailure>`).
            case.message = failed.iter().find_map(|r| error_text(r)).map(|f| headline(&f));
        }
        Some("skipped") => case.outcome = "skipped",
        Some("expected") if expected == Some("skipped") => case.outcome = "skipped",
        Some("expected") => {}
        // Only `expected` passes. A status prova doesn't know (a later Playwright's, a truncated report's)
        // or none at all is an error that names what it couldn't read, never a pass by default.
        other => {
            case.outcome = "error";
            case.message = Some(match other {
                Some(status) => format!("Playwright test status {status:?} is not one prova reads"),
                None => "Playwright test has no status".to_string(),
            });
            case.output = failed.iter().rev().find_map(|r| error_text(r)).unwrap_or_default();
        }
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
    case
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

#[cfg(test)]
mod tests {
    use super::super::parse_document;
    use super::*;

    fn slice(json: &str, file: &str) -> Vec<Case> {
        let mut cases = Vec::new();
        parse_document(json, file, &mut cases).expect("parses");
        cases
    }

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
    fn a_spec_that_failed_to_import_is_an_error_named_relative_to_the_test_dir() {
        // As Playwright 1.66 writes it: no suites, the failure in `errors`, located under rootDir.
        let json = r#"{"config":{"rootDir":"/work/pw/tests"},"suites":[],"errors":[{
            "message":"Error: Cannot find module './missing-helper'\nRequire stack:\n- /work/pw/tests/b.spec.ts",
            "location":{"file":"/work/pw/tests/b.spec.ts","line":1,"column":42}}]}"#;
        let cases = slice(json, "report.json");
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].outcome, "error");
        assert_eq!(cases[0].name, "Playwright error at b.spec.ts:1");
        assert_eq!(cases[0].message.as_deref(), Some("Cannot find module './missing-helper'"));
        assert!(cases[0].output.contains("Require stack"), "the whole text is kept as output");
    }

    #[test]
    fn only_expected_passes_an_unknown_status_or_none_is_an_error_that_says_so() {
        let json = r#"{"suites":[{"title":"a.spec.ts","file":"a.spec.ts","specs":[
            {"title":"interrupted","file":"a.spec.ts","tests":[{"projectName":"","status":"interrupted","results":[]}]},
            {"title":"no status","file":"a.spec.ts","tests":[{"projectName":"","results":[
                {"status":"failed","duration":3,"error":{"message":"Error: boom"}}]}]},
            {"title":"fine","file":"a.spec.ts","tests":[{"projectName":"","status":"expected","results":[
                {"status":"passed","duration":1}]}]}]}]}"#;
        let cases = slice(json, "report.json");
        let by = |name: &str| cases.iter().find(|c| c.name == name).expect(name);
        assert_eq!(by("interrupted").outcome, "error");
        assert_eq!(
            by("interrupted").message.as_deref(),
            Some("Playwright test status \"interrupted\" is not one prova reads")
        );
        assert_eq!(by("no status").outcome, "error");
        assert_eq!(by("no status").message.as_deref(), Some("Playwright test has no status"));
        assert!(by("no status").output.contains("boom"), "its failure's text is kept");
        assert_eq!(by("fine").outcome, "passed");
    }

    #[test]
    fn an_error_beside_the_test_dir_is_not_named_as_inside_it() {
        // E's nit on 6349114: `/work/pw/tests` is not a prefix of `/work/pw/tests-old/a.spec.ts`'s directory.
        let json = r#"{"config":{"rootDir":"/work/pw/tests"},"suites":[],"errors":[
            {"message":"Error: x","location":{"file":"/work/pw/tests-old/a.spec.ts","line":2}},
            {"message":"Error: y","location":{"file":"/work/pw/tests/sub/b.spec.ts","line":3}}]}"#;
        let cases = slice(json, "report.json");
        assert_eq!(cases[0].name, "Playwright error at a.spec.ts:2");
        assert_eq!(cases[1].name, "Playwright error at sub/b.spec.ts:3");
    }

    /// A test that met a full disk is the host's (Node writes the words in lower case), and only when every try did.
    #[test]
    fn a_test_whose_every_try_met_a_full_disk_is_the_hosts() {
        let full = "Error: ENOSPC: no space left on device, write";
        let outcome = |tries: &[&str]| {
            let results: Vec<Value> = tries
                .iter()
                .map(|m| serde_json::json!({ "status": "failed", "duration": 1, "error": { "message": m } }))
                .collect();
            let test = serde_json::json!({ "projectName": "", "status": "unexpected", "results": results });
            let case = case_of(&test, &serde_json::json!({ "file": "a.spec.ts" }), &["saves"], "pw.json");
            (case.outcome, case.kind)
        };
        let disk = ("infra", Some(crate::ledger::INFRA_DISK_FULL.to_owned()));
        assert_eq!(outcome(&[full]), disk);
        assert_eq!(outcome(&[full, full]), disk);
        assert_eq!(outcome(&["Error: expected 2", full]).0, "failed", "a try failed otherwise");
        assert_eq!(outcome(&[full, "Error: expected 2"]).0, "failed", "the last try decided it");
    }
}
