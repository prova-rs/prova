//! A plant run as a named job: `prova mcp`'s `run { falsify, patch }` starts a detached
//! `prova tests falsify --patch …` and answers at once with the job's name; `job { name }` asks what
//! became of it, within a bound, as often as it is asked.
//!
//! `<var>/running/<job>.json` is the record, always written whole; `<job>.log` is the child's stdio; and
//! `<job>.lock` is flocked by the child, exclusively, from before its record says `running` until its
//! outcome is in it. The flock is the liveness answer: a record still `running` beside a lock that can
//! be taken belongs to a child that died without an outcome, and is said so by name.
//!
//! The child learns it is a job from [`ENV`] (its record's path), never from a flag. The hand-over has no
//! gap: the starter writes the record (`starting`, with the child's pid) and only then closes the child's
//! stdin, which the child, already holding its lock, waits for before it writes anything.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use super::verdict;

/// The child's hook: the path of the record it keeps. Taken out of the environment before anything runs.
const ENV: &str = "PROVA_JOB";

/// The record's shape; a reader refuses a higher one by name.
const SCHEMA: u32 = 1;

/// How many jobs a package keeps: the oldest ended ones go as a new one starts.
const KEPT_JOBS_MAX: usize = 32;

/// How long a started child may be alive without having taken its lock before it is said never to have begun.
const BEGIN_WITHIN: Duration = Duration::from_secs(60);

/// The pause between two looks at a running job's record, inside the bound `ask` is given.
const ASK_PAUSE: Duration = Duration::from_millis(150);

/// The longest one look takes: `try_lock_settled`'s own bound, so `ask` never starts one it cannot end in time.
const LOOK_MAX: Duration = Duration::from_millis(150);

/// How many settled takes the child makes of its lock: only a reader's moment-long look ever contends it.
const CHILD_TAKES: u32 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    /// Started; the child has not taken its lock yet.
    Starting,
    /// The child holds its lock. It wrote this itself.
    Running,
    /// Ended, with an outcome.
    Done,
}

/// One planted run, as the plant judged it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct JobRun {
    pub run_id: String,
    pub verdict: String,
}

/// What a job left: its exit code, its last line, and the runs the plant judged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Outcome {
    pub exit: u8,
    pub last_line: String,
    #[serde(default)]
    pub runs: Vec<JobRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct JobRecord {
    schema: u32,
    job: String,
    pid: u32,
    /// Unix seconds.
    started: u64,
    argv: Vec<String>,
    state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<Outcome>,
}

/// What became of a job.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Running,
    Done(Outcome),
    /// Its child is gone and left no outcome.
    Died,
}

/// Whether `name` is a job's (`plant-<ms>-<pid>`): in `<var>/running/`, every other record is a topology's.
pub(crate) fn is_name(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("plant-").and_then(|rest| rest.split_once('-')).is_some_and(|(ms, pid)| digits(ms) && digits(pid))
}

pub(crate) fn log_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.log"))
}

fn record_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.json"))
}

fn lock_path(record: &Path) -> PathBuf {
    record.with_extension("lock")
}

/// Write `record` whole at `at`: a reader sees the record before or after, never a part of one.
fn write(at: &Path, record: &JobRecord) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
    let tmp = at.with_file_name(format!(".{}.{}.tmp", record.job, std::process::id()));
    super::journal::write_whole(at, &tmp, &text, None).map_err(|e| format!("the job's record {}: {e}", at.display()))
}

fn load(at: &Path) -> Result<JobRecord, String> {
    let fail = |e: String| format!("the job's record {}: {e}", at.display());
    let text = std::fs::read(at).map_err(|e| fail(e.to_string()))?;
    let record: JobRecord = serde_json::from_slice(&text).map_err(|e| fail(e.to_string()))?;
    if record.schema > SCHEMA {
        return Err(fail(format!("schema {} is newer than this prova reads ({SCHEMA})", record.schema)));
    }
    Ok(record)
}

/// A new job's name and its lock file, whose creation is the reservation of the name.
fn reserve(dir: &Path) -> Result<(String, PathBuf), String> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis();
    for ms in now..now + 1000 {
        let name = format!("plant-{ms}-{}", std::process::id());
        let at = record_path(dir, &name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(lock_path(&at)) {
            Ok(_) => return Ok((name, at)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", lock_path(&at).display())),
        }
    }
    Err(format!("no job name is free in {}", dir.display()))
}

fn remove(dir: &Path, name: &str) {
    let record = record_path(dir, name);
    for path in [lock_path(&record), log_path(dir, name), record] {
        let _ = std::fs::remove_file(path);
    }
}

/// Start `prova <argv>` in `cwd` as a detached job recorded in `dir`, and name it. The child outlives this
/// process; a thread reaps it when it does not.
pub(crate) fn start(dir: &Path, cwd: &Path, argv: Vec<String>) -> Result<String, String> {
    prune(dir);
    let (name, at) = reserve(dir)?;
    let started = spawn(dir, cwd, &name, &at, argv);
    match started {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            Ok(name)
        }
        Err(why) => {
            remove(dir, &name);
            Err(format!("the job could not start: {why}"))
        }
    }
}

fn spawn(dir: &Path, cwd: &Path, name: &str, at: &Path, argv: Vec<String>) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|e| format!("this prova's own path: {e}"))?;
    let mut command = Command::new(exe);
    command.args(&argv).current_dir(cwd).env(ENV, at);
    crate::runstate::detach(&mut command, &log_path(dir, name)).map_err(|e| e.to_string())?;
    let mut child = command.stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    let record = JobRecord {
        schema: SCHEMA,
        job: name.to_string(),
        pid: child.id(),
        started: crate::runstate::now_secs(),
        argv,
        state: State::Starting,
        outcome: None,
    };
    if let Err(why) = write(at, &record) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(why);
    }
    // The record is there: the child, which waits for this, goes on.
    drop(child.stdin.take());
    Ok(child)
}

/// Every job recorded in `dir`, oldest first.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().and_then(|n| n.strip_suffix(".json")).map(str::to_string))
        .filter(|name| is_name(name))
        .collect();
    names.sort();
    names
}

/// Keep the newest [`KEPT_JOBS_MAX`] less the one about to start; a job still running always stays.
fn prune(dir: &Path) {
    let names = names(dir);
    for name in names.iter().rev().skip(KEPT_JOBS_MAX - 1) {
        if matches!(look(&record_path(dir, name)), Ok(Answer::Done(_) | Answer::Died)) {
            remove(dir, name);
        }
    }
}

/// The record as it stands while no child holds the job's lock, or `None` when one does. Read UNDER the
/// lock, so a child that takes it in between is never taken for one that lost it.
fn unheld(at: &Path) -> Result<Option<JobRecord>, String> {
    let lock = lock_path(at);
    let fail = |e: std::io::Error| format!("the job's lock {}: {e}", lock.display());
    let file = File::open(&lock).map_err(fail)?;
    if !prova_core::locks::try_lock_settled(&file, true).map_err(fail)? {
        return Ok(None);
    }
    load(at).map(Some)
}

/// One look at a job.
fn look(at: &Path) -> Result<Answer, String> {
    if let Some(outcome) = load(at)?.outcome {
        return Ok(Answer::Done(outcome));
    }
    let Some(record) = unheld(at)? else { return Ok(Answer::Running) };
    if let Some(outcome) = record.outcome {
        return Ok(Answer::Done(outcome));
    }
    if record.state != State::Starting {
        return Ok(Answer::Died);
    }
    let age = crate::runstate::now_secs().saturating_sub(record.started);
    if age < BEGIN_WITHIN.as_secs() && crate::runstate::is_alive(record.pid) {
        return Ok(Answer::Running);
    }
    // Gone: only a child that took its lock, or ended, since the look above says otherwise.
    Ok(match unheld(at)? {
        None => Answer::Running,
        Some(JobRecord { outcome: Some(outcome), .. }) => Answer::Done(outcome),
        Some(_) => Answer::Died,
    })
}

/// What became of job `name` in `dir`, waiting up to `wait` for it to end. An unknown name is refused,
/// listing the jobs there are.
pub(crate) fn ask(dir: &Path, name: &str, wait: Duration) -> Result<Answer, String> {
    let until = Instant::now() + wait;
    let at = record_path(dir, name);
    if !is_name(name) || !at.is_file() {
        let known = names(dir);
        let known = if known.is_empty() { "none".to_string() } else { known.join(", ") };
        return Err(format!("no job {name:?} in {}; the jobs there: {known}", dir.display()));
    }
    loop {
        let answer = look(&at)?;
        if answer != Answer::Running || Instant::now() + ASK_PAUSE + LOOK_MAX > until {
            return Ok(answer);
        }
        std::thread::sleep(ASK_PAUSE);
    }
}

/// The job this process is, held: its lock, its record, and what the plant said of itself.
struct Live {
    at: PathBuf,
    record: JobRecord,
    said: Option<(String, Vec<JobRun>)>,
    _lock: File,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);

fn live() -> std::sync::MutexGuard<'static, Option<Live>> {
    LIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Take the job at `at`: its lock first, then, once the starter has let go of this process's stdin, its record.
fn take(at: PathBuf) -> Result<Live, String> {
    let lock = lock_path(&at);
    let fail = |e: std::io::Error| format!("the job's lock {}: {e}", lock.display());
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock).map_err(fail)?;
    let mut taken = false;
    for _ in 0..CHILD_TAKES {
        taken = taken || prova_core::locks::try_lock_settled(&file, false).map_err(fail)?;
    }
    if !taken {
        return Err(format!("the job's lock {} is held by another process", lock.display()));
    }
    std::io::stdin().read_to_end(&mut Vec::new()).map_err(|e| format!("the job's stdin: {e}"))?;
    let mut record = load(&at)?;
    record.pid = std::process::id();
    record.state = State::Running;
    write(&at, &record)?;
    Ok(Live { at, record, said: None, _lock: file })
}

/// Run prova's `main`, as the job [`ENV`] names when it names one: held from before anything is read or
/// planted, its outcome recorded as it ends.
pub(crate) fn run(main: impl FnOnce() -> ExitCode) -> ExitCode {
    let Some(at) = std::env::var_os(ENV) else { return main() };
    // This process is the job, and nothing it starts is.
    std::env::remove_var(ENV);
    match take(PathBuf::from(at)) {
        Ok(job) => *live() = Some(job),
        Err(why) => {
            prova_core::errln!("prova: {why}");
            return crate::exit::host();
        }
    }
    let code = main();
    end(crate::exit::number(code));
    code
}

/// What the plant says it left, kept for the job's outcome when this process is one.
pub(super) fn note(line: &str, verdicts: &[verdict::RunVerdict]) {
    if let Some(job) = live().as_mut() {
        let runs =
            verdicts.iter().map(|v| JobRun { run_id: v.run_id.clone(), verdict: v.kind.name().into() }).collect();
        job.said = Some((line.to_string(), runs));
    }
}

/// Record the job's outcome, and let its lock go, when this process is one.
pub(super) fn end(exit: u8) {
    let Some(mut job) = live().take() else { return };
    let (last_line, runs) = job.said.take().unwrap_or_else(|| (last_logged(&job.at), Vec::new()));
    job.record.state = State::Done;
    job.record.outcome = Some(Outcome { exit, last_line, runs });
    if let Err(why) = write(&job.at, &job.record) {
        prova_core::errln!("prova: {why}");
    }
}

/// The last line of the job's log that says anything: what a plant refused before it judged left.
fn last_logged(record: &Path) -> String {
    let text = std::fs::read(record.with_extension("log")).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(name: &str, state: State, outcome: Option<Outcome>) -> JobRecord {
        let argv = vec!["tests".into(), "falsify".into()];
        JobRecord { schema: SCHEMA, job: name.into(), pid: 999_999_999, started: 1, argv, state, outcome }
    }

    fn scratch(tag: &str, name: &str) -> (PathBuf, PathBuf) {
        let dir = crate::plant::test_tree(tag, &[(&format!("{name}.lock"), b"")]);
        let at = record_path(&dir, name);
        (dir, at)
    }

    fn held(at: &Path) -> File {
        let file = File::open(lock_path(at)).unwrap();
        assert!(prova_core::locks::try_lock_exclusive(&file).unwrap());
        file
    }

    /// A reader beside the writer sees one whole record or the other, never a part of one, and no temp file stays.
    #[test]
    fn the_record_is_whole_at_every_moment() {
        let name = "plant-1-1";
        let (dir, at) = scratch("plant-job-whole", name);
        let long = Outcome { exit: 0, last_line: "x".repeat(200_000), runs: vec![] };
        let records = [record(name, State::Running, None), record(name, State::Done, Some(long))];
        write(&at, &records[0]).unwrap();
        let writer = {
            let (at, records) = (at.clone(), records.clone());
            std::thread::spawn(move || (0..60).for_each(|n| write(&at, &records[n % 2]).unwrap()))
        };
        let mut seen = 0;
        while !writer.is_finished() {
            let read = load(&at).unwrap_or_else(|why| panic!("a partial record was visible: {why}"));
            assert!(records.contains(&read), "neither record");
            seen += 1;
        }
        writer.join().unwrap();
        assert!(seen > 0, "nothing was read beside the writer");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert!(!left.iter().any(|n| n.to_string_lossy().ends_with(".tmp")), "{left:?}");
    }

    #[test]
    fn a_running_record_is_believed_only_while_its_child_holds_the_lock() {
        let name = "plant-2-1";
        let (dir, at) = scratch("plant-job-liveness", name);
        let ask = || ask(&dir, name, Duration::ZERO).unwrap();
        write(&at, &record(name, State::Running, None)).unwrap();
        let child = held(&at);
        assert_eq!(ask(), Answer::Running);
        drop(child);
        assert_eq!(ask(), Answer::Died);
        let mut recycled = record(name, State::Running, None);
        (recycled.pid, recycled.started) = (std::process::id(), crate::runstate::now_secs());
        write(&at, &recycled).unwrap();
        assert_eq!(ask(), Answer::Died, "a live process of that pid is no answer");
        let mut young = record(name, State::Starting, None);
        young.started = crate::runstate::now_secs();
        write(&at, &young).unwrap();
        assert_eq!(ask(), Answer::Died, "a child gone before it took its lock");
        young.pid = std::process::id();
        write(&at, &young).unwrap();
        assert_eq!(ask(), Answer::Running, "a child alive, not at its lock yet");
        young.started -= BEGIN_WITHIN.as_secs();
        write(&at, &young).unwrap();
        assert_eq!(ask(), Answer::Died, "a child that never began");
        let outcome = Outcome { exit: 0, last_line: "done".into(), runs: vec![] };
        write(&at, &record(name, State::Done, Some(outcome.clone()))).unwrap();
        for _ in 0..2 {
            assert_eq!(ask(), Answer::Done(outcome.clone()), "read as often as it is asked");
        }
    }

    /// Asked of a job that never ends, the answer comes within the bound, and not at once.
    #[test]
    fn asking_waits_no_longer_than_its_bound() {
        let name = "plant-3-1";
        let (dir, at) = scratch("plant-job-bound", name);
        write(&at, &record(name, State::Running, None)).unwrap();
        let _child = held(&at);
        let began = Instant::now();
        assert_eq!(ask(&dir, name, Duration::from_millis(900)).unwrap(), Answer::Running);
        let took = began.elapsed();
        assert!(took >= Duration::from_millis(300) && took < Duration::from_secs(5), "{took:?}");
    }

    #[test]
    fn only_a_jobs_name_is_one_and_a_new_schema_is_refused() {
        assert!(is_name("plant-1764391234567-4242"));
        for other in ["orders", "plant-", "plant-1", "plant-1-", "plant-a-1", "plant-1-1/../x", "../plant-1-1"] {
            assert!(!is_name(other), "{other}");
        }
        let name = "plant-4-1";
        let (dir, at) = scratch("plant-job-schema", name);
        let mut newer = record(name, State::Running, None);
        newer.schema = SCHEMA + 1;
        write(&at, &newer).unwrap();
        assert!(ask(&dir, name, Duration::ZERO).unwrap_err().contains("newer"));
    }

    #[test]
    fn the_oldest_ended_jobs_go_and_a_running_one_stays() {
        let (dir, oldest) = scratch("plant-job-prune", "plant-1000-1");
        write(&oldest, &record("plant-1000-1", State::Running, None)).unwrap();
        let _child = held(&oldest);
        for n in 1..=KEPT_JOBS_MAX + 3 {
            let name = format!("plant-{}-1", 1000 + n);
            std::fs::write(lock_path(&record_path(&dir, &name)), "").unwrap();
            write(&record_path(&dir, &name), &record(&name, State::Running, None)).unwrap();
        }
        prune(&dir);
        let kept = names(&dir);
        assert_eq!(kept.len(), KEPT_JOBS_MAX, "{kept:?}");
        assert_eq!(kept[0], "plant-1000-1", "still running");
        assert!(!kept.contains(&"plant-1001-1".to_string()));
    }
}
