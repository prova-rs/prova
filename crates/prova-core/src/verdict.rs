//! One verdict, as the swarm's verdict store keeps it (docs/plans/resume.md, "The verdict store"),
//! and the one rule a reader applies before carrying it.
//!
//! A verdict says what a leaf answered under one key ([`crate::reuse::key::Key`]): where it was
//! earned (the repo, the stage, the host, the job), whether it executed or was carried and from
//! which job, its outcome, when it started and how long it took, whether the leaf is live, and,
//! when it executed although a green existed, why. The tree it was earned on is recorded, never
//! keyed: a rebase that leaves the key alone still carries.
//!
//! The store attests the writer and signs the record as it appends ([`Verdict::signature`]); Prova
//! verifies neither, trusting its authenticated channel to its own host's store, and only a landing
//! checks the signature (D m/115471).
//!
//! [`carryable`] is the reader's rule, pure: only a green that executed, from a leaf that is not
//! live, written by a principal the reader takes, under the key it asked for. Everything else is
//! refused by name, so a red is never carried and nothing forged lands code.

use serde::{Deserialize, Serialize};

/// The record's schema. A reader refuses a higher one by name.
pub const SCHEMA: u32 = 1;

/// Where in the swarm's flow a verdict was earned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Stage {
    /// A run on a person's or an agent's own checkout.
    Local,
    /// A review's sweep.
    Sweep,
    /// A train's gate.
    Gate,
    /// A release's verify.
    Release,
}

/// Whether the leaf executed, or its verdict was carried from an earlier one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "lowercase")]
#[non_exhaustive]
pub enum Earned {
    /// It ran here.
    Executed,
    /// It was carried: "reused from <job>@<host>".
    Carried {
        /// The job that executed it.
        job: String,
        /// The host that job ran on.
        host: String,
    },
}

/// What the leaf answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Outcome {
    /// Green.
    Passed,
    /// Red.
    Failed,
    /// It did not run to an answer (a skip, a timeout before it began).
    Skipped,
}

/// Why a leaf executed although a green existed for its key: the count of reruns says each apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", rename_all = "kebab-case")]
#[non_exhaustive]
pub enum WhyRan {
    /// The store didn't answer within its bound, so whether a green existed is unknown: the leaf
    /// ran and its verdict was written locally.
    NoStoreAnswer,
    /// The run did not ask to carry (no `--reuse`).
    NotAsked,
    /// The green came from a writer this reader does not take (another host, under the cross-host
    /// switch off, or a principal not in its list).
    NotTaken {
        /// The refusal, as [`Refusal::say`] gives it.
        refusal: String,
    },
}

/// One verdict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// [`SCHEMA`].
    pub schema: u32,
    /// The leaf's file-qualified path.
    pub leaf: String,
    /// Its verdict key.
    pub key: String,
    /// The repository, by name.
    pub repo: String,
    /// Where it was earned.
    pub stage: Stage,
    /// The job that wrote it (a run id, a sweep's or gate's job).
    pub job: String,
    /// The host it was earned on.
    pub host: String,
    /// The tree it was earned on: recorded, never keyed.
    pub tree: String,
    /// Executed here, or carried, from which job.
    pub earned: Earned,
    /// What it answered.
    pub outcome: Outcome,
    /// When it started, RFC 3339.
    pub started: String,
    /// How long it took, in milliseconds.
    pub duration_ms: u64,
    /// Whether the leaf is live (`inputs = { live = … }`): a live verdict is recorded, never carried.
    pub live: bool,
    /// Why it executed although a green existed, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why_ran: Option<WhyRan>,
    /// The principal that wrote it, as the store attested it, never as the writer claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer: Option<String>,
    /// The store's signature over [`Verdict::signed_bytes`], made as it appends with its own product
    /// principal. Prova never makes or checks it: the one check is where a carried verdict would land
    /// code (a gate or a release), so a green appended to the log behind the store's back never lands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl Verdict {
    /// The bytes the store signs: the record encoded without its signature, its fields in their
    /// declared order, so every encoder of this schema gives the same bytes.
    ///
    /// They are a re-encoding, never the stored line (H m/0000000000121806): a reader that lacks a
    /// field a writer set encodes other bytes, and a sound signature fails, closed. So a field added
    /// to this schema is an `Option`, skipped when `None`, and set by no writer until every reader in
    /// service knows it; a field every writer sets comes with a schema bump, which a reader refuses
    /// by name ([`Refusal::Schema`]).
    #[must_use]
    pub fn signed_bytes(&self) -> Vec<u8> {
        let unsigned = Verdict { signature: None, ..self.clone() };
        // A struct of strings, numbers and enums always encodes.
        serde_json::to_vec(&unsigned).unwrap_or_default()
    }
}

/// Why a verdict is not carried: each a reason of its own, said by name.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// A schema newer than this reader's.
    Schema(u32),
    /// Asked for one key, the record is another's (a collision, a hand edit).
    OtherKey,
    /// A red, or a skip: only a green is ever carried.
    NotGreen(Outcome),
    /// The leaf is live.
    Live,
    /// Itself carried: a carry is taken only from the verdict that executed.
    Carried,
    /// No writer was attested.
    Unattested,
    /// The writer is not one this reader takes.
    NotTaken(String),
}

impl Refusal {
    /// The refusal, as a run says it.
    #[must_use]
    pub fn say(&self) -> String {
        match self {
            Refusal::Schema(n) => format!("its schema {n} is newer than this prova's {SCHEMA}: update prova"),
            Refusal::OtherKey => "it is filed under another key".to_string(),
            Refusal::NotGreen(o) => format!("it is {o:?}, and only a green is carried"),
            Refusal::Live => "its leaf is live, and a live verdict is never carried".to_string(),
            Refusal::Carried => "it was itself carried: only the verdict that executed is".to_string(),
            Refusal::Unattested => "no writer was attested for it".to_string(),
            Refusal::NotTaken(w) => format!("its writer {w} is not one this run takes"),
        }
    }
}

/// May `v`, read for `key`, be carried by a reader that takes the writers `takes` admits?
pub fn carryable(v: &Verdict, key: &str, takes: &dyn Fn(&str) -> bool) -> Result<(), Refusal> {
    if v.schema > SCHEMA {
        return Err(Refusal::Schema(v.schema));
    }
    if v.key != key {
        return Err(Refusal::OtherKey);
    }
    if v.outcome != Outcome::Passed {
        return Err(Refusal::NotGreen(v.outcome));
    }
    if v.live {
        return Err(Refusal::Live);
    }
    if v.earned != Earned::Executed {
        return Err(Refusal::Carried);
    }
    let Some(writer) = v.writer.as_deref() else { return Err(Refusal::Unattested) };
    if !takes(writer) {
        return Err(Refusal::NotTaken(writer.to_string()));
    }
    Ok(())
}

/// Append `v` to the store's verdicts, one JSON line: the file store keeps it, and a store with a
/// service also owes it there, read back by value, never lost to an outage.
pub fn append(store: &dyn crate::state_store::StateStore, v: &Verdict) -> crate::state_store::StateResult<()> {
    let mut line = serde_json::to_vec(v).map_err(std::io::Error::other)?;
    line.push(b'\n');
    store.append(crate::state_store::Kind::Verdicts, &line)
}

/// Where and when a run earned its verdicts: the fields every one of them shares.
#[derive(Debug, Clone, Copy)]
pub struct RunAt<'a> {
    /// The repository, by the name the conductor said.
    pub repo: &'a str,
    /// The stage the conductor said.
    pub stage: Stage,
    /// The run's id.
    pub job: &'a str,
    /// This host's name.
    pub host: &'a str,
    /// The tree the run judged.
    pub tree: &'a str,
    /// When the run started, RFC 3339: a leaf's own start is not recorded, its duration is.
    pub started: &'a str,
}

/// The verdicts a run writes, pure: one per leaf it settled that has a key, in path order. A pass
/// executed here is green; a leaf carried here names the run that executed it, and that run's node
/// as its host; every other settling (a red, a flake, an open promise) is no green, so it is never
/// carried. `carried` maps each leaf input-keyed reuse carried to its source run; a leaf with no
/// key, or one carried by same-tree resume, writes none. A leaf in `unanswered` executed because
/// the state service didn't answer for it, so its verdict says [`WhyRan::NoStoreAnswer`].
#[must_use]
pub fn of_run(
    at: &RunAt<'_>,
    keys: &std::collections::BTreeMap<String, String>,
    executed: &std::collections::BTreeMap<String, crate::ledger::Executed>,
    executed_ms: &std::collections::BTreeMap<String, u64>,
    (carried, unanswered): (&std::collections::BTreeMap<String, String>, &std::collections::BTreeSet<String>),
) -> Vec<Verdict> {
    use crate::ledger::Executed as E;
    executed
        .iter()
        .filter_map(|(leaf, how)| {
            let key = keys.get(leaf)?;
            let (outcome, earned) = match how {
                E::Passed => (Outcome::Passed, Earned::Executed),
                E::Reused => {
                    let job = carried.get(leaf)?;
                    let host = crate::run_id::node_of(job).unwrap_or_default().to_string();
                    (Outcome::Passed, Earned::Carried { job: job.clone(), host })
                }
                _ => (Outcome::Failed, Earned::Executed),
            };
            let asked_unanswered = earned == Earned::Executed && unanswered.contains(leaf);
            let why_ran = asked_unanswered.then_some(WhyRan::NoStoreAnswer);
            Some(Verdict {
                schema: SCHEMA,
                leaf: leaf.clone(),
                key: key.clone(),
                repo: at.repo.to_string(),
                stage: at.stage,
                job: at.job.to_string(),
                host: at.host.to_string(),
                tree: at.tree.to_string(),
                earned,
                outcome,
                started: at.started.to_string(),
                duration_ms: executed_ms.get(leaf).copied().unwrap_or(0),
                live: false,
                why_ran,
                writer: None,
                signature: None,
            })
        })
        .collect()
}

/// Every verdict a log holds, oldest first: a line this reader can't read is skipped, never a record.
#[must_use]
pub fn read_log(bytes: &[u8]) -> Vec<Verdict> {
    bytes.split(|b| *b == b'\n').filter_map(|line| serde_json::from_slice(line).ok()).collect()
}

/// What a carried verdict says of its source.
#[must_use]
pub fn reused_from(v: &Verdict) -> String {
    format!("reused from {}@{}", v.job, v.host)
}

#[cfg(test)]
#[path = "verdict_tests.rs"]
mod tests;
