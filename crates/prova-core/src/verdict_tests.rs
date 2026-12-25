use super::*;
use crate::ledger::Executed;
use std::collections::BTreeMap;

fn green() -> Verdict {
    Verdict {
        schema: SCHEMA,
        leaf: "widget › keyed".into(),
        key: "k1".into(),
        repo: "prova".into(),
        stage: Stage::Sweep,
        job: "1798000318382-565a814e1bdc".into(),
        host: "Jimmie-Mac-Studio".into(),
        tree: "8c08448e".into(),
        earned: Earned::Executed,
        outcome: Outcome::Passed,
        started: "2026-12-23T09:00:00Z".into(),
        duration_ms: 412,
        live: false,
        why_ran: None,
        writer: Some("product:horai".into()),
        signature: None,
    }
}

fn takes_horai(w: &str) -> bool {
    w == "product:horai"
}

#[test]
fn a_green_that_executed_from_a_taken_writer_is_carried() {
    assert_eq!(carryable(&green(), "k1", &takes_horai), Ok(()));
    assert_eq!(reused_from(&green()), "reused from 1798000318382-565a814e1bdc@Jimmie-Mac-Studio");
}

/// Each refusal, by name: a red, a skip, a live leaf, a carry, another key, no writer, a writer not
/// taken, a newer schema. None of them is ever carried.
#[test]
fn every_other_verdict_is_refused_by_name() {
    let cases: Vec<(Verdict, &str, Refusal)> = vec![
        (Verdict { outcome: Outcome::Failed, ..green() }, "k1", Refusal::NotGreen(Outcome::Failed)),
        (Verdict { outcome: Outcome::Skipped, ..green() }, "k1", Refusal::NotGreen(Outcome::Skipped)),
        (Verdict { live: true, ..green() }, "k1", Refusal::Live),
        (
            Verdict { earned: Earned::Carried { job: "j0".into(), host: "h0".into() }, ..green() },
            "k1",
            Refusal::Carried,
        ),
        (green(), "k2", Refusal::OtherKey),
        (Verdict { writer: None, ..green() }, "k1", Refusal::Unattested),
        (Verdict { writer: Some("lane:Z".into()), ..green() }, "k1", Refusal::NotTaken("lane:Z".into())),
        (Verdict { schema: SCHEMA + 1, ..green() }, "k1", Refusal::Schema(SCHEMA + 1)),
    ];
    for (v, key, want) in cases {
        let got = carryable(&v, key, &takes_horai).unwrap_err();
        assert_eq!(got, want);
        assert!(!got.say().is_empty());
    }
}

/// A red is refused first, whoever wrote it: no writer makes a red carryable.
#[test]
fn a_red_is_never_carried_whoever_wrote_it() {
    let red = Verdict { outcome: Outcome::Failed, ..green() };
    assert_eq!(carryable(&red, "k1", &|_| true), Err(Refusal::NotGreen(Outcome::Failed)));
}

/// The record reads back as it was written, G's fields by their names.
#[test]
fn the_record_reads_back_by_value() {
    let v = Verdict {
        earned: Earned::Carried { job: "j0".into(), host: "h0".into() },
        why_ran: Some(WhyRan::NotTaken { refusal: "its writer lane:Z is not one this run takes".into() }),
        ..green()
    };
    let text = serde_json::to_string(&v).unwrap();
    for field in [
        "\"leaf\"",
        "\"key\"",
        "\"repo\"",
        "\"stage\":\"sweep\"",
        "\"how\":\"carried\"",
        "\"outcome\":\"passed\"",
        "\"started\"",
        "\"duration_ms\"",
        "\"host\"",
        "\"live\":false",
        "\"why\":\"not-taken\"",
    ] {
        assert!(text.contains(field), "{field} in {text}");
    }
    let back: Verdict = serde_json::from_str(&text).unwrap();
    assert_eq!(back, v);
}

/// The signed bytes are the record without its signature: signing it, or signing it again, never
/// moves them, and any other field does.
#[test]
fn the_signature_covers_the_record_minus_itself() {
    let v = green();
    let signed = Verdict { signature: Some("sig-1".into()), ..green() };
    let resigned = Verdict { signature: Some("sig-2".into()), ..green() };
    assert_eq!(v.signed_bytes(), signed.signed_bytes());
    assert_eq!(signed.signed_bytes(), resigned.signed_bytes());
    assert!(!String::from_utf8(signed.signed_bytes()).unwrap().contains("signature"));
    assert_ne!(
        v.signed_bytes(),
        Verdict { outcome: Outcome::Failed, ..green() }.signed_bytes(),
        "a red is other bytes"
    );
    let back: Verdict = serde_json::from_str(&serde_json::to_string(&signed).unwrap()).unwrap();
    assert_eq!(back.signature.as_deref(), Some("sig-1"), "the signature travels with the record");
}

type ByLeaf<T> = BTreeMap<String, T>;

/// A run's keys, settlings, times and carries, by leaf.
fn run_facts() -> (ByLeaf<String>, ByLeaf<Executed>, ByLeaf<u64>, ByLeaf<String>) {
    let keys = [("a", "ka"), ("b", "kb"), ("c", "kc"), ("d", "kd"), ("e", "ke")]
        .map(|(p, k)| (p.to_string(), k.to_string()))
        .into();
    let executed = [
        ("a", Executed::Passed),
        ("b", Executed::Failed),
        ("c", Executed::Flaky),
        ("d", Executed::Reused),
        ("e", Executed::Promised),
        ("unkeyed", Executed::Passed),
    ]
    .map(|(p, e)| (p.to_string(), e))
    .into();
    let ms = [("a", 7), ("b", 9), ("c", 11), ("e", 3), ("unkeyed", 1)].map(|(p, m)| (p.to_string(), m)).into();
    let carried = [("d".to_string(), "run-1798000000000-mac-mini-m1-4242".to_string())].into();
    (keys, executed, ms, carried)
}

/// A run writes one verdict per keyed leaf it settled, by what the leaf did here: a pass executed,
/// a carry from the job and host that executed it, and every other settling (a red, a flake, an
/// open promise) as no green, so none of them is ever carried. A leaf with no key writes none.
#[test]
fn a_run_writes_one_verdict_per_keyed_leaf() {
    let (keys, executed, ms, carried) = run_facts();
    let at = RunAt {
        repo: "prova",
        stage: Stage::Gate,
        job: "run-1798000999000-mac-studio-7",
        host: "Jimmie-Mac-Studio",
        tree: "8c08448e",
        started: "2026-12-25T10:00:00Z",
    };
    let got = of_run(&at, &keys, &executed, &ms, (&carried, &std::collections::BTreeSet::new()));
    let said: Vec<(&str, &str, Outcome, &Earned, u64)> =
        got.iter().map(|v| (v.leaf.as_str(), v.key.as_str(), v.outcome, &v.earned, v.duration_ms)).collect();
    let carry = Earned::Carried { job: "run-1798000000000-mac-mini-m1-4242".into(), host: "mac-mini-m1".into() };
    assert_eq!(
        said,
        vec![
            ("a", "ka", Outcome::Passed, &Earned::Executed, 7),
            ("b", "kb", Outcome::Failed, &Earned::Executed, 9),
            ("c", "kc", Outcome::Failed, &Earned::Executed, 11),
            ("d", "kd", Outcome::Passed, &carry, 0),
            ("e", "ke", Outcome::Failed, &Earned::Executed, 3),
        ]
    );
    let a = &got[0];
    assert_eq!(
        (a.schema, a.repo.as_str(), a.stage, a.job.as_str(), a.host.as_str(), a.tree.as_str(), a.started.as_str()),
        (SCHEMA, "prova", Stage::Gate, at.job, at.host, "8c08448e", "2026-12-25T10:00:00Z")
    );
    assert!(!a.live && a.why_ran.is_none() && a.writer.is_none() && a.signature.is_none(), "{a:?}");
    // Only the executed green is carryable; the carry and every red are refused.
    let taken = |_: &str| true;
    let attested: Vec<bool> = got
        .iter()
        .map(|v| Verdict { writer: Some("product:prova-state".into()), ..v.clone() })
        .map(|v| carryable(&v, &v.key.clone(), &taken).is_ok())
        .collect();
    assert_eq!(attested, vec![true, false, false, false, false]);
}

/// A leaf the state service didn't answer for executed without knowing whether a green existed
/// elsewhere: its verdict says so, green or red, and every other leaf's says nothing.
#[test]
fn a_leaf_the_store_did_not_answer_for_says_why_it_ran() {
    let (keys, executed, ms, carried) = run_facts();
    let at = RunAt {
        repo: "prova",
        stage: Stage::Sweep,
        job: "run-1798000999000-mac-studio-7",
        host: "Jimmie-Mac-Studio",
        tree: "8c08448e",
        started: "2026-12-25T10:00:00Z",
    };
    let unanswered: std::collections::BTreeSet<String> = ["a".to_string(), "b".to_string()].into();
    let got = of_run(&at, &keys, &executed, &ms, (&carried, &unanswered));
    let why: Vec<(&str, Option<&WhyRan>)> = got.iter().map(|v| (v.leaf.as_str(), v.why_ran.as_ref())).collect();
    let none = Some(&WhyRan::NoStoreAnswer);
    assert_eq!(why, vec![("a", none), ("b", none), ("c", None), ("d", None), ("e", None)]);
}

/// The host a carried verdict names is its source run's node, read from the run id; an id of
/// another shape names none.
#[test]
fn a_run_ids_node_is_read_back() {
    assert_eq!(crate::run_id::node_of("run-1798000000000-mac-mini-m1-4242"), Some("mac-mini-m1"));
    assert_eq!(crate::run_id::node_of("run-1798000000000-studio-7"), Some("studio"));
    for other in
        ["1798000318382-565a814e1bdc", "run-x-studio-7", "run-17-7", "run--studio-7", "run-17-studio-x", "run-17--7"]
    {
        assert_eq!(crate::run_id::node_of(other), None, "{other}");
    }
}
