//! `[spawns]`: which of the programs a project names each proof file starts, as the run saw it, kept in
//! `.prova/baselines/spawns.json` (docs/design/manifest.md#spawns).
//!
//! The file is the run's own word, never a hand edit: a run writes it, and a run whose record differs from the
//! committed file is red, naming each proof and program and the fix (commit the file the run wrote). A reader that must
//! know what a proof starts (a standard counting proofs that boot a daemon of their own) reads the file at a checkout,
//! with no run of its own.
//!
//! Only a file the run answered for whole is judged: every one of its leaves ran and passed. A file a selection,
//! a switch or reuse left partly unrun, or one with a red or a skip, keeps its committed row, since a part of a
//! proof says nothing of what the whole starts. A program a `Scope.Suite` or `Scope.Run` fixture starts is kept
//! under that fixture (`fixture <name>`), never under whichever file asked for it first. Only the names a project
//! lists are recorded, so a host's shell (`sh`, `cmd`) never makes the file differ by platform.
//!
//! Only a proof's own starts are seen: a program a started program starts (a daemon a Rust row boots under cargo
//! nextest) never is, so a file with no row started none directly, never "nothing here boots one".
//!
//! This module decides, from what is handed in; the watch the run feeds from [`crate::modules`]' one spawn path is
//! at the bottom.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

/// The leaf that says whether the record matches the committed file: the run's own, so no selection reruns it.
pub const ROW: &str = "run ⟶ spawns as committed";

/// Where the record is kept, under the package root.
pub const FILE: &str = ".prova/baselines/spawns.json";

/// The record's shape, so a later reader can refuse one it doesn't know.
pub const SCHEMA: u32 = 1;

/// What a project asks to be recorded: `[spawns] programs`, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spawns {
    pub programs: BTreeSet<String>,
}

/// The committed record: each proof file (package-relative, `/` between parts) or shared fixture, and the listed
/// programs it starts. A file that starts none has no row, so an empty record is "none", and an absent file is
/// "never recorded".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub files: BTreeMap<String, BTreeSet<String>>,
}

/// One way a run's record differs from the committed one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// The run saw `program` started where the committed file doesn't say it.
    Starts { file: String, program: String },
    /// The committed file says `program`, and the run that answered for `file` never saw it started.
    NoLonger { file: String, program: String },
    /// The committed file has a row for a proof that is no longer in the package.
    Gone { file: String },
}

/// A program's name as a record keeps it: the last part of its path, less a Windows `.exe`. Pure.
pub fn program(first: &str) -> String {
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    base.strip_suffix(".exe").unwrap_or(base).to_string()
}

/// The program a shell command line starts first: its first word past assignments and an `env` or `exec` before it,
/// by [`program`]. A pipeline or a `&&` after it is the shell's, unread: a project that must see such a program starts
/// it by argv. Pure.
pub fn of_shell_line(line: &str) -> Option<String> {
    line.split_whitespace().find(|w| !w.contains('=') && *w != "env" && *w != "exec").map(program)
}

/// The record a run leaves and what changed: `seen` for each judged file replaces its committed row (no programs,
/// no row), every other row stands, and a row whose proof `exists` no longer is dropped. Pure.
pub fn judge(
    committed: &Record,
    seen: &BTreeMap<String, BTreeSet<String>>,
    judged: &BTreeSet<String>,
    exists: impl Fn(&str) -> bool,
) -> (Record, Vec<Change>) {
    let mut files = BTreeMap::new();
    let mut changes = Vec::new();
    for (file, programs) in &committed.files {
        if judged.contains(file) {
            continue;
        }
        if file.starts_with("fixture ") || exists(file) {
            files.insert(file.clone(), programs.clone());
        } else {
            changes.push(Change::Gone { file: file.clone() });
        }
    }
    for file in judged {
        let now = seen.get(file).cloned().unwrap_or_default();
        let was = committed.files.get(file).cloned().unwrap_or_default();
        changes.extend(now.difference(&was).map(|p| Change::Starts { file: file.clone(), program: p.clone() }));
        changes.extend(was.difference(&now).map(|p| Change::NoLonger { file: file.clone(), program: p.clone() }));
        if !now.is_empty() {
            files.insert(file.clone(), now);
        }
    }
    changes.sort();
    (Record { schema: SCHEMA, files }, changes)
}

/// The shared fixtures a run judges: none while a file is left partly unrun, since no selection can say what it
/// didn't need; each it saw start a listed program once none is; and, when the run named every proof file, each the
/// committed record has a row for too, so a fixture that no longer starts one says so instead of keeping its row. Pure.
pub fn fixtures_judged(
    committed: &Record,
    seen: &BTreeMap<String, BTreeSet<String>>,
    every_file: bool,
    partial: &BTreeSet<String>,
) -> BTreeSet<String> {
    if !partial.is_empty() {
        return BTreeSet::new();
    }
    let committed = committed.files.keys().filter(|_| every_file);
    seen.keys().chain(committed).filter(|k| k.starts_with("fixture ")).cloned().collect()
}

/// The files a run answered for whole: each with a pass and nothing else, and none of its leaves left unrun. Pure.
pub fn whole(outcomes: &BTreeMap<String, (usize, usize)>, partial: &BTreeSet<String>) -> BTreeSet<String> {
    outcomes
        .iter()
        .filter(|(file, (passed, other))| *passed > 0 && *other == 0 && !partial.contains(*file))
        .map(|(file, _)| file.clone())
        .collect()
}

/// The red row's message: each change, and the fix. `None` when the record holds and its file is there.
pub fn said(changes: &[Change], was_there: bool) -> Option<String> {
    if changes.is_empty() && was_there {
        return None;
    }
    let mut lines = Vec::new();
    if !was_there {
        lines.push(format!("{FILE} isn't committed yet: this run wrote it."));
    }
    if !changes.is_empty() {
        lines.push(format!("{} change(s) from the committed {FILE}:", changes.len()));
    }
    for c in changes {
        lines.push(match c {
            Change::Starts { file, program } => format!("  {file} starts {program}"),
            Change::NoLonger { file, program } => format!("  {file} no longer starts {program}"),
            Change::Gone { file } => format!("  {file} is no longer a proof here"),
        });
    }
    lines.push(format!(
        "The run wrote {FILE} as it saw it. Commit that file: it is the run's own word, never a hand edit."
    ));
    Some(lines.join("\n"))
}

/// `file` relative to `root` with `/` between its parts, or as it was when it isn't under `root`. Pure.
pub fn relative(file: &str, root: &Path) -> String {
    let p = Path::new(file);
    let rel = p.strip_prefix(root).unwrap_or(p);
    rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// Read the committed record: `Ok(None)` when there is none, an error when it is there and can't be read.
///
/// # Errors
/// A file that isn't a record, or one of a later schema.
pub fn load(root: &Path) -> Result<Option<Record>, String> {
    let path = root.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{FILE}: {e}")),
    };
    let record: Record = serde_json::from_str(&text).map_err(|e| format!("{FILE} isn't a spawns record: {e}"))?;
    if record.schema != SCHEMA {
        return Err(format!("{FILE} is schema {}, and this prova reads schema {SCHEMA}: update prova", record.schema));
    }
    Ok(Some(record))
}

/// Write the record whole, sorted, ending in a newline.
///
/// # Errors
/// The file can't be written.
pub fn store(root: &Path, record: &Record) -> Result<(), String> {
    let path = root.join(FILE);
    let text = serde_json::to_string_pretty(record).map_err(|e| e.to_string())? + "\n";
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{FILE}: {e}"))
}

/// What a watched run has seen so far.
#[derive(Debug, Default)]
struct Seen {
    programs: BTreeSet<String>,
    files: BTreeMap<String, BTreeSet<String>>,
}

/// The run being watched, when its project asks: one to a process, as [`crate::leaves`] is.
static WATCHED: Mutex<Option<Arc<Mutex<Seen>>>> = Mutex::new(None);

/// A run watched from its first spawn to [`Watching::ended`].
pub struct Watching {
    seen: Arc<Mutex<Seen>>,
    every_file: bool,
}

/// Watch what this run's proofs start from here on. `every_file`: the run names every proof file the package holds
/// (no paths of its own, no profile's), so a shared fixture it never saw start a program is judged too.
pub fn watch(spawns: &Spawns, every_file: bool) -> Watching {
    let seen = Arc::new(Mutex::new(Seen { programs: spawns.programs.clone(), files: BTreeMap::new() }));
    *WATCHED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&seen));
    Watching { seen, every_file }
}

/// A command is about to start `first` (its argv's first word, or a shell line's): kept under `at` when this run is
/// watched and its project lists the program. `at` is the proof file or shared fixture it runs for; `None` keeps
/// nothing, since a spawn no proof owns can't be said of one.
pub(crate) fn saw(first: &str, at: Option<String>) {
    let Some(at) = at else { return };
    let Some(seen) = WATCHED.lock().unwrap_or_else(PoisonError::into_inner).clone() else { return };
    let name = program(first);
    let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
    if seen.programs.contains(&name) {
        seen.files.entry(at).or_default().insert(name);
    }
}

impl Watching {
    /// The run is over. Judge what it saw against the committed record, write the record when it differs, and say
    /// the red row's message, if it is one. `outcomes` is each proof file's passes and other outcomes, and
    /// `partial` the files a selection, a switch or reuse left partly unrun, both as the run named them.
    pub fn ended(
        self,
        root: &Path,
        outcomes: &BTreeMap<String, (usize, usize)>,
        partial: &BTreeSet<String>,
    ) -> Option<String> {
        *WATCHED.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let seen = std::mem::take(&mut self.seen.lock().unwrap_or_else(PoisonError::into_inner).files);
        let rel = |m: &BTreeMap<String, (usize, usize)>| -> BTreeMap<String, (usize, usize)> {
            let mut out: BTreeMap<String, (usize, usize)> = BTreeMap::new();
            for (f, (p, o)) in m {
                let e = out.entry(relative(f, root)).or_default();
                e.0 += p;
                e.1 += o;
            }
            out
        };
        let partial: BTreeSet<String> = partial.iter().map(|f| relative(f, root)).collect();
        let mut judged = whole(&rel(outcomes), &partial);
        let committed = match load(root) {
            Ok(c) => c,
            Err(why) => return Some(why),
        };
        let was_there = committed.is_some();
        let committed = committed.unwrap_or_default();
        let seen: BTreeMap<String, BTreeSet<String>> = seen
            .into_iter()
            .map(|(f, p)| (if f.starts_with("fixture ") { f } else { relative(&f, root) }, p))
            .collect();
        judged.extend(fixtures_judged(&committed, &seen, self.every_file, &partial));
        let (record, changes) = judge(&committed, &seen, &judged, |f| root.join(f).is_file());
        let red = said(&changes, was_there)?;
        match store(root, &record) {
            Ok(()) => Some(red),
            Err(why) => Some(format!("{red}\n(and the run couldn't write it: {why})")),
        }
    }
}
