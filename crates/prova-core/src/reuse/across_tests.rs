use super::*;
use crate::state_store::VerdictsRead;
use crate::verdict::{Earned, Outcome, Stage, Verdict, SCHEMA};

fn green(key: &str, job: &str, writer: &str) -> Verdict {
    Verdict {
        schema: SCHEMA,
        leaf: "w › a".into(),
        key: key.into(),
        repo: "prova".into(),
        stage: Stage::Gate,
        job: job.into(),
        host: "mini".into(),
        tree: "t".into(),
        earned: Earned::Executed,
        outcome: Outcome::Passed,
        started: "2026-12-25T10:00:00Z".into(),
        duration_ms: 1,
        live: false,
        why_ran: None,
        writer: Some(writer.into()),
        signature: None,
    }
}

fn keys(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs.iter().map(|(p, k)| ((*p).to_string(), (*k).to_string())).collect()
}

const TAKEN: &str = "lane:mini";

/// A leaf not carried here is carried by the newest record that is carryable: a red or an untaken
/// writer's green is passed over, never carried, and the next one is judged.
#[test]
fn a_taken_green_from_another_host_is_carried() {
    let found = [
        (
            "ka".to_string(),
            vec![
                Verdict { outcome: Outcome::Failed, ..green("ka", "job-red", TAKEN) },
                green("ka", "job-other", "lane:stranger"),
                green("ka", "job-good", TAKEN),
            ],
        ),
        ("kb".to_string(), vec![green("kb", "job-b", "lane:stranger")]),
    ];
    let got = judged(&keys(&[("a", "ka"), ("b", "kb")]), VerdictsRead::Found(found.into()), &[TAKEN.to_string()]);
    assert_eq!(got.carried, [("a".to_string(), "job-good".to_string())].into());
    assert_eq!(got.said, None);
}

/// Switched off (no writer taken), nothing is asked; a leaf carried another way, and a key that
/// carries only with its own reads, is never asked for.
#[test]
fn off_or_already_carried_asks_nothing() {
    assert!(asked(&keys(&[("a", "ka")]), &BTreeSet::new(), &[]).is_empty());
    let reads = format!("kr{}", crate::reuse::READS_SUFFIX);
    let all = keys(&[("a", "ka"), ("r", &reads), ("c", "kc")]);
    assert_eq!(asked(&all, &["a".to_string()].into(), &[TAKEN.to_string()]), keys(&[("c", "kc")]));
}

/// Unanswered, every leaf runs, said with how many; an older service or no service carries from
/// this host's passes alone, each said by name.
#[test]
fn an_unanswered_or_older_store_carries_nothing_and_says_why() {
    let ask = |answer| judged(&keys(&[("a", "ka"), ("b", "kb")]), answer, &[TAKEN.to_string()]);
    let unanswered = ask(VerdictsRead::Unanswered);
    assert!(unanswered.carried.is_empty());
    assert_eq!(unanswered.unanswered.len(), 2);
    let said = unanswered.said.unwrap_or_default();
    assert!(said.contains("the leaves asked for execute (2)"), "{said}");
    let older = ask(VerdictsRead::Unimplemented);
    assert!(older.carried.is_empty() && older.unanswered.is_empty());
    assert!(older.said.as_deref().is_some_and(|s| s.contains("no verdicts read")), "{:?}", older.said);
    let none = ask(VerdictsRead::NoService);
    assert!(none.said.as_deref().is_some_and(|s| s.contains("no [state] service")), "{:?}", none.said);
}
