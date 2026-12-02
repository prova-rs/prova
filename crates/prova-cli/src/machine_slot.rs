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
//! (the way agents build and test mid-edit) take a slot; light cargo and the inner loop do not.
//!
//! With neither named, a host that keeps the house's capacity slots (`ANEMNEZ_CAPACITY_DIR`, else
//! [`HOUSE_DIR`] where it exists: Herald's gates and Horai's sweeps hold them) is joined, so an
//! agent's own run is counted beside them (ergon:E/prova-joins-capacity-slots). A waiter holds a
//! `want-<pid>-<n>` file while it waits, as Herald's takers do, so a soak gives way to it. The wait
//! is bounded (`PROVA_MACHINE_SLOT_WAIT`, else [`WAIT`]); past it the holders are named and the run
//! goes on without a slot, never hangs (rule 4). Every prova marks its children as accounted for
//! (`HELD`), so a nested run never takes a second slot, and a proof's own `prova.bin run` never
//! reaches the host's slots; a row that proves slots names its own directory and clears `HELD`. A process whose caller already holds a slot for it (`PROVA_MACHINE_SLOT_HELD`, which a
//! run sets for its own children) takes none, so nested runs never count twice or deadlock.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Set for a run's children: their slot is already held.
pub(crate) const HELD: &str = "PROVA_MACHINE_SLOT_HELD";
/// The slots directory, when the environment names it (it wins over prova.toml).
pub(crate) const DIR_ENV: &str = "PROVA_MACHINE_SLOTS";
/// The house's capacity slots (Herald's `capacity::DIR`, Horai's `machine_slot::DIR`), joined
/// when the host keeps them and nothing names another directory.
pub(crate) const HOUSE_DIR: &str = "/tmp/anemnez-capacity";
/// The house's override of [`HOUSE_DIR`] (a hermetic test's own directory).
pub(crate) const HOUSE_ENV: &str = "ANEMNEZ_CAPACITY_DIR";
/// How long a run waits for a slot, when the environment names a duration.
pub(crate) const WAIT_ENV: &str = "PROVA_MACHINE_SLOT_WAIT";
/// How long a run waits for a slot before it runs without one: a gate's run is minutes, so a wait
/// past this is a holder that never lets go, said by name.
pub(crate) const WAIT: Duration = Duration::from_secs(30 * 60);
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

fn set(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

/// Whether a caller already holds a slot for this process (`HELD`, set and not empty).
pub(crate) fn held() -> bool {
    set(HELD).is_some()
}

/// Mark this process's children as accounted for: whatever this prova took or didn't, a child never
/// takes a second slot.
pub(crate) fn mark_children() {
    std::env::set_var(HELD, "1");
}

/// The slots directory: `PROVA_MACHINE_SLOTS`, else the project's `[machine] slots`, else the house's
/// (`ANEMNEZ_CAPACITY_DIR`, else [`HOUSE_DIR`] when it exists), else none.
pub(crate) fn dir() -> Option<PathBuf> {
    set(DIR_ENV)
        .map(PathBuf::from)
        .or_else(|| {
            let cwd = std::env::current_dir().ok()?;
            let home = crate::home::find(&cwd).ok()??;
            declared(&std::fs::read_to_string(&home.manifest).ok()?, &home.dir)
        })
        .or_else(|| set(HOUSE_ENV).map(PathBuf::from))
        .or_else(|| Some(PathBuf::from(HOUSE_DIR)).filter(|d| d.is_dir()))
}

/// The wait's bound: `PROVA_MACHINE_SLOT_WAIT` as a duration, else [`WAIT`]; one that doesn't parse is
/// said and the default stands.
fn wait_bound() -> Duration {
    let Some(text) = set(WAIT_ENV) else { return WAIT };
    let text = text.to_string_lossy();
    humantime::parse_duration(&text).unwrap_or_else(|e| {
        eprintln!(
            "prova: {WAIT_ENV}={text} is no duration ({e}); waiting at most {}",
            humantime::format_duration(WAIT)
        );
        WAIT
    })
}

/// Who holds each slot now, as each wrote itself into its file.
pub(crate) fn holders(dir: &Path) -> Vec<String> {
    (0..count(dir))
        .filter_map(|i| std::fs::read_to_string(dir.join(format!("slot-{i}.lock"))).ok())
        .filter_map(|t| t.lines().next().map(str::to_owned))
        .filter(|l| !l.is_empty())
        .collect()
}

/// A waiter's want, held while it waits (`want-<pid>-<n>`, locked), as Herald's takers hold one: a
/// soak sees a run waiting and gives way. Removed when the wait ends; a want left by a dead waiter
/// has a free lock, and readers remove it as they see it.
struct Want {
    _file: File,
    path: PathBuf,
}

impl Want {
    fn hold(dir: &Path) -> std::io::Result<Self> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = dir.join(format!("want-{}-{n}", std::process::id()));
        let file = OpenOptions::new().create(true).truncate(true).write(true).open(&path)?;
        file.lock()?;
        Ok(Self { _file: file, path })
    }
}

impl Drop for Want {
    fn drop(&mut self) {
        drop(std::fs::remove_file(&self.path));
    }
}

/// Take a slot for `who` if this machine has slots and no caller holds one for this process;
/// waits, saying so once and holding a want, while every slot is held, at most the wait's bound.
/// Children are marked as accounted for, whatever was taken.
pub(crate) fn take(who: &str) -> Held {
    if held() {
        return Held { _slot: None };
    }
    let file = dir().and_then(|dir| take_in(&dir, who, wait_bound()));
    mark_children();
    Held { _slot: file }
}

fn take_in(dir: &Path, who: &str, bound: Duration) -> Option<File> {
    let started = std::time::Instant::now();
    let mut want = None;
    loop {
        match try_take(dir, who) {
            Ok(Some(file)) => return Some(file),
            Ok(None) if started.elapsed() >= bound => {
                eprintln!(
                    "prova: no machine slot in {} came free within {}; running without one. Held by: {}",
                    dir.display(),
                    humantime::format_duration(bound),
                    holders(dir).join("; ")
                );
                return None;
            }
            Ok(None) => {
                if want.is_none() {
                    eprintln!(
                        "prova: every machine slot in {} is held; waiting for one, at most {} (held by: {})",
                        dir.display(),
                        humantime::format_duration(bound),
                        holders(dir).join("; ")
                    );
                    want = Some(Want::hold(dir));
                }
                std::thread::sleep(
                    LOOK_AGAIN.min(bound.saturating_sub(started.elapsed())).max(Duration::from_millis(50)),
                );
            }
            Err(e) => {
                eprintln!("prova: machine slots in {} unusable ({e}); running without one", dir.display());
                return None;
            }
        }
    }
}

/// Whether `prova <verb> <args>` is heavy work that waits for a machine slot: `prova run <lane>`
/// (not a listing), and `prova lock … -- cargo <heavy>`. Light cargo and the inner loop never wait.
pub(crate) fn heavy(verb: &str, args: &[String]) -> bool {
    match verb {
        "run" => !args.iter().any(|a| a == "--list"),
        "lock" => wraps_heavy_cargo(args),
        _ => false,
    }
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
        assert!(heavy("run", &["ut".into()]) && !heavy("run", &["--list".into()]));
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
