//! Input-keyed reuse across hosts (docs/plans/resume.md, "The verdict store"): a leaf this host has
//! no pass for may be carried by a green another host earned under the same key, read from the
//! shared store by key and judged by [`crate::verdict::carryable`] before it is carried.
//!
//! Off by default: a package takes greens only from the writers its `[state] take_verdicts_from`
//! names, and with none named nothing is asked. A key that carries only with its own run's reads
//! (`+reads`) is never carried from another host, which can't say what this host's build read.

use std::collections::{BTreeMap, BTreeSet};

use crate::state_store::{StateStore, VerdictsRead};

/// What reading across hosts came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Across {
    /// Each leaf carried: path → the job that executed its green.
    pub carried: BTreeMap<String, String>,
    /// The leaves asked for and not answered: each executes, its verdict saying why.
    pub unanswered: BTreeSet<String>,
    /// One line for the run's stderr, when the read came to less than an answer.
    pub said: Option<String>,
}

/// The leaves of `keys` (path → key) that a green another host earned carries, from the writers in
/// `take_from`. Leaves in `already`, carried another way, and `+reads` keys are not asked for, and
/// with no writer taken nothing is asked at all.
pub fn carried_across(
    store: &dyn StateStore,
    keys: &BTreeMap<String, String>,
    already: &BTreeSet<String>,
    take_from: &[String],
) -> Across {
    let asked = asked(keys, already, take_from);
    if asked.is_empty() {
        return Across::default();
    }
    let wanted: Vec<String> = asked.values().cloned().collect();
    judged(&asked, store.verdicts(&wanted), take_from)
}

/// The leaves to ask for (path → key), pure: none when no writer is taken.
#[must_use]
pub fn asked(
    keys: &BTreeMap<String, String>,
    already: &BTreeSet<String>,
    take_from: &[String],
) -> BTreeMap<String, String> {
    if take_from.is_empty() {
        return BTreeMap::new();
    }
    keys.iter()
        .filter(|(path, key)| !already.contains(*path) && !key.ends_with(crate::reuse::READS_SUFFIX))
        .map(|(path, key)| (path.clone(), key.clone()))
        .collect()
}

/// What the store's `answer` for `asked` carries, pure: each leaf by the newest record
/// [`crate::verdict::carryable`] takes from a writer in `take_from`, and anything short of an answer
/// said by name.
#[must_use]
pub fn judged(asked: &BTreeMap<String, String>, answer: VerdictsRead, take_from: &[String]) -> Across {
    let mut across = Across::default();
    let takes = |writer: &str| take_from.iter().any(|t| t == writer);
    match answer {
        VerdictsRead::Found(found) => {
            for (path, key) in asked {
                let held = found.get(key).into_iter().flatten();
                if let Some(v) = held.into_iter().find(|v| crate::verdict::carryable(v, key, &takes).is_ok()) {
                    across.carried.insert(path.clone(), v.job.clone());
                }
            }
        }
        VerdictsRead::Unanswered => {
            across.unanswered = asked.keys().cloned().collect();
            across.said = Some(format!(
                "prova: --reuse: the state service did not answer for other hosts' verdicts: the leaves asked for execute ({})",
                asked.len()
            ));
        }
        VerdictsRead::Unimplemented => {
            across.said = Some(
                "prova: --reuse: the state service answers no verdicts read (it predates the call): carried from \
                 this host's passes alone"
                    .into(),
            );
        }
        _ => {
            across.said = Some(
                "prova: --reuse: [state] take_verdicts_from names writers, and no [state] service is asked: carried \
                 from this host's passes alone"
                    .into(),
            );
        }
    }
    across
}

#[cfg(test)]
#[path = "across_tests.rs"]
mod tests;
