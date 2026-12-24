//! A run's own record (docs/design/topologies.md#ps-shows-a-runs-topologies): while a `prova run`
//! has a topology up, `<var>/running/runs/<run-id>.json` says which, since when, and its value as `ps`
//! shows it. Written by the run as each instance starts, comes up and goes down; removed once
//! nothing is up. A killed run leaves it behind, for `ps` to say what the run had up.
//!
//! Only the masked value is kept: nothing attaches to a run's topology, so the raw value has no
//! reader, and a record that held it would be one more copy of whatever credential it carries.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::{create_private, now_secs, Status};
use crate::home::Home;
use crate::var;
use prova_core::topology_log::{TopologyEvent, TopologyLog};

/// One topology instance a run has up.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTopology {
    pub name: String,
    pub status: Status,
    /// Unix seconds when its factory started.
    pub started_at: u64,
    /// Its value as `ps` shows it, masked by the run, whose environment holds the secrets.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub shown: serde_json::Value,
}

/// A run's record: the run, and what it has up, oldest first.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub run_id: String,
    pub pid: u32,
    /// Unix seconds when the run started.
    pub started_at: u64,
    pub topologies: Vec<RunTopology>,
}

/// One file in the runs directory: its run id, from the file name, and what it holds.
pub struct RunEntry {
    pub run_id: String,
    pub record: Result<RunRecord, String>,
}

/// The in-flight runs directory, `<var>/running/runs/`, beside the held records: `<var>/runs/` is
/// where finished runs' records are kept. Resolves without creating anything.
pub fn dir(home: &Home) -> PathBuf {
    var::path(home).join("running").join("runs")
}

pub fn path(home: &Home, run_id: &str) -> PathBuf {
    dir(home).join(format!("{run_id}.json"))
}

pub fn remove(home: &Home, run_id: &str) {
    let _ = std::fs::remove_file(path(home, run_id));
}

/// Every run record, sorted by run id (age order), including the ones that do not parse.
pub fn list(home: &Home) -> Vec<RunEntry> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir(home)) else { return out };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(run_id) = p.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
        let record = std::fs::read_to_string(&p)
            .map_err(|e| format!("{}: {e}", p.display()))
            .and_then(|t| serde_json::from_str::<RunRecord>(&t).map_err(|e| format!("{}: {e}", p.display())));
        out.push(RunEntry { run_id, record });
    }
    out.sort_by(|a, b| a.run_id.cmp(&b.run_id));
    out
}

/// Write `record` atomically, readable by its owner alone: the same discipline as a holder's.
fn write(home: &Home, record: &RunRecord) -> std::io::Result<()> {
    use std::io::Write;
    let d = var::dir(home)?.join("running").join("runs");
    std::fs::create_dir_all(&d)?;
    let text = serde_json::to_string_pretty(record).map_err(std::io::Error::other)?;
    let tmp = d.join(format!(".{}.tmp", record.run_id));
    let _ = std::fs::remove_file(&tmp);
    create_private(&tmp)?.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, path(home, &record.run_id)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The run's side of the topology log: keeps its record in step with what it has up.
pub struct Recorder {
    home: Home,
    run_id: String,
    started_at: u64,
    /// By instance id, so two instances of one name are two rows.
    live: Mutex<BTreeMap<u64, RunTopology>>,
}

impl Recorder {
    pub fn new(home: Home, run_id: String) -> Recorder {
        Recorder { home, run_id, started_at: now_secs(), live: Mutex::new(BTreeMap::new()) }
    }

    /// The run is over: whatever it had up has been reaped, so its record goes.
    pub fn finish(&self) {
        self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
        remove(&self.home, &self.run_id);
    }
}

impl TopologyLog for Recorder {
    fn event(&self, event: TopologyEvent) {
        let mut live = self.live.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match event {
            TopologyEvent::Starting { id, name } => {
                live.insert(
                    id,
                    RunTopology {
                        name,
                        status: Status::Starting,
                        started_at: now_secs(),
                        shown: serde_json::Value::Null,
                    },
                );
            }
            TopologyEvent::Up { id, name, value } => {
                let redactor = prova_core::redact::Redactor::from_env().sparing([name.as_str()]);
                let shown = prova_core::redact::json_value(&value, &redactor);
                let started_at = live.get(&id).map_or_else(now_secs, |t| t.started_at);
                live.insert(id, RunTopology { name, status: Status::Ready, started_at, shown });
            }
            TopologyEvent::Down { id } => {
                live.remove(&id);
            }
        }
        if live.is_empty() {
            remove(&self.home, &self.run_id);
            return;
        }
        let record = RunRecord {
            run_id: self.run_id.clone(),
            pid: std::process::id(),
            started_at: self.started_at,
            topologies: live.values().cloned().collect(),
        };
        if let Err(e) = write(&self.home, &record) {
            prova_core::errln!("prova: could not record what this run has up: {e}");
        }
    }
}
