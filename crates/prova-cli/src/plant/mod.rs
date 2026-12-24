//! `prova tests falsify --patch <diff>`: prove a test CAN fail by planting a defect.
//!
//! A plant owns the tree alone for its life (`owner`), and first runs the selection on it clean: every
//! row must be green there, or the plant is refused, since a row already red proves nothing by staying red.
//!
//! A plant applies a unified diff to the clean working tree (exactly: `patch`), runs the selection
//! under it `--runs` times, each its own run and record, and inverts the verdict through the engine's
//! one falsify inversion (red under the plant is the pass; green is vacuous; a hang is VACUOUS-HANG,
//! never inverted). Then it restores the tree byte for byte. Every planted byte is journaled first
//! (`journal`), under an exclusive flock held for the plant's whole life, so the tree comes back on
//! every exit path: success, failure, a panic unwinding (`Guard`'s drop), SIGINT/SIGTERM/SIGHUP (the
//! guard's watcher), and a SIGKILL or crash (the next prova to start in the tree, `boot`).
//!
//! A planted run's record carries `tree = "<clean fingerprint>+plant:<sha256 of the patch>"`: the
//! clean tree's fingerprint is never its key, so a planted red is no flake of the clean tree, and no
//! resume or reuse ever crosses between them.

/// A plant as a named job (`prova mcp`'s `run { falsify, patch }`).
pub(crate) mod job;
pub(crate) mod journal;
mod owner;
mod patch;
/// What a plant proved, on its runs' records.
pub(crate) mod stamp;
mod verdict;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) use owner::Held;

use crate::home::Home;
use crate::record::Record;

/// What `--patch` asks for (dispatch's `Cli::plant_ask`).
pub(crate) struct Ask {
    pub patch: PathBuf,
    pub runs: usize,
    pub cases: Vec<String>,
}

/// The plant a run executes under, handed to it by the driver (never a flag).
#[derive(Debug, Clone)]
pub(crate) struct PlantRun {
    pub id: String,
    /// The run record's tree: [`planted_tree`], or [`baseline_tree`] for the run before the plant lands.
    pub tree: String,
    /// The run of the clean tree the plant is judged beside: unplanted, its verdicts not inverted.
    pub baseline: bool,
    /// How many cases each account the run loaded held: each run's own.
    pub accounts: prova_core::AccountsRead,
}

/// What one run of a plant left: its record, and the accounts it read.
struct Ran {
    record: Record,
    accounts: verdict::Accounts,
}

/// The markers a plant's runs carry after the clean fingerprint.
const PLANT_MARK: &str = "+plant:";
const BASELINE_MARK: &str = "+baseline:";

/// The tree a run planted with `patch` on the clean tree `clean` records: `<clean>+plant:<sha256>`.
pub(crate) fn planted_tree(clean: &str, patch: &[u8]) -> String {
    format!("{clean}{PLANT_MARK}{}", journal::sha256_hex(patch))
}

/// The tree the clean run before that plant records: the clean bytes, under a plant's own key, so a
/// plant's baseline is never the lane's last run, nor a run anything resumes or pairs a flake with.
fn baseline_tree(clean: &str, patch: &[u8]) -> String {
    format!("{clean}{BASELINE_MARK}{}", journal::sha256_hex(patch))
}

/// Whether a recorded tree is a plant's (its planted runs' or its baseline's), never the clean tree's.
pub(crate) fn is_planted_tree(tree: &str) -> bool {
    tree.contains(PLANT_MARK) || tree.contains(BASELINE_MARK)
}

/// The root of the tree `start` is in, as every plant and run there names it.
fn root_of(start: &Path) -> Option<PathBuf> {
    crate::tree::repo_root(&start.canonicalize().unwrap_or_else(|_| start.to_path_buf()))
}

/// Why nothing may run in `root` now: a live plant (unless this process is that plant's own), or a
/// journal that cannot be restored. A dead run's plant is restored here, saying so by name.
fn refused_by_journal(root: &Path) -> Option<String> {
    match journal::sweep(root) {
        Ok(journal::Found::Clear(restored)) => {
            for id in restored {
                prova_core::errln!("prova: restored plant {id} left by a dead run");
            }
            None
        }
        Ok(journal::Found::Running(id)) if owner::env_id().as_ref() == Some(&id) => None,
        Ok(journal::Found::Running(id)) => Some(format!(
            "a plant is running here: {id} (`prova tests falsify --patch` holds {}); \
             wait for it to finish — its tree is not the tree this command would judge",
            journal::dir(root).join(format!("{id}.json")).display()
        )),
        Err(why) => Some(format!("a plant journal in this tree cannot be restored: {why}")),
    }
}

/// Every prova start, before dispatch: restore any plant a dead run left in this tree, and refuse to
/// run while a live plant holds one. `Some(code)` stops the command. A live plant, or a journal that
/// cannot be restored, is said, and stops every verb but those that read no tree.
pub(crate) fn boot() -> Option<ExitCode> {
    // The reaper sidecar (`prova reap`) never sweeps: it is spawned by a conduct, often the plant's own, and when that
    // plant is killed while the reaper is still starting, its sweep took the dead plant's journal and restored the tree
    // while the reaper's real work, sweeping the plant's process groups, waited. Under load that restore was still
    // running when the next prova looked, so the next prova read the journal as a live plant's and the tree as planted
    // (horai sweep of c084db3a55ef, a_plant_stopped_before_its_end_stamps_nothing). One restorer: the next prova that
    // reads or reports on the tree.
    if std::env::args().nth(1).as_deref() == Some(REAPER_VERB) {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    let root = root_of(&cwd)?;
    if !journal::dir(&root).is_dir() {
        return None;
    }
    let why = refused_by_journal(&root)?;
    prova_core::errln!("prova: {why}");
    let args: Vec<String> = std::env::args().skip(1).collect();
    if reads_no_tree(&args) {
        return None;
    }
    Some(crate::exit::host())
}

/// The reaper sidecar's verb (prova_core::lease spawns `prova reap`): the one verb that never sweeps a plant journal.
const REAPER_VERB: &str = "reap";

/// The verbs that read no tree: teachings, the janitor, the topology records (`ps`, `down`; over MCP
/// `status`, `down`), the host's own setup (`doctor`, `strays`), and `mcp`, which must start beside a
/// plant to be asked what became of it: each of its tools that reads the tree holds it, and is
/// refused, itself.
const READS_NO_TREE: [&str; 10] = ["learn", "skill", "reap", "ps", "down", "job", "status", "mcp", "doctor", "strays"];

/// Whether an invocation answers without judging any tree: one of those verbs, or help or version.
fn reads_no_tree(args: &[String]) -> bool {
    let verb = args.first().is_some_and(|a| READS_NO_TREE.contains(&a.as_str()));
    verb || args.iter().take_while(|a| *a != "--").any(|a| ["-h", "--help", "-V", "--version"].contains(&a.as_str()))
}

/// Hold the tree `start` is in for an ordinary run's life (`owner`): refused by name while a plant
/// holds it, unless this process is that plant's own. No repository, no plant, nothing to hold.
pub(crate) fn hold_for_run(start: &Path) -> Result<Held, String> {
    let Some(root) = root_of(start) else { return Ok(Held::none()) };
    let held = owner::share(&root)?;
    // Held first, so nothing can be planted between this look and the run.
    refused_by_journal(&root).map_or(Ok(held), Err)
}

/// The plant's live journal, shared by the driver and its signal watcher: whoever takes it restores.
struct Guard {
    held: Arc<Mutex<Option<journal::Held>>>,
    done: Arc<AtomicBool>,
}

impl Guard {
    /// Hold `held`, and restore it on a stop signal (then exit 130) or when the guard drops.
    fn arm(held: journal::Held) -> Guard {
        let guard = Guard { held: Arc::new(Mutex::new(Some(held))), done: Arc::new(AtomicBool::new(false)) };
        crate::interrupt::arm();
        let (held, done) = (Arc::clone(&guard.held), Arc::clone(&guard.done));
        std::thread::spawn(move || {
            while !done.load(Ordering::SeqCst) {
                if crate::interrupt::raised() {
                    let taken = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                    let said = taken.map(|h| (h.journal.id.clone(), h.restore()));
                    if let Some((id, restored)) = said {
                        let line = match restored {
                            Ok(()) => format!("plant {id}: stopped by a signal; tree restored"),
                            Err(why) => format!("plant {id}: stopped by a signal; tree NOT restored: {why}"),
                        };
                        prova_core::errln!("prova: {line}");
                        job::note(&line, &[]);
                    }
                    job::end(130);
                    std::process::exit(130);
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });
        guard
    }

    /// Restore now; `Ok` when the tree is back (or already was) and the journal gone.
    fn restore(&self) -> Result<(), String> {
        let taken = self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        taken.map_or(Ok(()), journal::Held::restore)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Err(why) = self.restore() {
            prova_core::errln!("prova: the plant's tree was NOT restored: {why}");
        }
    }
}

/// The invocation a planted run repeats: everything but the plant's own flags.
fn inner_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if ["--patch", "--runs", "--case"].contains(&a.as_str()) {
            it.next();
        } else if !["--patch=", "--runs=", "--case="].iter().any(|p| a.starts_with(p)) {
            out.push(a.clone());
        }
    }
    out
}

/// Why a plant takes no `runs`, or `None`. Each run is kept by id, and `runs/` keeps only the newest: more
/// would prune the plant's own.
pub(crate) fn runs_refused(runs: usize) -> Option<String> {
    let most = crate::record::KEPT_RUNS_MAX;
    (runs > most).then(|| {
        format!(
            "{runs}: at most {most} (prova keeps that many runs by id, and every planted run's id must stay readable)"
        )
    })
}

/// Everything a plant needs before it touches the tree, or the refusal that says why not.
struct Ready {
    root: PathBuf,
    patch: Vec<u8>,
    changes: Vec<patch::Change>,
    /// The clean tree's fingerprint.
    clean: String,
}

fn refuse(code: ExitCode, why: impl std::fmt::Display) -> ExitCode {
    prova_core::errln!("prova: --patch: {why}");
    code
}

/// Read the patch, confirm the tree is clean, fingerprint it and plan every change: nothing written.
fn prepare(ask: &Ask, home: &Home, root: PathBuf, roots: &[PathBuf]) -> Result<Ready, ExitCode> {
    let patch = std::fs::read(&ask.patch)
        .map_err(|e| refuse(crate::exit::config(), format!("cannot read {}: {e}", ask.patch.display())))?;
    if patch.len() > stamp::PATCH_BYTES {
        let most = stamp::PATCH_BYTES;
        return Err(refuse(
            crate::exit::config(),
            format!("{} is larger than {most} bytes: a plant's patch is kept as its evidence", ask.patch.display()),
        ));
    }
    let dirty = crate::tree::dirty_paths(&root).map_err(|why| refuse(crate::exit::host(), why))?;
    if !dirty.is_empty() {
        return Err(refuse(
            crate::exit::config(),
            format!(
                "the working tree is not clean ({}), and a plant restores the tree it found — commit or stash them first",
                dirty.join(", ")
            ),
        ));
    }
    let clean = crate::tree::fingerprint_with(home, roots).map_err(|why| refuse(crate::exit::host(), why))?;
    let changes = plan(ask, &root, &patch)?;
    Ok(Ready { root, patch, changes, clean })
}

fn plan(ask: &Ask, root: &Path, patch: &[u8]) -> Result<Vec<patch::Change>, ExitCode> {
    patch::plan(root, patch).map_err(|why| {
        refuse(crate::exit::config(), format!("{} does not apply, so nothing was planted: {why}", ask.patch.display()))
    })
}

/// `prova tests falsify --patch <diff>`: own the tree, prove the selection green on it, plant, run
/// `--runs` times, restore, and say what it left.
pub(crate) fn drive(
    args: Vec<String>,
    ask: Ask,
    home: &Home,
    roots: &[PathBuf],
    clock: &prova_clock::Clock,
) -> ExitCode {
    match plant_and_judge(args, &ask, home, roots, clock) {
        Ok(code) | Err(code) => code,
    }
}

fn plant_and_judge(
    args: Vec<String>,
    ask: &Ask,
    home: &Home,
    roots: &[PathBuf],
    clock: &prova_clock::Clock,
) -> Result<ExitCode, ExitCode> {
    let root = root_of(&home.dir).ok_or_else(|| {
        refuse(crate::exit::config(), "the package is in no jj or git repository, so there is no clean tree to restore")
    })?;
    let id = journal::new_id();
    // Held through the restore: the guard below is dropped first.
    let _owner = owner::own(&root, &id).map_err(|why| refuse(crate::exit::host(), why))?;
    // This plant's runs, and whatever their rows start, are the tree's owner.
    std::env::set_var(owner::ENV, &id);
    let ready = prepare(ask, home, root, roots)?;
    let args = inner_args(&args);
    let clean = baseline(&args, (ask, home, &id, &ready), clock)?;
    if plan(ask, &ready.root, &ready.patch)? != ready.changes {
        return Err(refuse(
            crate::exit::config(),
            "the files it changes changed during the run of the clean tree, so nothing was planted",
        ));
    }
    let journal = journal::journal_for(&ready.root, &id, &ready.patch, &ready.changes);
    let held = journal::write(&ready.root, journal).map_err(|why| refuse(crate::exit::host(), why))?;
    let journal_path = held.path.display().to_string();
    let guard = Guard::arm(held);
    if let Err(why) = journal::apply(&ready.root, &id, &ready.changes) {
        let restored = guard.restore();
        return Err(refuse(crate::exit::host(), format!("{why} (tree restored: {restored:?})")));
    }
    prova_core::errln!("prova: plant {id}: {} file(s) planted; {} run(s) to judge", ready.changes.len(), ask.runs);
    let plant = PlantRun {
        id: id.clone(),
        tree: planted_tree(&ready.clean, &ready.patch),
        baseline: false,
        accounts: Default::default(),
    };
    let judged = run_all(&args, ask, home, &plant, &clean, clock);
    let restored = guard.restore();
    drop(guard);
    let verdicts = judged.map(|runs| {
        let verdicts = runs.iter().map(|r| r.verdict.clone()).collect();
        if restored.is_ok() {
            stamp_runs(home, &id, &ready, runs, &clean.record);
        }
        verdicts
    });
    Ok(finish(&id, verdicts, &restored, &journal_path))
}

/// Stamp the plant's records with what it proved, now that it is over and its tree is back. A stamp that
/// cannot be written is said: the plant's verdict stands, and its runs prove nothing to a reader.
fn stamp_runs(home: &Home, id: &str, ready: &Ready, runs: Vec<stamp::Judged>, clean: &Record) {
    let stamp = stamp::of(id, journal::sha256_hex(&ready.patch), &ready.changes, &runs, clean);
    if let Err(why) = stamp::write(home, &ready.patch, &stamp, runs) {
        prova_core::errln!("prova: plant {id}: its runs are not stamped, so they are no evidence to a reader: {why}");
    }
}

/// The selection run once on the clean tree, uninverted: what the planted runs are judged beside. Every
/// selected row (and every named case) must be green there, or the plant is refused naming those that
/// are not: a row red before the plant is no proof that the plant turned it red.
fn baseline(
    args: &[String],
    (ask, home, id, ready): (&Ask, &Home, &str, &Ready),
    clock: &prova_clock::Clock,
) -> Result<Ran, ExitCode> {
    prova_core::errln!("prova: plant {id}: running the selection on the clean tree first");
    let args: Vec<String> = args.iter().filter(|a| *a != "--falsify").cloned().collect();
    let plant = PlantRun {
        id: id.into(),
        tree: baseline_tree(&ready.clean, &ready.patch),
        baseline: true,
        accounts: Default::default(),
    };
    let Some(ran) = run_one(&args, home, &plant, clock) else {
        let code = no_verdict_code();
        return Err(refuse(code, "the run of the clean tree left no record (see above), so nothing was planted"));
    };
    let not_green = verdict::not_green(&ran.record, &ask.cases);
    if not_green.is_empty() {
        return Ok(ran);
    }
    Err(refuse(
        crate::exit::config(),
        format!(
            "not green on the clean tree, so nothing was planted (a plant proves only what it turns red): {}",
            not_green.join("; ")
        ),
    ))
}

/// One run of `args` under `plant`, and the record it left: a plant's run is kept by id and never
/// becomes last-run.json, so it is found among the kept runs on its own tree, the one this run added.
fn run_one(args: &[String], home: &Home, plant: &PlantRun, clock: &prova_clock::Clock) -> Option<Ran> {
    let before = crate::record::kept_on_tree(home, &plant.tree);
    let plant = PlantRun { accounts: Default::default(), ..plant.clone() };
    let _ = crate::dispatch::run_planted(args.to_vec(), plant.clone(), clock);
    let after = crate::record::kept_on_tree(home, &plant.tree);
    let record = after.into_iter().find(|(id, _)| !before.contains_key(id)).map(|(_, r)| r)?;
    let accounts = plant.accounts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    Some(Ran { record, accounts })
}

/// The exit of a plant whose run judged nothing: "not now" when horai refused a build admission.
fn no_verdict_code() -> ExitCode {
    if prova_core::admission_refused() {
        ExitCode::from(prova_core::HORAI_NOT_NOW as u8)
    } else {
        crate::exit::config()
    }
}

/// The runs, in order; stops at the first run that left no record of its own.
fn run_all(
    args: &[String],
    ask: &Ask,
    home: &Home,
    plant: &PlantRun,
    clean: &Ran,
    clock: &prova_clock::Clock,
) -> Result<Vec<stamp::Judged>, String> {
    let mut runs = Vec::new();
    for n in 1..=ask.runs {
        let Some(ran) = run_one(args, home, plant, clock) else {
            return Err(format!(
                "run {n} of {} left no planted record (it stopped before judging; see above)",
                ask.runs
            ));
        };
        let emptied = verdict::emptied(&clean.accounts, &ran.accounts);
        let verdict = verdict::judge(&ran.record, &clean.record, &ask.cases).without(emptied);
        runs.push(stamp::Judged { record: ran.record, verdict });
    }
    Ok(runs)
}

/// Print the last line and choose the exit: 0 only when every run was red for every selected row.
fn finish(
    id: &str,
    verdicts: Result<Vec<verdict::RunVerdict>, String>,
    restored: &Result<(), String>,
    journal: &str,
) -> ExitCode {
    let verdicts = match verdicts {
        Ok(v) => v,
        Err(why) => {
            let tail = match restored {
                Ok(()) => "tree restored".to_string(),
                Err(e) => format!("tree NOT restored: {e} (journal kept at {journal})"),
            };
            let line = format!("plant {id}: {why}; {tail}");
            prova_core::outln!("{line}");
            job::note(&line, &[]);
            return if restored.is_ok() { no_verdict_code() } else { crate::exit::host() };
        }
    };
    let line = verdict::last_line(id, &verdicts, restored, journal);
    prova_core::outln!("{line}");
    job::note(&line, &verdicts);
    if restored.is_err() {
        crate::exit::host()
    } else if verdicts.iter().all(|v| v.kind == verdict::Kind::Red) {
        ExitCode::SUCCESS
    } else {
        crate::exit::red()
    }
}

/// A fresh scratch tree holding `files` (path, bytes), under `tag`: the plant's journal and patch rows share it.
#[cfg(test)]
pub(crate) fn test_tree(tag: &str, files: &[(&str, &[u8])]) -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = prova_core::scratch::owned_root(tag).join(n.to_string());
    let _ = std::fs::remove_dir_all(&dir);
    for (p, bytes) in files {
        let path = dir.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_repeated_invocation_drops_only_the_plants_own_flags() {
        let args: Vec<String> =
            ["--falsify", "--patch", "p.diff", "--runs=3", "--node", "a › b", "--case", "x", "--patch=q"]
                .iter()
                .map(|s| s.to_string())
                .collect();
        assert_eq!(inner_args(&args), vec!["--falsify", "--node", "a › b"]);
    }

    #[test]
    fn a_planted_tree_is_never_the_clean_one() {
        assert!(is_planted_tree("git:abc+plant:0123"));
        assert!(is_planted_tree("git:abc+baseline:0123"));
        assert!(!is_planted_tree("git:abc+git:def"), "a [resume] root is not a plant");
    }

    #[test]
    fn only_verbs_that_judge_no_tree_answer_beside_a_broken_journal() {
        let reads = |line: &str| reads_no_tree(&line.split(' ').map(str::to_string).collect::<Vec<_>>());
        for line in ["learn plant", "skill", "reap", "--help", "--version", "tests falsify --help"] {
            assert!(reads(line), "{line}");
        }
        for line in ["tests", "run ut", "", "lock cargo -- tool --help", "-k learn"] {
            assert!(!reads(line), "{line}");
        }
    }
}
