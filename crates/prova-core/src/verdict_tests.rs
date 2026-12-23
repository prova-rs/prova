use super::*;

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
