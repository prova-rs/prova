//! Each claim's verdict, folded from the run's leaves (R m/83596; ergon:E/record-claims): a leaf tagged
//! `claim:<id>` speaks for that claim, and the record says what the claim came to as a whole, so a reader that
//! judges claims (Herald's verdict facts, ergon:R/verdict-facts) reads one field rather than every leaf's tags.
//!
//! A claim is **proven** only when every leaf that spoke for it passed (or was reused over its warrant); one red
//! or flaky leaf makes it **red**, naming each; an open promise makes it **promised** (red by definition, never
//! evidence); and a leaf that never reached its body (skipped) leaves it **unjudged**, naming each. A leaf that failed
//! by `prova.infra` (its failure's cause [`CAUSE_INFRA`]: the environment's, never the claim's) leaves it unjudged too,
//! named apart in `infra`, so a registry outage never reads as the claim broken (H's should infra-leaf-is-not-red,
//! gate-signals.md#infra-is-junit-error). The order is the verdict's: red over promised over unjudged over proven, so a
//! claim is never read as better than its worst leaf.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Executed, Failure, CAUSE_INFRA};

/// The tag prefix a leaf speaks for a claim by.
pub const CLAIM_TAG: &str = "claim:";

/// What one claim came to in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimVerdict {
    /// `"proven"` | `"red"` | `"promised"` | `"unjudged"`.
    pub verdict: String,
    /// Every leaf that spoke for it, by its record key.
    pub proofs: Vec<String>,
    /// The leaves that failed or flaked: why it is red.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub red: Vec<String>,
    /// The leaves that are open promises.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promised: Vec<String>,
    /// The leaves that never reached their body (skipped), or have no outcome in the record.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unjudged: Vec<String>,
    /// The leaves that failed by `prova.infra`: the environment's, so they leave it unjudged, never red.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub infra: Vec<String>,
}

/// The claim a tag speaks for, when it is a `claim:<id>` tag with an id.
pub fn claim_of(tag: &str) -> Option<&str> {
    tag.strip_prefix(CLAIM_TAG).map(str::trim).filter(|id| !id.is_empty())
}

/// Each claim's verdict: `tagged` maps a claim id to the record keys of the leaves that spoke for it, and `executed`
/// is the record's own account of what each came to, and `failures` its failures' words, whose cause says an infra one. A key it doesn't hold is unjudged: a skipped leaf is named in the
/// record's `skipped`, never in `executed`.
pub fn claim_verdicts(
    tagged: &BTreeMap<String, Vec<String>>,
    executed: &BTreeMap<String, Executed>,
    failures: &BTreeMap<String, Failure>,
) -> BTreeMap<String, ClaimVerdict> {
    let infra_failed = |key: &str| failures.get(key).and_then(|f| f.cause.as_deref()) == Some(CAUSE_INFRA);
    tagged
        .iter()
        .map(|(claim, keys)| {
            let mut proofs = keys.clone();
            proofs.sort();
            proofs.dedup();
            let (mut red, mut promised, mut unjudged, mut infra) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            for key in &proofs {
                match executed.get(key) {
                    Some(Executed::Passed | Executed::Reused) => {}
                    Some(Executed::Failed) if infra_failed(key) => infra.push(key.clone()),
                    Some(Executed::Failed | Executed::Flaky) => red.push(key.clone()),
                    Some(Executed::Promised) => promised.push(key.clone()),
                    None => unjudged.push(key.clone()),
                }
            }
            let verdict = if !red.is_empty() {
                "red"
            } else if !promised.is_empty() {
                "promised"
            } else if !unjudged.is_empty() || !infra.is_empty() || proofs.is_empty() {
                "unjudged"
            } else {
                "proven"
            };
            (claim.clone(), ClaimVerdict { verdict: verdict.into(), proofs, red, promised, unjudged, infra })
        })
        .collect()
}

#[cfg(test)]
#[path = "verdicts_tests.rs"]
mod tests;
