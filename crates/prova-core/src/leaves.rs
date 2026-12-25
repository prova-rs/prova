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
//! Where the project asks (`leaves_nothing`), a survivor is named, and the run is red. Whether it asks or not, the run
//! then ends its line (docs/design/manifest.md#a-run-ends-what-it-started): each survivor is asked to stop, then ended,
//! each signal sent only while its pid is still the process found ([`end`]). A shared server a build starts for the
//! whole host (the compile cache's) is never of the line, and neither is what `[isolation.may_outlive]` names. A run
//! killed before its end leaves its line to its reaper ([`crate::lease`]), and, if that was killed too, to the next run
//! on this host, by its record ([`record`]).
//!
//! This module decides, from a listing handed in; [`host`] reads it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub(crate) mod end;
mod host;
pub(crate) mod record;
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
    /// The words of what may outlive the run, as its reaper is told them.
    outlive: Vec<String>,
}

/// A process the run started that still runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Survivor {
    pub pid: i32,
    /// Its [`Proc::id`], under which alone it is signalled.
    pub id: u64,
    pub command: String,
    /// The command of the run's it came from, when a fact says.
    pub from: Option<String>,
}

impl Known {
    fn new(run: String) -> Self {
        Known { run, ..Known::default() }
    }

    /// What a reaper knows of `run` once its holder is gone: each leased group as `(pgid, its leader's id, who is in it
    /// now)`, held by who of them is still ours ([`still_ours`]), never by the group's number, which a stranger may lead
    /// by now. Pure: the reading is the caller's.
    fn reaped(run: &str, leased: impl IntoIterator<Item = (i32, Option<u64>, Vec<(i32, u64)>)>) -> Known {
        let mut known = Known::new(run.to_string());
        for (pgid, leader, found) in leased {
            known.left.extend(still_ours(pgid, leader, &found).into_iter().map(|id| (id, None)));
        }
        known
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
        // A shared server and all it forked: its children are other builds' compiles, and share the group it was born in.
        let mut shared: HashSet<u64> = procs.iter().filter(|p| shared_server(&p.command)).map(|p| p.id).collect();
        loop {
            let born: Vec<u64> = procs
                .iter()
                .filter(|p| !shared.contains(&p.id) && p.parent.is_some_and(|parent| shared.contains(&parent)))
                .map(|p| p.id)
                .collect();
            if born.is_empty() {
                break;
            }
            shared.extend(born);
        }
        procs
            .iter()
            .filter(|p| !leaves.may_outlive.keys().any(|words| p.command.contains(words.as_str())))
            .filter(|p| !shared.contains(&p.id))
            .filter_map(|p| {
                let from = ours.get(&p.id)?.and_then(|s| self.commands.get(s).cloned());
                Some(Survivor { pid: p.pid, id: p.id, command: p.command.clone(), from })
            })
            .collect()
    }
}

/// The programs a build may start for the whole host, and that outlive it by design: the compile cache's server, which
/// the first wrapped rustc of a build with none running forks, so it descends from that build and is in its group. Every
/// build on the host compiles through it, so it is never one run's to end.
const SHARED_SERVERS: &[&str] = &["sccache"];

/// Whether `command` is one of [`SHARED_SERVERS`], running as the server: the program alone, with no arguments (a
/// client wrapping one compile names the compiler after it, and is the run's).
fn shared_server(command: &str) -> bool {
    let mut words = command.split_whitespace();
    let program = words.next().unwrap_or_default();
    let name = program.rsplit('/').next().unwrap_or(program);
    words.next().is_none() && SHARED_SERVERS.contains(&name)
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
        "Stop each in the fixture that starts it; one that outlives a run by right is named in [isolation.may_outlive], \
         with why."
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
    /// Whether the project asked (`leaves_nothing`): its survivors are then named, and the run is red.
    report: bool,
    /// This run's record ([`record`]), while it is written: removed at its end.
    record: Option<std::path::PathBuf>,
}

/// Where this host's run records are: prova's data dir, so a run in a checkout that is new each time still finds the
/// last one's.
fn records_dir() -> Option<std::path::PathBuf> {
    use crate::layout::SystemLayout as _;
    Some(crate::layout::XdgSystemLayout::new().ok()?.data_dir().join("runs"))
}

/// Watch what a run starts from here on, and end its line when it ends. `leaves`: what the project lets outlive the run
/// when it asks that nothing else does (`leaves_nothing`); `None` when it doesn't ask, and the run's line is ended all
/// the same, said on stderr. A detached run (`prova start`) is never watched, as outliving its invocation is its point.
pub(crate) fn watch(leaves: Option<&Leaves>) -> Option<Watching> {
    if crate::lease::detached() {
        return leaves.map(|l| watching(l.clone(), true, None));
    }
    let dir = records_dir();
    if let Some(dir) = &dir {
        retire(dir);
    }
    let mut watching = watching(leaves.cloned().unwrap_or_default(), leaves.is_some(), None);
    with(&watching.known, |k| k.outlive = watching.leaves.may_outlive.keys().cloned().collect());
    watching.record = dir.and_then(|dir| write_record(&dir, &with(&watching.known, |k| k.run.clone())));
    Some(watching)
}

fn watching(leaves: Leaves, report: bool, record: Option<std::path::PathBuf>) -> Watching {
    let known = Arc::new(Mutex::new(Known::new(uuid::Uuid::new_v4().simple().to_string())));
    *WATCHED.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&known));
    Watching { known, leaves, report, record }
}

/// This run's record in `dir`, written whole: where it was written, or `None` (said) when it couldn't be, for then a
/// killed run's line is its reaper's alone.
fn write_record(dir: &std::path::Path, run: &str) -> Option<std::path::PathBuf> {
    let runner_pid = i32::try_from(std::process::id()).ok()?;
    let (boot, runner_id) = (host::boot()?, host::id_of(runner_pid)?);
    let text = record::Record { run: run.to_string(), boot, runner_pid, runner_id }.text();
    let (at, tmp) = (dir.join(format!("{run}.toml")), dir.join(format!(".{run}.toml.tmp")));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, &at));
    match written {
        Ok(()) => Some(at),
        Err(e) => {
            crate::errln!(
                "prova: this run's record wasn't written to {}: {e}; only its reaper ends what a kill leaves",
                dir.display()
            );
            None
        }
    }
}

/// End the line of each run in `dir` whose record says it never reached its end and whose runner is gone
/// ([`record::prior`]), then remove its record. A record of another boot is removed; a live runner's is left; one that
/// can't be read is said and left.
fn retire(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let boot = host::boot();
    for path in entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "toml")) {
        let read = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| record::Record::parse(&t));
        let read = match read {
            Ok(read) => read,
            Err(why) => {
                crate::errln!("prova: a run record at {} isn't read, so it is left: {why}", path.display());
                continue;
            }
        };
        for key in &read.skipped {
            crate::errln!("prova: a run record at {}: unknown key {key}, skipped", path.display());
        }
        let Some(boot) = boot else { return };
        let r = read.record;
        match record::prior(&r, boot, host::id_of(r.runner_pid)) {
            record::Prior::Live => continue,
            record::Prior::Gone => {}
            record::Prior::Left => {
                let known = Mutex::new(Known::new(r.run.clone()));
                let said = end_line(&known, &Leaves::default());
                if !said.is_empty() {
                    crate::errln!("prova: run {} ended before its end; what it left:\n{said}", r.run);
                }
            }
        }
        let _ = std::fs::remove_file(&path);
    }
}

/// End the line `known` finds, less what `leaves` lets outlive it: TERM, then KILL, each only while its pid is still
/// the process found ([`end::Ending`]). What it came to, said one line each; empty when nothing was left.
pub(crate) fn end_line(known: &Mutex<Known>, leaves: &Leaves) -> String {
    // The host's own reading: the line ends on the system's time, in this process or the reaper's.
    let clock = prova_clock::Clock::system();
    let mut ending = end::Ending::new(clock.now_mono());
    loop {
        let found = host::processes().map_err(|e| e.to_string());
        let found = found.map(|procs| with(known, |k| k.survivors(&procs, leaves)));
        match ending.look(found, clock.now_mono()) {
            end::Then::Signal(acts) => {
                #[cfg(unix)]
                for act in acts {
                    let _ = match act {
                        end::Act::Term { pid, id } => host::signal(pid, id, libc::SIGTERM),
                        end::Act::Kill { pid, id } => host::signal(pid, id, libc::SIGKILL),
                    };
                }
                #[cfg(not(unix))]
                let _ = acts;
                clock.sleep(LOOK_EVERY);
            }
            end::Then::Ended { ended } => return ended_said(&ended, &[], None),
            end::Then::Left { ended, left } => return ended_said(&ended, &left, None),
            end::Then::Unread { ended, why } => return ended_said(&ended, &[], Some(&why)),
        }
    }
}

fn ended_said(ended: &[Survivor], left: &[Survivor], unread: Option<&str>) -> String {
    let line = |s: &Survivor| {
        let from = s.from.as_ref().map(|f| format!(", started by `{f}`")).unwrap_or_default();
        format!("pid {}: {}{from}", s.pid, s.command)
    };
    let mut lines: Vec<String> = ended.iter().map(|s| format!("  ended {}", line(s))).collect();
    lines.extend(left.iter().map(|s| format!("  still running, past KILL: {}", line(s))));
    if let Some(why) = unread {
        lines.push(format!("  the host's processes couldn't be read again, so whether any is left isn't known: {why}"));
    }
    lines.join("\n")
}

impl Watching {
    /// The run is over: wait, within a bound, for what it started to end, then end what is left of its line. The
    /// message of the row's red where the project asked, else `None` (what was ended is said on stderr).
    pub(crate) fn ended(mut self) -> Option<String> {
        let settling = Settling::new(Instant::now());
        let named = loop {
            let found = host::processes().map_err(|e| e.to_string());
            let found = found.map(|procs| with(&self.known, |k| k.survivors(&procs, &self.leaves)));
            match settling.look(found, Instant::now()) {
                Then::Look => std::thread::sleep(LOOK_EVERY),
                Then::Nothing => break None,
                Then::Left(left) => break Some(said(&left)),
                Then::Unread(why) => {
                    break Some(format!(
                        "this host's processes couldn't be read, so what the run left isn't known: {why}"
                    ));
                }
            }
        };
        let ended = if named.is_some() && !crate::lease::detached() {
            end_line(&self.known, &self.leaves)
        } else {
            String::new()
        };
        if let Some(record) = self.record.take() {
            let _ = std::fs::remove_file(record);
        }
        let named =
            named.map(|n| if ended.is_empty() { n } else { format!("{n}\nThe run then ended its line:\n{ended}") });
        if self.report {
            named
        } else {
            if let Some(named) = named {
                crate::errln!("prova: {named}");
            }
            None
        }
    }
}

impl Drop for Watching {
    fn drop(&mut self) {
        let mut at = WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
        if at.as_ref().is_some_and(|k| Arc::ptr_eq(k, &self.known)) {
            *at = None;
        }
        if let Some(record) = self.record.take() {
            let _ = std::fs::remove_file(record);
        }
    }
}

/// This run's mark and what it lets outlive it, while it is watched: what its reaper is told, so a kill that ends prova
/// before its end still ends its line ([`crate::lease`]).
pub(crate) fn watched_run() -> Option<(String, Vec<String>)> {
    let known = watched()?;
    Some(with(&known, |k| (k.run.clone(), k.outlive.clone())))
}

/// The reaper's end of a run prova didn't reach, after a kill: the line of `run`, its children's groups `groups`
/// (each `(pgid, its leader's id)`) included by who in them is still ours, less the commands `outlive` names. What it
/// came to, as [`end_line`] says it.
pub(crate) fn reaper_end(
    run: &str,
    groups: impl IntoIterator<Item = (i32, Option<u64>)>,
    outlive: &[String],
) -> String {
    let known = Known::reaped(run, groups.into_iter().map(|(g, leader)| (g, leader, host::in_group(g))));
    let leaves = Leaves { may_outlive: outlive.iter().map(|w| (w.clone(), String::new())).collect() };
    end_line(&Mutex::new(known), &leaves)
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

/// The [`Proc::id`] of `pid`, read now: what a lease sends with a group, so its reaper holds it by identity.
pub(crate) fn id_of(pid: i32) -> Option<u64> {
    host::id_of(pid)
}

/// Who in group `pgid` is still the one `leader` led, read now ([`still_ours`]): empty for a group gone or a
/// stranger's.
pub(crate) fn ours_in_group(pgid: i32, leader: Option<u64>) -> Vec<u64> {
    still_ours(pgid, leader, &host::in_group(pgid))
}

pub(crate) fn still_ours(pgid: i32, leader: Option<u64>, found: &[(i32, u64)]) -> Vec<u64> {
    if found.iter().any(|(pid, id)| *pid == pgid && Some(*id) != leader) {
        return Vec::new();
    }
    found.iter().map(|(_, id)| *id).collect()
}

impl Group {
    /// The [`Proc::id`] of the child that leads it, as read when it was held.
    pub(crate) fn leader(&self) -> Option<u64> {
        self.leader
    }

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
