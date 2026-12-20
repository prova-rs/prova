use super::*;

fn slice(xml: &str, file: &str) -> Vec<Case> {
    let mut cases = Vec::new();
    parse_document(xml, file, &mut cases).expect("parses");
    cases
}

/// Playwright writes `test.skip(cond, reason)`'s reason as a testcase property, not on `<skipped>`
/// (an adopter's release gate). A skipped case keeps it as its message, in either property spelling
/// and either order; `<skipped message>` still wins; a passed case's annotation is no message.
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

/// An `<error>` prova marked as the environment's (its `prova.cause` property) is infra whatever kind types it,
/// the property before or after the error; the same error unmarked stays a red error. A merged account writes it
/// back with its kind and the mark, so it reads as infra again.
#[test]
fn an_error_prova_marked_as_infra_reads_back_as_infra_with_its_kind() {
    let mark = r#"<properties><property name="prova.cause" value="infra"/></properties>"#;
    let prior = slice(
        &format!(
            r#"<testsuites><testsuite name="k"><testcase name="pull" classname="k"><error message="refused" type="registry-refused">refused</error>{mark}</testcase><testcase name="seed" classname="k">{mark}<error message="no db" type="infra"/></testcase><testcase name="plain" classname="k"><error message="refused" type="registry-refused"/></testcase></testsuite></testsuites>"#
        ),
        "p.xml",
    );
    let read: Vec<(&str, Option<String>)> = prior.iter().map(|c| (c.outcome, c.kind.clone())).collect();
    assert_eq!(
        read,
        [
            ("infra", Some("registry-refused".into())),
            ("infra", Some("infra".into())),
            ("error", Some("registry-refused".into()))
        ]
    );
    let kept = merge_accounts(prior, Vec::new(), "run-0");
    let reread = slice(&kept, "k.xml");
    let again: Vec<(&str, Option<String>)> = reread.iter().map(|c| (c.outcome, c.kind.clone())).collect();
    assert_eq!(again[..2], read[..2], "{kept}");
    assert_eq!(again[2].0, "error", "unmarked stays red: {kept}");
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
    assert_eq!((merged[0].name.as_str(), merged[0].outcome, merged[0].flaky_from.as_deref()), ("gone", "passed", None));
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

/// A red in a joined account keeps its output, so the tail a triage reads isn't lost with the slice it came from.
#[test]
fn a_joined_account_keeps_a_reds_output() {
    let red = slice(
        "<testsuites><testsuite name=\"s\"><testcase name=\"t\"><failure message=\"it broke\"/>\
         <system-out>left: 1 &lt; 2\nright: 3</system-out></testcase></testsuite></testsuites>",
        "a.xml",
    );
    let again = slice(&union_accounts(vec![red]).unwrap(), "joined.xml");
    assert_eq!(again[0].message.as_deref(), Some("it broke"));
    assert!(again[0].output.contains("left: 1 < 2\nright: 3"), "{}", again[0].output);
}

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
        Some(
            "panicked at crates/cos-daemon/tests/reaped_watch_path.rs:120:5: end_session reaps the settled child: 0199"
        )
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
        Some("test timeout: terminated after 180.0 s, with no panic (a wait that never ended); it last printed: INFO cos_daemon::state: session created")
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
        Some("test timeout: terminated after 180.0 s, with no panic (a wait that never ended); it last printed: INFO booted the daemon")
    );
    // A Rust case opens with the harness's line, and its wait says on each wake what it waits for: the last one
    // said is where it hung, whatever was logged after it.
    let waiting = r#"<testsuites><testsuite name="s">
          <testcase name="hung" classname="s" time="600.0"><failure type="test timeout"/>
            <system-out>running 1 test
test hung has been running for over 60 seconds</system-out>
            <system-err>awaiting: the node serving; saw "starting"
awaiting: the node serving; saw "electing"
INFO a later log line</system-err>
          </testcase>
          <testcase name="silent" classname="s" time="600.0"><failure type="test timeout"/>
            <system-out>running 1 test
test silent has been running for over 60 seconds</system-out>
          </testcase></testsuite></testsuites>"#;
    let mut hung = Vec::new();
    parse_document(waiting, "nextest.xml", &mut hung).unwrap();
    let bare = "test timeout: terminated after 600.0 s, with no panic (a wait that never ended)";
    assert_eq!(
        hung[0].message.as_deref(),
        Some(format!("{bare}; it was awaiting: the node serving; saw \"electing\"").as_str())
    );
    assert_eq!(hung[1].message.as_deref(), Some(bare), "the harness's own lines say nothing of the case");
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
    assert!(tail(&cases[0].output).ends_with("- a container that exits: names the exit code"), "{}", cases[0].output);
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

/// nextest 0.9.137 as it writes one: the attribute is the header with its colon left off, the panic's own lines are the
/// element's text, and the whole output follows. The words are the label, the row's own when a thread of it panicked
/// first, and never the harness's lines after them; a message that says more than a place is kept
/// (ergon:H/a-red-keeps-its-panics-words). Red with a header known only by its colon, the place compared with it, any
/// line that ends in a place taken for a bare one, or the harness's opening read as the panic's.
#[test]
fn a_header_without_its_colon_is_labelled_by_the_words_after_it() {
    let xml = r#"<testsuites name="nextest-run"><testsuite name="pk">
          <testcase name="io" classname="pk"><failure message="thread &apos;io&apos; (563613451) panicked at src/lib.rs:2:48" type="test failure with exit code 101">thread &apos;io&apos; (563613451) panicked at src/lib.rs:2:48:
a new build: Os { code: 2, kind: NotFound, message: &quot;No such file or directory&quot; }
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace</failure></testcase>
          <testcase name="other_first" classname="pk"><failure message="thread &apos;other_first&apos; (563613450) panicked at src/lib.rs:8:82" type="test failure with exit code 101">thread &apos;other_first&apos; (563613450) panicked at src/lib.rs:8:82:
the row&apos;s own</failure>
            <system-out>
running 1 test
test other_first ... FAILED
</system-out>
            <system-err>thread &apos;&lt;unnamed&gt;&apos; (563613453) panicked at src/lib.rs:8:50:
the helper&apos;s

thread &apos;other_first&apos; (563613450) panicked at src/lib.rs:8:82:
the row&apos;s own</system-err></testcase>
          <testcase name="older" classname="pk"><failure message="thread &apos;older&apos; panicked at &apos;its own words&apos;, src/lib.rs:3:4" type="x">other text</failure></testcase>
          <testcase name="inline" classname="pk"><failure message="thread &apos;inline&apos; panicked at a.rs:1:1: no reply from b.rs:2:2" type="x">other text</failure></testcase>
        </testsuite></testsuites>"#;
    let mut cases = Vec::new();
    parse_document(xml, "nextest.xml", &mut cases).unwrap();
    let said: Vec<&str> = cases.iter().map(|c| c.message.as_deref().unwrap_or_default()).collect();
    assert_eq!(
        said,
        [
            r#"panicked at src/lib.rs:2:48: a new build: Os { code: 2, kind: NotFound, message: "No such file or directory" }"#,
            "panicked at src/lib.rs:8:82: the row's own",
            "thread 'older' panicked at 'its own words', src/lib.rs:3:4",
            "thread 'inline' panicked at a.rs:1:1: no reply from b.rs:2:2",
        ]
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

/// The producer is read from the root exactly, written on each merged case, and read there first: a merge of two
/// deputies' accounts stays right case by case.
#[test]
fn a_merge_keeps_each_cases_producer() {
    let nextest = r#"<testsuites name="nextest-run"><testsuite name="a"><testcase name="t" classname="a"><failure/></testcase></testsuite></testsuites>"#;
    let other = r#"<testsuites name="nextest-runs"><testsuite name="b"><testcase name="u" classname="b"/></testsuite></testsuites>"#;
    let (mut p, r) = (slice(nextest, "n.xml"), slice(other, "o.xml"));
    assert_eq!(p[0].producer.as_deref(), Some("nextest"));
    assert_eq!(r[0].producer, None, "a name like nextest's is not nextest's");
    p.extend(r);
    let back = slice(&merge_accounts(p, Vec::new(), "run-1"), "m.xml");
    let by: std::collections::BTreeMap<_, _> = back.iter().map(|c| (c.name.as_str(), c.producer.as_deref())).collect();
    assert_eq!(by["t"], Some("nextest"));
    assert_eq!(by["u"], None);
}

#[test]
fn malformed_xml_is_a_loud_error_never_an_empty_green_report() {
    let mut cases = Vec::new();
    let err = parse_document("<testsuite><testcase", "bad.xml", &mut cases).unwrap_err();
    assert!(err.contains("bad.xml"), "{err}");
}
