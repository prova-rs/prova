//! Machine slots: a heavy run waits for one of the machine's N slots before it starts, so the
//! machine's heavy work (several projects' full gates, a release pipeline's gate, a stress run, a
//! service booting) never all lands on its cores and disk at once.
//!
//! The protocol is files, shared with any other program on the machine that honours it (Anemnez's
//! Herald and Fabric do): the slots are `slot-0.lock` … `slot-<N-1>.lock` in one directory, N is
//! the integer in its `slots` file (else 3), a taker holds an exclusive `flock` on any one slot's
//! file for its whole run and writes who it is into it, and the kernel frees the slot when the
//! process ends, however it ends. Nothing to configure for a machine that has no such directory:
//! a project opts in with `[machine] slots = "<dir>"` in prova.toml, or the environment names it
//! (`PROVA_MACHINE_SLOTS`). `prova run <lane>`, `prova stress` and `prova lock … -- cargo <heavy>`
//! (the way agents build and test mid-edit) take a slot; light cargo and the inner loop do not. A process whose caller already holds a slot for it (`PROVA_MACHINE_SLOT_HELD`, which a
//! run sets for its own children) takes none, so nested runs never count twice or deadlock.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Set for a run's children: their slot is already held.
pub(crate) const HELD: &str = "PROVA_MACHINE_SLOT_HELD";
/// The slots directory, when the environment names it (it wins over prova.toml).
pub(crate) const DIR_ENV: &str = "PROVA_MACHINE_SLOTS";
/// Slots when the directory's `slots` file names none.
pub(crate) const DEFAULT_SLOTS: usize = 3;
/// How often a waiting run looks again: a sampling rate, never a budget.
const LOOK_AGAIN: Duration = Duration::from_secs(2);

/// A held slot (or none taken); dropping it frees the slot.
pub(crate) struct Held {
    _slot: Option<File>,
}

/// The slots directory a manifest's text declares (`[machine] slots`), relative paths against `home`.
pub(crate) fn declared(manifest: &str, home: &Path) -> Option<PathBuf> {
    let value: toml::Value = manifest.parse().ok()?;
    let dir = value.get("machine")?.get("slots")?.as_str()?;
    let dir = PathBuf::from(dir);
    Some(if dir.is_absolute() { dir } else { home.join(dir) })
}

fn count(dir: &Path) -> usize {
    std::fs::read_to_string(dir.join("slots")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(DEFAULT_SLOTS).max(1)
}

/// A free slot in `dir` now, naming `who`, or `None` when every slot is held.
pub(crate) fn try_take(dir: &Path, who: &str) -> std::io::Result<Option<File>> {
    std::fs::create_dir_all(dir)?;
    for index in 0..count(dir) {
        let mut file =
            OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("slot-{index}.lock")))?;
        match file.try_lock() {
            Ok(()) => {
                file.set_len(0)?;
                writeln!(file, "{who} pid={}", std::process::id())?;
                return Ok(Some(file));
            }
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(None)
}

/// Take a slot for `who` if this machine has slots and no caller holds one for this process;
/// waits, saying so once, while every slot is held. Children inherit `HELD`.
pub(crate) fn take(who: &str) -> Held {
    if std::env::var_os(HELD).is_some() {
        return Held { _slot: None };
    }
    let dir = std::env::var_os(DIR_ENV).map(PathBuf::from).or_else(|| {
        let cwd = std::env::current_dir().ok()?;
        let home = crate::home::find(&cwd).ok()??;
        declared(&std::fs::read_to_string(&home.manifest).ok()?, &home.dir)
    });
    let Some(dir) = dir else {
        return Held { _slot: None };
    };
    let mut said = false;
    let file = loop {
        match try_take(&dir, who) {
            Ok(Some(file)) => break Some(file),
            Ok(None) => {
                if !said {
                    eprintln!("prova: every machine slot in {} is held; waiting for one", dir.display());
                    said = true;
                }
                std::thread::sleep(LOOK_AGAIN);
            }
            Err(e) => {
                eprintln!("prova: machine slots in {} unusable ({e}); running without one", dir.display());
                break None;
            }
        }
    };
    std::env::set_var(HELD, "1");
    Held { _slot: file }
}

/// Whether `prova <verb> <args>` is heavy work that waits for a machine slot: `prova run <lane>`, and
/// `prova lock … -- cargo <heavy>`. Light cargo and the inner loop never wait, nor does a `prova run` that only
/// answers: a listing, its help, a run's record (`show`), or a lane the manifest doesn't declare, whose refusal is
/// known at once. A caller asking whether a repository has a lane once waited behind every build on the machine to
/// hear that it doesn't.
pub(crate) fn heavy(verb: &str, args: &[String]) -> bool {
    match verb {
        "run" => runs_a_lane(args, lane_undeclared),
        "lock" => wraps_heavy_cargo(args),
        _ => false,
    }
}

/// Whether `prova run <args>` runs a suite, `undeclared` saying whether a lane it names is one the manifest lacks. Pure.
fn runs_a_lane(args: &[String], undeclared: impl Fn(&str) -> bool) -> bool {
    if args.iter().any(|a| a == "--list") {
        return false;
    }
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "show") => false,
        // Another manifest named by flag is the run's to read: never judged here by the one in this directory.
        Some(lane) if !lane.starts_with('-') && !args.iter().any(|a| a.starts_with("--manifest")) => !undeclared(lane),
        _ => true,
    }
}

/// Whether the manifest here reads and declares no such `lane`. One that doesn't read is no answer, so not undeclared.
fn lane_undeclared(lane: &str) -> bool {
    let manifest = || {
        let home = crate::home::find(&std::env::current_dir().ok()?).ok()??;
        std::fs::read_to_string(&home.manifest).ok()?.parse::<toml::Value>().ok()
    };
    manifest().is_some_and(|m| m.get("profiles").and_then(|p| p.get(lane)).is_none())
}

/// Cargo subcommands that compile or run nothing: the only ones `prova lock` runs without a slot.
const LIGHT_CARGO: [&str; 9] =
    ["fmt", "metadata", "tree", "locate-project", "pkgid", "search", "version", "help", "--version"];

/// Whether `prova lock <args>` wraps cargo doing heavy work: the command after `--` is cargo (bare
/// or by path) and its subcommand, after any `+toolchain` and flags, is not one that builds
/// nothing. Every other cargo is heavy by default, so a new subcommand never slips past.
pub(crate) fn wraps_heavy_cargo(args: &[String]) -> bool {
    let Some(at) = args.iter().position(|a| a == "--") else { return false };
    let mut command = args[at + 1..].iter();
    let Some(program) = command.next() else { return false };
    if Path::new(program).file_name().and_then(|n| n.to_str()) != Some("cargo") {
        return false;
    }
    let toolchain_or_flag = |a: &&String| a.starts_with('+') || (a.starts_with('-') && a.as_str() != "--version");
    command.find(|a| !toolchain_or_flag(a)).is_some_and(|sub| !LIGHT_CARGO.contains(&sub.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(cmd: &str) -> bool {
        wraps_heavy_cargo(&cmd.split(' ').map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn a_lock_wrapping_heavy_cargo_takes_a_slot_and_light_cargo_or_anything_else_does_not() {
        assert!(lock("cargo -- cargo nextest run -p cos-daemon --profile prova"));
        assert!(lock("cargo -- /Users/x/.cargo/bin/cargo +nightly build --release"));
        assert!(lock("cargo -- cargo -q clippy --workspace"));
        assert!(lock("cargo -- cargo xtask cosd install"), "an unknown subcommand is heavy by default");
        assert!(!lock("cargo -- cargo fmt --check"));
        assert!(!lock("cargo -- cargo metadata --format-version 1"));
        assert!(!lock("cargo -- cargo --version"));
        assert!(!lock("cargo -- jj st"), "not cargo");
        assert!(!lock("cargo"), "nothing wrapped");
    }

    #[test]
    fn a_run_that_only_answers_takes_no_slot_and_one_that_runs_a_lane_does() {
        let runs = |cmd: &str| {
            let args = cmd.split_whitespace().map(String::from).collect::<Vec<_>>();
            runs_a_lane(&args, |lane| lane == "nope")
        };
        for heavy in ["", "ut", "ut -k orders", "-k orders", "nope --manifest other.toml"] {
            assert!(runs(heavy), "{heavy:?} runs a suite");
        }
        for light in ["--list", "--list --json", "--help", "-h", "show run-1 --format json", "nope", "nope -k orders"] {
            assert!(!runs(light), "{light:?} only answers");
        }
    }

    /// A re-take right after a release, within a short bound, never one try (anemnez-layout LAYOUT.md §3.3, E
    /// m/14323): an flock belongs to the open file description, and a child another thread has caught mid-
    /// `posix_spawn` holds a copy of every fd until its exec closes the CLOEXEC ones, so a slot just dropped may still
    /// be held for that moment. `take` itself waits; only a re-take that looks once can be refused.
    fn retake(dir: &Path, who: &str) -> Option<File> {
        for _ in 0..50 {
            if let Some(file) = try_take(dir, who).unwrap() {
                return Some(file);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    /// The race, named: beside a thread spawning `/usr/bin/true` in a tight loop, a dropped slot re-taken
    /// within the bound is never refused, 1,000 times over. One try was refused about 1 in 50 (anemnez-layout's
    /// row, 11 to 22 of 1,000).
    #[cfg(target_os = "macos")]
    #[test]
    fn a_slot_dropped_beside_a_spawning_thread_is_re_taken_within_a_short_bound() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let dir = std::env::temp_dir().join(format!("prova-slots-spawn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("slots"), "1").unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let spawner = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(mut child) = std::process::Command::new("/usr/bin/true").spawn() {
                        let _ = child.wait();
                    }
                }
            })
        };
        // Stops the spawner when the row ends, a failing one too.
        struct Stop(Arc<AtomicBool>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let _stop = Stop(Arc::clone(&stop));
        let mut held = try_take(&dir, "first").unwrap().expect("a free slot");
        for _ in 0..1_000 {
            drop(held);
            held = retake(&dir, "again").expect("a dropped slot re-taken within the bound");
        }
        stop.store(true, Ordering::Relaxed);
        spawner.join().unwrap();
        drop(held);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_machine_has_n_slots_and_a_dropped_one_is_free_again() {
        let dir = std::env::temp_dir().join(format!("prova-slots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("slots"), "2").unwrap();
        let a = try_take(&dir, "a").unwrap().expect("first");
        let b = try_take(&dir, "b").unwrap().expect("second");
        assert!(try_take(&dir, "c").unwrap().is_none(), "two slots, both held");
        drop(a);
        assert!(retake(&dir, "c").is_some(), "a's slot is free once a lets go");
        drop(b);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_project_declares_its_machine_slots_and_a_relative_dir_is_its_homes() {
        let home = Path::new("/p");
        assert_eq!(declared("[machine]\nslots = \"/tmp/x\"\n", home), Some(PathBuf::from("/tmp/x")));
        assert_eq!(declared("[machine]\nslots = \"s\"\n", home), Some(PathBuf::from("/p/s")));
        assert_eq!(declared("[run]\nproofs = [\"proofs\"]\n", home), None, "no section, no slots");
    }
}
