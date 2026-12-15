//! The run journal — every settled leaf, written the moment it settles (docs/plans/resume.md).
//!
//! `last-run.json` is written once, at the end, so a run killed at minute seventeen (a daemon
//! restart, a sleep, an OOM) leaves nothing behind but the previous run's record. The journal is the
//! same account written as it happens: a header line naming the run and the tree it ran over, then
//! one line per leaf, then an end line that confirms the tree did not move underneath the run. A
//! killed run leaves a valid prefix, and `--resume` reads it.
//!
//! One file per invocation KEY (the lane, the selection, the thrown switches), under
//! `var/journals/`, so `prova run ut` never overwrites what `prova run all` could resume from. Only
//! an UNNARROWED run keeps one: resume is for lanes, and hashing the tree on every `-k` inner loop
//! would be a tax on the path that must stay instant.

use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::home::Home;
use crate::var;

/// The directory under `var/` holding one journal per invocation key.
const JOURNALS: &str = "journals";

/// One line of a journal. Tagged, so a reader can tell a header from a row without guessing by shape.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Line {
    Header(Header),
    Row(Row),
    /// Written after the last leaf: the tree digest taken again at the end. A journal without one
    /// was killed; one whose `tree` is `None` saw the tree change mid-run.
    End {
        tree: Option<String>,
    },
    /// A source this run rendered from a local checkout (`local = true`): written before the next row,
    /// so a journal killed after the render still says it. A journal with one never lends a resume:
    /// its passes are of code no one pushed (H m/81663).
    Local {
        source: String,
    },
}

/// Who ran, over what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub schema: u32,
    pub run_id: String,
    /// The invocation key, spelled — what `--resume` must match exactly.
    pub key: Vec<String>,
    pub tree: String,
    pub binary: String,
    pub started_at: String,
}

/// One settled leaf, file-qualified, in the record's vocabulary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Row {
    pub path: String,
    /// `passed` | `failed` | `promised` | `skipped` | `reused` | `flaky`.
    pub outcome: String,
    /// For `reused`: the run that executed it. For `flaky`: the run that FAILED it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// For `failed` (and `flaky`, carried from the failure): the failure's first line — what the
    /// flake ledger names when a later run on the same tree passes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_failure: Option<String>,
    /// For `failed`: the failure's typed cause, when it carries one (`infra`: the leaf judged on evidence that never
    /// ran, such as a claim whose cases never had their capacity slot). An infra failure says nothing of the test, so
    /// it lends no failure to the next run's flake check (ergon:E/prova-infra-leaf-never-lends). An older build skips
    /// the key and lends it, as it always did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// How many cases the leaf adopted from a deputy, in the run that executed it: a resume adopts none for it, and
    /// says by this where they are. 0 in a row an older build wrote.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub adopted: u64,
}

/// Whether a count is 0, so it is left unwritten.
#[allow(clippy::trivially_copy_pass_by_ref)] // serde hands it a reference
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// A journal as read back.
#[derive(Debug, Clone)]
pub struct Journal {
    pub header: Header,
    pub rows: Vec<Row>,
    /// `None`: never ended (killed). `Some(None)`: the tree moved during the run.
    pub end: Option<Option<String>>,
    /// The sources the run rendered from local checkouts, in the order it noted them.
    pub local: Vec<String>,
}

impl Journal {
    /// Every pass this journal can lend a resume, keyed by path, valued by the run that executed it.
    /// The LAST row for a path is the verdict: an offered pass that then executed and failed (an
    /// executing leaf depended on it) lends nothing.
    pub fn passes(&self) -> std::collections::BTreeMap<String, String> {
        let mut out = std::collections::BTreeMap::new();
        for r in &self.rows {
            match r.outcome.as_str() {
                "passed" => {
                    out.insert(r.path.clone(), self.header.run_id.clone());
                }
                "reused" => {
                    let from = r.from.clone().unwrap_or_else(|| self.header.run_id.clone());
                    out.insert(r.path.clone(), from);
                }
                _ => {
                    out.remove(&r.path);
                }
            }
        }
        out
    }

    /// How many deputed cases each leaf adopted when it last settled, leaves that adopted none left out.
    pub fn adopted(&self) -> std::collections::BTreeMap<String, u64> {
        let last: std::collections::BTreeMap<_, _> = self.rows.iter().map(|r| (r.path.clone(), r.adopted)).collect();
        last.into_iter().filter(|(_, n)| *n > 0).collect()
    }

    /// Every failure this journal records, keyed by path: the run that failed it and its first
    /// failure line. The LAST row for a path decides, as for `passes`. A `flaky` row counts as a
    /// failure from the run it names: a flake stays a flake for as long as the tree does not change.
    pub fn failures(&self) -> std::collections::BTreeMap<String, (String, Option<String>)> {
        let mut out = std::collections::BTreeMap::new();
        for r in &self.rows {
            match r.outcome.as_str() {
                // An infra failure judged nothing (D's should infra-is-neutral): it lends no failure of its own, and it
                // leaves the path's lending as the row before left it, so a real red before it is still lent.
                "failed" if r.cause.as_deref() == Some(prova_core::ledger::CAUSE_INFRA) => {}
                "failed" => {
                    out.insert(r.path.clone(), (self.header.run_id.clone(), r.first_failure.clone()));
                }
                "flaky" => {
                    let from = r.from.clone().unwrap_or_else(|| self.header.run_id.clone());
                    out.insert(r.path.clone(), (from, r.first_failure.clone()));
                }
                _ => {
                    out.remove(&r.path);
                }
            }
        }
        out
    }
}

/// The file name for a key: a short digest, because a spelled key holds `›`, spaces and slashes.
fn file_for(key: &[String]) -> String {
    let mut hasher = <Sha256 as Digest>::new();
    for part in key {
        hasher.update(part.as_bytes());
        hasher.update([0u8]);
    }
    format!("{}.jsonl", &hex::encode(hasher.finalize())[..16])
}

fn path(home: &Home, key: &[String]) -> PathBuf {
    var::path(home).join(JOURNALS).join(file_for(key))
}

/// A run's identity, `run-<ms>-<node>-<pid>` ([`prova_core::run_id`]): its start in epoch millis, the
/// host's short label and the process, which is unique across hosts sharing a state service and reads
/// as a time to the person who has to find it.
///
/// Unique within a process too: one process can run several times (`prova tests falsify --patch
/// --runs N`), so a run started in the same millisecond as the last takes the next one.
pub fn new_run_id() -> String {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let millis =
        match LAST.fetch_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |last| {
            Some(now.max(last + 1))
        }) {
            Ok(last) | Err(last) => now.max(last + 1),
        };
    prova_core::run_id::new_run_id(millis)
}

/// An open journal. Best-effort by construction, like the record: a verdict never depends on
/// whether its journal could be written, so every write failure is swallowed after the first
/// warning.
pub struct Writer {
    file: Option<std::fs::File>,
    /// The run's local-render account, and how many of its sources are already written.
    local: Option<(prova_core::LocalRenderRegistry, usize)>,
}

impl Writer {
    /// Start the journal for `header.key`, replacing the previous run's.
    pub fn create(home: &Home, header: &Header) -> Writer {
        let file = var::dir(home).ok().and_then(|dir| {
            let dir = dir.join(JOURNALS);
            std::fs::create_dir_all(&dir).ok()?;
            std::fs::File::create(dir.join(file_for(&header.key))).ok()
        });
        let mut w = Writer { file, local: None };
        w.line(&Line::Header(header.clone()));
        w
    }

    /// Write a `local` line for each source the run's account noted since the last row, then every row
    /// after it: a leaf's row lands only once its render was noted, so the marker always precedes it.
    pub fn watching_local(mut self, account: prova_core::LocalRenderRegistry) -> Writer {
        self.local = Some((account, 0));
        self
    }

    pub fn row(&mut self, row: Row) {
        let noted = self.local.as_mut().map(|(account, written)| {
            let all = account.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let new = all[*written..].to_vec();
            *written = all.len();
            new
        });
        for source in noted.unwrap_or_default() {
            self.line(&Line::Local { source });
        }
        self.line(&Line::Row(row));
    }

    pub fn end(&mut self, tree: Option<String>) {
        self.line(&Line::End { tree });
    }

    /// One line, one write: the file is unbuffered, so a line is on disk before the next leaf starts.
    fn line(&mut self, line: &Line) {
        let Some(file) = self.file.as_mut() else { return };
        let Ok(mut text) = serde_json::to_string(line) else { return };
        text.push('\n');
        if let Err(e) = file.write_all(text.as_bytes()) {
            prova_core::errln!("prova: the run journal could not be written ({e}); this run cannot be resumed");
            self.file = None;
        }
    }
}

/// The journal for `key`, if one exists and its header parses. Rows that do not parse end the read
/// there: a line cut by a kill is the one place a partial write can land.
pub fn load(home: &Home, key: &[String]) -> Option<Journal> {
    let text = std::fs::read_to_string(path(home, key)).ok()?;
    let mut lines = text.lines();
    let Ok(Line::Header(header)) = serde_json::from_str(lines.next()?) else {
        return None;
    };
    let mut rows = Vec::new();
    let mut end = None;
    let mut local = Vec::new();
    for raw in lines {
        match serde_json::from_str(raw) {
            Ok(Line::Row(r)) => rows.push(r),
            Ok(Line::End { tree }) => end = Some(tree),
            Ok(Line::Local { source }) => local.push(source),
            Ok(Line::Header(_)) | Err(_) => break,
        }
    }
    Some(Journal { header, rows, end, local })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home_in(tag: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("prova-journal-ut-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home { manifest: dir.join("prova.toml"), dir }
    }

    fn header(key: &str, run: &str) -> Header {
        Header {
            schema: 1,
            run_id: run.into(),
            key: vec![key.into()],
            tree: "jj:abc".into(),
            binary: "bin".into(),
            started_at: "2026-09-22T00:00:00Z".into(),
        }
    }

    fn row(path: &str, outcome: &str, from: Option<&str>) -> Row {
        Row {
            path: path.into(),
            outcome: outcome.into(),
            from: from.map(str::to_string),
            first_failure: None,
            cause: None,
            adopted: 0,
        }
    }

    /// A new run id carries this host's label between its start and its process, `run-<ms>-<node>-<pid>`,
    /// so two hosts' runs in one millisecond with one pid never share a key on a state service; and ids
    /// from one process still go forward.
    #[test]
    fn a_new_run_id_carries_this_hosts_label() {
        let (a, b) = (new_run_id(), new_run_id());
        let parsed = prova_core::run_id::parse(&a).expect("a run id");
        assert_eq!(parsed.node, Some(prova_core::run_id::node_label()), "{a}");
        assert_eq!(parsed.pid, u64::from(std::process::id()), "{a}");
        assert!(prova_core::run_id::parse(&b).expect("a run id").ms > parsed.ms, "{a} then {b}");
    }

    /// Written line by line, read back whole — and a KILLED run (no end line, a torn last line)
    /// still yields every row that landed before the tear.
    #[test]
    fn a_killed_journal_reads_back_its_prefix() {
        let home = home_in("prefix");
        let mut w = Writer::create(&home, &header("all", "run-1"));
        w.row(row("f › a", "passed", None));
        w.row(row("f › b", "failed", None));
        drop(w);
        let p = path(&home, &["all".to_string()]);
        let mut torn = std::fs::read_to_string(&p).unwrap();
        torn.push_str("{\"kind\":\"row\",\"path\":\"f › c\",\"outc");
        std::fs::write(&p, torn).unwrap();

        let j = load(&home, &["all".to_string()]).expect("the header parses");
        assert_eq!(j.header.run_id, "run-1");
        assert_eq!(j.rows.len(), 2, "the torn line is where the read stops");
        assert!(j.end.is_none(), "no end line: the run was killed");
        let _ = std::fs::remove_dir_all(&home.dir);
    }

    /// A pass lends itself to a resume under the run that executed it: this journal's own run for a
    /// `passed`, the ORIGIN for a `reused` — so a resume of a resume still names who ran it.
    #[test]
    fn passes_carry_the_run_that_executed_them() {
        let j = Journal {
            header: header("all", "run-2"),
            rows: vec![
                row("f › a", "passed", None),
                row("f › b", "reused", Some("run-1")),
                row("f › c", "failed", None),
                row("f › d", "skipped", None),
                // Offered as reused, then executed after all — and failed: the later row wins.
                row("f › e", "reused", Some("run-1")),
                row("f › e", "failed", None),
            ],
            end: Some(Some("jj:abc".into())),
            local: Vec::new(),
        };
        let p = j.passes();
        assert_eq!(p.len(), 2, "only passes are lent — a failure always runs again");
        assert!(!p.contains_key("f › e"), "the last row for a path is its verdict");
        assert_eq!(p["f › a"], "run-2");
        assert_eq!(p["f › b"], "run-1");
    }

    /// A failure is lent to the flake check under the run that failed it; a `flaky` row under the
    /// run IT names (the original failure), and a later pass in the same journal clears it.
    #[test]
    fn failures_carry_the_run_that_failed_them() {
        let mut failed = row("f › a", "failed", None);
        failed.first_failure = Some("boom".into());
        let j = Journal {
            header: header("all", "run-2"),
            rows: vec![
                failed,
                row("f › b", "flaky", Some("run-1")),
                row("f › c", "failed", None),
                row("f › c", "passed", None),
            ],
            end: Some(Some("jj:abc".into())),
            local: Vec::new(),
        };
        let f = j.failures();
        assert_eq!(f["f › a"], ("run-2".to_string(), Some("boom".to_string())));
        assert_eq!(f["f › b"].0, "run-1");
        assert!(!f.contains_key("f › c"), "the last row decides");
        assert!(!j.passes().contains_key("f › b"), "a flaky pass is never lent to a resume");
    }

    /// ergon:E/prova-infra-leaf-never-lends: a failure whose cause is infra never judged the test, so it lends no
    /// failure to the next run's flake check, and leaves a real red before it lent (D's should infra-is-neutral). One
    /// with no cause (as an older build wrote it) still lends.
    #[test]
    fn an_infra_failure_lends_nothing() {
        let mut starved = row("f › starved", "failed", None);
        starved.cause = Some(prova_core::ledger::CAUSE_INFRA.into());
        let mut red = row("f › red", "failed", None);
        red.cause = Some("assertion".into());
        let j = Journal {
            header: header("all", "run-2"),
            rows: vec![starved.clone(), red, row("f › old", "failed", None), row("f › real", "failed", None), {
                let mut infra = starved;
                infra.path = "f › real".into();
                infra
            }],
            end: Some(Some("jj:abc".into())),
            local: Vec::new(),
        };
        let f = j.failures();
        assert!(!f.contains_key("f › starved"), "an infra failure lends nothing of its own");
        assert!(f.contains_key("f › red") && f.contains_key("f › old"), "every other failure is lent: {f:?}");
        assert!(f.contains_key("f › real"), "an infra row after a real red leaves the red lent (D's infra-is-neutral)");
    }

    /// Keys never collide on disk: `ut` and `all` each keep their own journal.
    #[test]
    fn each_key_keeps_its_own_journal() {
        let home = home_in("keys");
        let mut all = Writer::create(&home, &header("all", "run-a"));
        all.end(Some("jj:abc".into()));
        let mut ut = Writer::create(&home, &header("ut", "run-u"));
        ut.end(Some("jj:abc".into()));
        assert_eq!(load(&home, &["all".to_string()]).unwrap().header.run_id, "run-a");
        assert_eq!(load(&home, &["ut".to_string()]).unwrap().header.run_id, "run-u");
        let _ = std::fs::remove_dir_all(&home.dir);
    }
}
