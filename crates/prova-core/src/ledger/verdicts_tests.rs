use std::collections::BTreeMap;

use super::*;

fn tagged(rows: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
    rows.iter().map(|(c, keys)| (c.to_string(), keys.iter().map(|k| k.to_string()).collect())).collect()
}

fn executed(rows: &[(&str, Executed)]) -> BTreeMap<String, Executed> {
    rows.iter().map(|(k, e)| (k.to_string(), *e)).collect()
}

/// A claim is proven only when every leaf that spoke for it passed or was reused over its warrant.
#[test]
fn a_claim_is_proven_only_when_every_leaf_for_it_passed() {
    let got = claim_verdicts(
        &tagged(&[("core/a", &["f › one", "f › two"])]),
        &executed(&[("f › one", Executed::Passed), ("f › two", Executed::Reused)]),
        &BTreeMap::new(),
    );
    assert_eq!(got["core/a"].verdict, "proven");
    assert_eq!(got["core/a"].proofs, vec!["f › one", "f › two"]);
    assert!(got["core/a"].red.is_empty() && got["core/a"].unjudged.is_empty());
}

/// One red or flaky leaf makes the claim red, naming each; a flake is never evidence.
#[test]
fn one_red_or_flaky_leaf_makes_it_red_naming_each() {
    let got = claim_verdicts(
        &tagged(&[("core/a", &["f › one", "f › two", "f › three"])]),
        &executed(&[("f › one", Executed::Passed), ("f › two", Executed::Failed), ("f › three", Executed::Flaky)]),
        &BTreeMap::new(),
    );
    assert_eq!(got["core/a"].verdict, "red");
    assert_eq!(got["core/a"].red, vec!["f › three", "f › two"]);
}

/// The worst leaf decides: red over promised over unjudged; a skipped leaf (absent from executed) leaves it
/// unjudged, never proven over the leaves that did run.
#[test]
fn the_worst_leaf_decides_and_a_skip_is_never_a_pass() {
    let got = claim_verdicts(
        &tagged(&[("held", &["a", "b"]), ("partly", &["a", "skipped"]), ("both", &["promised", "failed"])]),
        &executed(&[
            ("a", Executed::Passed),
            ("b", Executed::Promised),
            ("promised", Executed::Promised),
            ("failed", Executed::Failed),
        ]),
        &BTreeMap::new(),
    );
    assert_eq!(got["held"].verdict, "promised");
    assert_eq!(got["held"].promised, vec!["b"]);
    assert_eq!(got["partly"].verdict, "unjudged");
    assert_eq!(got["partly"].unjudged, vec!["skipped"]);
    assert_eq!(got["both"].verdict, "red");
}

#[test]
fn a_claim_tag_names_its_id() {
    assert_eq!(claim_of("claim:core/instance-lock"), Some("core/instance-lock"));
    assert_eq!(claim_of("claim:"), None);
    assert_eq!(claim_of("static"), None);
}

/// Older records have no claims, and an older reader skips the field: an empty map is never written.
#[test]
fn the_field_is_absent_when_no_leaf_speaks_for_a_claim() {
    let got = claim_verdicts(&BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new());
    assert!(got.is_empty());
}

#[test]
fn an_infra_failed_leaf_leaves_it_unjudged_never_red() {
    // H's should infra-leaf-is-not-red: a prova.infra failure (a registry outage) is the environment's, never the
    // claim's, so it is named apart and the claim reads unjudged; a plain failure beside it is still red.
    let infra = Failure {
        message: "registry unreachable".into(),
        cut: None,
        line: None,
        cause: Some(CAUSE_INFRA.into()),
        infra_kind: None,
        attachments: Vec::new(),
    };
    let plain = Failure { cause: None, ..infra.clone() };
    let failures: BTreeMap<String, Failure> =
        [("f › outage".to_string(), infra), ("f › broke".to_string(), plain)].into_iter().collect();
    let got = claim_verdicts(
        &tagged(&[("env/only", &["f › ok", "f › outage"]), ("env/and-red", &["f › outage", "f › broke"])]),
        &executed(&[("f › ok", Executed::Passed), ("f › outage", Executed::Failed), ("f › broke", Executed::Failed)]),
        &failures,
    );
    assert_eq!(got["env/only"].verdict, "unjudged");
    assert_eq!(got["env/only"].infra, vec!["f › outage"]);
    assert!(got["env/only"].red.is_empty(), "an outage is never why a claim is red");
    assert_eq!(got["env/and-red"].verdict, "red", "a real failure beside it still decides");
    assert_eq!(got["env/and-red"].red, vec!["f › broke"]);
}
