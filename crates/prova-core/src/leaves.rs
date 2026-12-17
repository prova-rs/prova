//! `[isolation] leaves_nothing`: a run ends only once nothing it started still runs
//! (docs/design/manifest.md#a-run-leaves-nothing-running).
//!
//! A process that outlives its run holds a port, memory or a file-event stream nobody owns: on 2026-12-10 one host
//! carried some thirty test backends up to five days old, each in a process group of its own, so no group kill had
//! reached them.
//!
//! No one fact finds every such process, so a survivor is a live process that any of three does:
//!
//! - **the run's mark**, a variable every child is given and its children inherit, whatever group or session they move
//!   to and whoever their parent becomes. macOS hides the environment of its own programs (`/bin/sleep`, `/bin/sh`), so
//!   there it is not enough alone;
//! - **the process group** Prova made for the child, read when the child ends: those still in it are held by identity,
//!   never by the group's number, which a stranger may be given next;
//! - **its line of descent** from one of those, by the parent the kernel recorded at the fork (macOS), which a reparent
//!   doesn't change.
//!
//! Prova names a survivor and never signals it. This module decides, from a listing handed in; [`host`] reads it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

mod host;
#[cfg(test)]
mod tests;

/// The variable that carries the mark: every run around a process, outermost first, `<run>:<started>` and commas
/// between, so a nested run's leftover is its outer run's too.
pub const MARKS_ENV: &str = "PROVA_RUN_MARKS";

/// The leaf that says what the run left: the run's own, so no test's selection reruns it.
pub const ROW: &str = "run ⟶ leaves nothing running";

/// How long a process may take to end once the last teardown has asked it to.
const SETTLES_WITHIN: Duration = Duration::from_secs(5);
const LOOK_EVERY: Duration = Duration::from_millis(50);

/// What a run may leave: words of a command line (`GradleDaemon`), each with why it may outlive the run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leaves {
    pub may_outlive: BTreeMap<String, String>,
}

/// One live process, as the host read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Proc {
    pub pid: i32,
    /// What tells it from another that is given its pid later.
    pub id: u64,
    /// The [`Proc::id`] of the parent that forked it, where the kernel keeps it.
    pub parent: Option<u64>,
    pub group: i32,
    pub command: String,
    /// Its [`MARKS_ENV`], when it has one this user may read.
    pub marks: Option<String>,
}

/// Which of the run's commands a process is from: an index into [`Known::commands`].
type Started = usize;

/// What a run knows of the processes it started.
#[derive(Debug, Default)]
pub(crate) struct Known {
    run: String,
    commands: Vec<String>,
    /// The groups of the children still held, by pgid: an unreaped leader's pid is given to nobody else.
    groups: HashMap<i32, Option<Started>>,
    /// Those still in a child's group when the child ended, by [`Proc::id`].
    left: HashMap<u64, Option<Started>>,
}

/// A process the run started that still runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Survivor {
    pub pid: i32,
    pub command: String,
    /// The command of the run's it came from, when a fact says.
    pub from: Option<String>,
}

impl Known {
    fn new(run: String) -> Self {
        Known { run, ..Known::default() }
    }

    /// Which command `marks` says started it: `None` when this run isn't among them.
    fn marked(&self, marks: &str) -> Option<Started> {
        marks.split(',').find_map(|m| m.strip_prefix(&self.run)?.strip_prefix(':')?.parse().ok())
    }

    /// Those of `procs` this run started, less what `leaves` lets outlive it.
    pub(crate) fn survivors(&self, procs: &[Proc], leaves: &Leaves) -> Vec<Survivor> {
        let mut ours: HashMap<u64, Option<Started>> = HashMap::new();
        for p in procs {
            let marked = p.marks.as_deref().and_then(|m| self.marked(m));
            let held = self.left.get(&p.id).or_else(|| self.groups.get(&p.group));
            if marked.is_some() || held.is_some() {
                ours.insert(p.id, marked.or(held.copied().flatten()));
            }
        }
        loop {
            let born: Vec<(u64, Option<Started>)> = procs
                .iter()
                .filter(|p| !ours.contains_key(&p.id))
                .filter_map(|p| Some((p.id, *ours.get(&p.parent?)?)))
                .collect();
            if born.is_empty() {
                break;
            }
            ours.extend(born);
        }
        procs
            .iter()
            .filter(|p| !leaves.may_outlive.keys().any(|words| p.command.contains(words.as_str())))
            .filter_map(|p| {
                let from = ours.get(&p.id)?.and_then(|s| self.commands.get(s).cloned());
                Some(Survivor { pid: p.pid, command: p.command.clone(), from })
            })
            .collect()
    }
}

/// What a look at the host comes to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Then {
    /// Some are still ending: look again.
    Look,
    /// Nothing the run started still runs.
    Nothing,
    /// These still ran when the bound passed.
    Left(Vec<Survivor>),
    /// The host wouldn't say, which is never "nothing".
    Unread(String),
}

/// The wait for a run's processes to end: decides from each look, and from the time handed in.
pub(crate) struct Settling {
    until: Instant,
}

impl Settling {
    pub(crate) fn new(now: Instant) -> Self {
        Settling { until: now + SETTLES_WITHIN }
    }

    pub(crate) fn look(&self, found: Result<Vec<Survivor>, String>, now: Instant) -> Then {
        match found {
            Ok(found) if found.is_empty() => Then::Nothing,
            _ if now < self.until => Then::Look,
            Ok(found) => Then::Left(found),
            Err(why) => Then::Unread(why),
        }
    }
}

/// The row's message: what still runs, and what started it.
pub(crate) fn said(left: &[Survivor]) -> String {
    let mut lines = vec![format!("{} process(es) this run started still run after its last teardown:", left.len())];
    for s in left {
        let from = s.from.as_ref().map(|f| format!(", started by `{f}`")).unwrap_or_default();
        lines.push(format!("  pid {}: {}{from}", s.pid, s.command));
    }
    lines.push(
        "prova names them and signals none. Stop each in the fixture that starts it; one that outlives a run by right \
         is named in [isolation.may_outlive], with why."
            .to_string(),
    );
    lines.join("\n")
}

/// The run being watched, when its project asks: one to a process, as [`crate::isolation`] is.
static WATCHED: Mutex<Option<Arc<Mutex<Known>>>> = Mutex::new(None);

fn watched() -> Option<Arc<Mutex<Known>>> {
    WATCHED.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn with<T>(known: &Mutex<Known>, f: impl FnOnce(&mut Known) -> T) -> T {
    f(&mut known.lock().unwrap_or_else(PoisonError::into_inner))
}

/// A run watched from its first child to [`Watching::ended`].
pub(crate) struct Watching {
    known: Arc<Mutex<Known>>,
    leaves: Leaves,
}

/// Watch what a run starts from here on.
pub(crate) fn watch(leaves: &Leaves) -> Watching {
    let known = Arc::new(Mutex::new(Known::new(uuid::Uuid::new_v4().simple().to_string())));
    *WATCHED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&known));
    Watching { known, leaves: leaves.clone() }
}

impl Watching {
    /// The run is over: wait, within a bound, for what it started to end. The message of its red, if it is one.
    pub(crate) fn ended(self) -> Option<String> {
        let settling = Settling::new(Instant::now());
        loop {
            let found = host::processes().map_err(|e| e.to_string());
            let found = found.map(|procs| with(&self.known, |k| k.survivors(&procs, &self.leaves)));
            match settling.look(found, Instant::now()) {
                Then::Look => std::thread::sleep(LOOK_EVERY),
                Then::Nothing => return None,
                Then::Left(left) => return Some(said(&left)),
                Then::Unread(why) => {
                    return Some(format!(
                        "this host's processes couldn't be read, so what the run left isn't known: {why}"
                    ));
                }
            }
        }
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let mut at = WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
        if at.as_ref().is_some_and(|k| Arc::ptr_eq(k, &self.known)) {
            *at = None;
        }
    }
}

/// The marks a child running `command` is given, when the run is watched.
pub(crate) fn mark(command: &str) -> Option<String> {
    let known = watched()?;
    let mark = with(&known, |k| {
        k.commands.push(command.to_string());
        format!("{}:{}", k.run, k.commands.len() - 1)
    });
    Some(match std::env::var(MARKS_ENV) {
        Ok(around) if !around.is_empty() => format!("{around},{mark}"),
        _ => mark,
    })
}

/// The group made for one child, held while the child is.
pub(crate) struct Group {
    known: Arc<Mutex<Known>>,
    pgid: i32,
    /// The [`Proc::id`] of the child that leads it; `None` when it had ended before it could be read.
    leader: Option<u64>,
}

/// Who of `found`, the pid and [`Proc::id`] of each process in the group `pgid`, is still in the group `leader` led.
///
/// The number is the child's pid, and once the child is reaped and its group is empty another may be given it. Whoever
/// is makes a new group only by leading it, so a leader that isn't ours says the whole group is a stranger's.
/// Each pid in the process group `pgid` (live, not zombies), read from the kernel.
pub(crate) fn group_pids(pgid: i32) -> Vec<i32> {
    host::in_group(pgid).into_iter().map(|(pid, _)| pid).collect()
}

pub(crate) fn still_ours(pgid: i32, leader: Option<u64>, found: &[(i32, u64)]) -> Vec<u64> {
    if found.iter().any(|(pid, id)| *pid == pgid && Some(*id) != leader) {
        return Vec::new();
    }
    found.iter().map(|(_, id)| *id).collect()
}

impl Group {
    /// Hold the group `pid` leads, when the run is watched. `marks` is what the child was given.
    pub(crate) fn hold(pid: Option<u32>, marks: Option<&str>) -> Option<Group> {
        let (known, pgid) = (watched()?, i32::try_from(pid?).ok()?);
        with(&known, |k| {
            let from = marks.and_then(|m| k.marked(m));
            k.groups.insert(pgid, from);
        });
        Some(Group { known, pgid, leader: host::id_of(pgid) })
    }
}

impl Drop for Group {
    /// The child is done: whoever is still in its group is held by identity from here, for its number is free to be
    /// another's once the last of them goes.
    fn drop(&mut self) {
        let in_group = still_ours(self.pgid, self.leader, &host::in_group(self.pgid));
        with(&self.known, |k| {
            let from = k.groups.remove(&self.pgid).flatten();
            k.left.extend(in_group.into_iter().map(|id| (id, from)));
        });
    }
}
