//! A run holds its cargo build dir's lease for its whole life (E m/28458, A m/28455).
//!
//! The build volume's sweep (anemnez-ecosystem's `space::strategy`) treats a cargo build dir as busy while its
//! `.space-lease` is flocked, before it even reads cargo's own build locks. Cargo's lock covers only a build: nextest
//! runs the test binaries after cargo has exited, so a dir under a running suite read idle and was deleted under it
//! ("[double-spawn] failed to exec" on hydramq-replication, the Studio, 2026-11-23 22:08Z). So a run that can build
//! takes a SHARED flock on `<build dir>/.space-lease` before it starts and keeps it until the process ends: two runs
//! share it, the sweep's exclusive take fails while either holds it, and a crash lets go with the process. It's the
//! same lease file the sweep reads, never a second one.
//!
//! Best effort and said: a project with no Cargo.toml, or a cargo that can't answer, runs as before, with a line.

use std::fs::File;
use std::path::{Path, PathBuf};

/// The lease file the sweep holds a cargo build dir by (anemnez-ecosystem `space::strategy::LEASE`).
pub(crate) const LEASE: &str = ".space-lease";

/// How long a run waits for the sweep to let go of a dir it is deleting, before it goes on unprotected and says so.
const SWEEP_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// How long a lease may stay held, exclusively and in place at its path, before the holder reads as the dir's producer
/// holding it open (`space::host::open` holds a space's lease for the producer's life) rather than a sweep deleting it:
/// a delete holds the lease only while it renames the dir into its trash, so the lease moves away within this. Only the
/// fallback (ergon:E/opened-is-read-by-value): a lease that says its live holder (`open` or `sweep`, [`holder`]) is
/// read by that, so a sweep stalled past this is never read as an open. A lease with no line (an older writer) or a
/// line whose holder is gone is timed.
const OPENED_AFTER: std::time::Duration = std::time::Duration::from_millis(500);

/// How long `cargo metadata` may take to name the build dir before the run goes on without the lease.
const METADATA_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);

/// How often a bounded wait looks again.
const POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// A held lease, released when dropped or when the process ends.
pub(crate) struct Held {
    _file: Option<File>,
    dir: Option<PathBuf>,
    /// The target dir's lease, when the target is another dir than the build dir: the sweep reclaims a target by its
    /// own `.space-lease` too, and a run's uplifted binaries and the files its tests write there (a census, a junit)
    /// are read later in the same run (ergon:E/census-target-differs-in-sweep: a sweep's target deleted mid-run under
    /// pressure, between a test writing its census and the proof reading it).
    _target: Option<File>,
}

impl Held {
    /// The build dir whose lease this holds, when it holds one: the run's own (D m/34505).
    pub(crate) fn dir(&self) -> Option<String> {
        self._file.as_ref().and(self.dir.as_ref()).map(|d| d.display().to_string())
    }
}

/// The target and build dirs a run here builds into: cargo's resolved pair, settled for this checkout exactly as a run
/// settles them (crate::checkout_dirs), so `prova dirs` and a run never answer two places. None outside a cargo project.
pub(crate) fn settled_dirs() -> Result<Option<(PathBuf, PathBuf)>, String> {
    Ok(cargo_dirs()?.map(|(here, target, build)| crate::checkout_dirs::settle_both(&here, target, build)))
}

/// Hold the build dir's lease for this run, if the run is in a cargo project. Never fails the run.
pub(crate) fn hold() -> Held {
    let dir = match cargo_dirs() {
        // Two checkouts never share a cargo target (crate::checkout_dirs): the dirs cargo resolved are settled for the
        // checkout this run is in before anything builds, and the lease is the settled build dir's.
        Ok(Some((here, target, build))) => crate::checkout_dirs::settle_both(&here, target, build),
        Ok(None) => return Held { _file: None, dir: None, _target: None },
        Err(why) => {
            // Said, never silent (E m/33453): a run with no lease reads to the sweep as an idle dir, so a gate whose
            // binaries vanish mid-run must be able to tell this from the sweep ignoring a held lease.
            prova_core::errln!("prova: the build dir's lease is not held: {why}; the sweep may reclaim it mid-run");
            return Held { _file: None, dir: None, _target: None };
        }
    };
    let (target, build) = dir;
    Held { _target: target_held(&target, &build), ..held_at(build) }
}

/// The target dir's lease, when `target` is another dir than `build` (a split build dir), said as the build dir's is.
fn target_held(target: &Path, build: &Path) -> Option<File> {
    if canonical_or(target) == canonical_or(build) {
        return None;
    }
    match take(target, SWEEP_WAIT, Some(OPENED_AFTER)) {
        Ok(Take::Held(file)) => {
            prova_core::errln!("prova: holding the target dir's lease at {}", target.join(LEASE).display());
            Some(file)
        }
        Ok(Take::Opened) => {
            // Herald's gate at 9fc0efc (and every main since 20ff71d): the gate opens its warm target as a space, and
            // `space::host::open` holds the lease exclusively for the gate's life. Waiting on it held every prova in
            // the gate, nested ones too, for SWEEP_WAIT, so proofs with a 60 s bound timed out.
            prova_core::errln!(
                "prova: the target dir {} is held open by its producer (its lease says so, or, with no line, stayed in \
                 place, held, for {}ms): no sweep can delete it while it's open, so this run goes on without its own \
                 lease on it",
                target.display(),
                OPENED_AFTER.as_millis()
            );
            None
        }
        Err(e) => {
            prova_core::errln!(
                "prova: the target dir's lease ({}) could not be held: {e}; the sweep may reclaim it mid-run",
                target.display()
            );
            None
        }
    }
}

/// `p` canonical when it reads, else as spelled.
fn canonical_or(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// [`hold`] once the build dir is known: the lease of `dir`, held for this run alone, and naming `dir` only when held.
fn held_at(dir: PathBuf) -> Held {
    match hold_at(&dir) {
        Ok(file) => {
            // Said once, with the path (L m/33465): the sweep honours a held lease, so a gate that loses its binaries
            // mid-run reads here whether this run held the dir the sweep deleted, by value.
            prova_core::errln!("prova: holding the build dir's lease at {}", dir.join(LEASE).display());
            Held { _file: Some(file), dir: Some(dir), _target: None }
        }
        Err(e) => {
            prova_core::errln!(
                "prova: the build dir's lease ({}) could not be held: {e}; the sweep may reclaim it mid-run",
                dir.display()
            );
            Held { _file: None, dir: None, _target: None }
        }
    }
}

/// Take a shared flock on `<dir>/.space-lease`, waiting while the sweep holds it (it's deleting this dir now).
pub(crate) fn hold_at(dir: &Path) -> std::io::Result<File> {
    hold_within(dir, SWEEP_WAIT)
}

/// [`hold_at`] with its bound handed in, so a row can prove the wait ends.
///
/// A granted lock counts only while the lease file it's on is still the one at `<dir>/.space-lease` (L m/34435): the
/// sweep holds the lease exclusively while it renames the dir into its trash, so a run that waited on the old fd is
/// granted its lock on the TRASHED file, while cargo recreates `<dir>` with a lease nobody holds, and every later round
/// takes it and deletes the dir under the run. So each round opens the path afresh, and a lock whose file is no longer
/// the path's is dropped and taken again, all within `wait`.
fn hold_within(dir: &Path, wait: std::time::Duration) -> std::io::Result<File> {
    match take(dir, wait, None)? {
        Take::Held(file) => Ok(file),
        // Unreached: with no `opened_after`, a lease held in place is waited out to `wait`.
        Take::Opened => Err(std::io::Error::other("held open by its producer")),
    }
}

/// What a take of a lease came to.
enum Take {
    /// The lease, shared, at the path.
    Held(File),
    /// Held exclusively and in place for `opened_after`: the dir's producer holds it open, and no delete can take it.
    Opened,
}

/// [`hold_within`], and with `opened_after`, a lease held in place (the same file at the path) that long reads as
/// [`Take::Opened`] rather than being waited out to `wait`.
fn take(dir: &Path, wait: std::time::Duration, opened_after: Option<std::time::Duration>) -> std::io::Result<Take> {
    let started = std::time::Instant::now();
    let mut waiting = false;
    // The held file at the path, since when it has been seen held there, and what its lease said at the last look.
    let mut held_since: Option<(FileId, std::time::Instant, Option<Holder>)> = None;
    loop {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(LEASE);
        #[cfg(test)]
        tests::before_open(dir);
        let file = match std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&path) {
            Ok(file) => file,
            // The sweep moved the dir away between its making and this open: the next round makes it again, within
            // the same bound, never an error the run stops on. It pauses as every round does, so a dir moved over and
            // over is looked at once a POLL, never spun on until `wait`.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && started.elapsed() < wait => {
                std::thread::sleep(POLL);
                continue;
            }
            Err(e) => return Err(e),
        };
        match file.try_lock_shared() {
            Ok(()) if is_the_path(&file, &path) => return Ok(Take::Held(file)),
            Ok(()) => prova_core::errln!(
                "prova: the lease at {} moved away as it was granted (the sweep took the old dir); taking the new one",
                path.display()
            ),
            Err(std::fs::TryLockError::WouldBlock) if !waiting => {
                waiting = true;
                // Rule 4: the wait is bounded. A sweep deletes one dir in seconds; past SWEEP_WAIT the run goes on
                // unprotected, said, never waits for good.
                if opened_after.is_some() {
                    prova_core::errln!(
                        "prova: {} is held now, by the volume's sweep deleting it or by its producer holding it open; \
                         looking which",
                        dir.display()
                    );
                } else {
                    prova_core::errln!("prova: the build volume's sweep holds {} now; waiting for it", dir.display());
                }
                #[cfg(test)]
                tests::waiting_now(dir);
            }
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
        if let Some(after) = opened_after {
            let id = file_id(&file);
            let said = holder(&path);
            match held_since {
                // By value first (rule 5): a live sweep is waited on, whatever its time; a live producer's open that
                // reads the same on two looks is gone on from. Two looks, because a sweep writes its line just after
                // its flock, so for that instant the lease still reads as the producer that let it go.
                _ if said == Some(Holder::Sweep) => {}
                Some((seen, _, Some(Holder::Open))) if Some(seen) == id && said == Some(Holder::Open) => {
                    return Ok(Take::Opened);
                }
                // A lease with no line (an older writer), or one whose holder is gone: the time rule decides.
                Some((seen, since, _)) if Some(seen) == id && said.is_none() && since.elapsed() >= after => {
                    return Ok(Take::Opened);
                }
                Some((seen, _, _)) if Some(seen) == id => {}
                // Moved, or first seen held: (re)start the look from now.
                _ => {}
            }
            held_since = match held_since {
                Some((seen, since, _)) if Some(seen) == id => Some((seen, since, said)),
                _ => id.map(|id| (id, std::time::Instant::now(), said)),
            };
        }
        if started.elapsed() >= wait {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("the sweep still held it after {}ms", wait.as_millis()),
            ));
        }
        std::thread::sleep(POLL);
    }
}

/// What a held lease says holds it, by value (anemnez-ecosystem `space::strategy::Held::says`: one line,
/// `<open|sweep> <pid>`; ergon:E/opened-is-read-by-value).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    /// A producer's `space::host::open`, held for its life.
    Open,
    /// A sweep's hold: a delete, trim, rename or move-in, acting now.
    Sweep,
}

/// What the lease at `path` says holds it, when it says so of a live process; `None` for a lease with no line (one
/// written before it), a line this build doesn't know, or a pid no process holds (its holder is gone, so the line is
/// stale): then the caller's time rule decides.
#[cfg(unix)]
fn holder(path: &Path) -> Option<Holder> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut words = text.split_whitespace();
    let what = match words.next()? {
        "open" => Holder::Open,
        "sweep" => Holder::Sweep,
        _ => return None,
    };
    let pid: libc::pid_t = words.next()?.parse().ok()?;
    alive(pid).then_some(what)
}

/// Off unix (Windows is parked) no pid is checked, so no line is trusted: the time rule decides.
#[cfg(not(unix))]
fn holder(_: &Path) -> Option<Holder> {
    None
}

/// Whether `pid` is a live process: signal 0 is delivered, or refused for permission (it exists, another user's).
#[cfg(unix)]
fn alive(pid: libc::pid_t) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill with signal 0 sends nothing; it only checks the pid.
    let sent = unsafe { libc::kill(pid, 0) };
    sent == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// A file's identity: its device and inode.
type FileId = (u64, u64);

/// `file`'s identity, when its metadata reads.
#[cfg(unix)]
fn file_id(file: &File) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt as _;
    file.metadata().ok().map(|m| (m.dev(), m.ino()))
}

/// Off unix (Windows is parked) a file in use can't be renamed away: one identity.
#[cfg(not(unix))]
fn file_id(_: &File) -> Option<FileId> {
    Some((0, 0))
}

/// Whether `file` is still the file at `path`: the same device and inode. A file renamed away (into the sweep's trash)
/// or replaced is not.
#[cfg(unix)]
fn is_the_path(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(held), Ok(there)) => (held.dev(), held.ino()) == (there.dev(), there.ino()),
        _ => false,
    }
}

/// Off unix (Windows is parked) a file in use can't be renamed away, so the file is the path's.
#[cfg(not(unix))]
fn is_the_path(_: &File, _: &Path) -> bool {
    true
}

/// The current directory and the cargo dirs of the project there, as cargo itself says: `target_directory`, and
/// `build_directory`, else the target dir. `Ok(None)` outside a cargo project; an error, naming why, when cargo can't
/// answer.
fn cargo_dirs() -> Result<Option<(PathBuf, PathBuf, PathBuf)>, String> {
    let here = std::env::current_dir().map_err(|e| format!("no current directory: {e}"))?;
    Ok(cargo_dirs_at(&here)?.map(|(target, build)| (here, target, build)))
}

/// [`cargo_dirs`] of the project at `here`: `(target, build)`.
pub(crate) fn cargo_dirs_at(here: &Path) -> Result<Option<(PathBuf, PathBuf)>, String> {
    if !here.ancestors().any(|d| d.join("Cargo.toml").is_file()) {
        return Ok(None);
    }
    // Rule 4: cargo is bounded too. A hung cargo must never hold a run before its first proof.
    let mut child = std::process::Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline"])
        .current_dir(here)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("cargo metadata didn't start: {e}"))?;
    // Read stdout as it comes, on its own thread: a workspace's metadata can pass a pipe's buffer, and a cargo
    // blocked writing it would never exit, which the bound would misread as a hang.
    let mut pipe = child.stdout.take().ok_or("cargo metadata gave no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut pipe, &mut out).map(|_| out)
    });
    let started = std::time::Instant::now();
    loop {
        match child.try_wait().map_err(|e| format!("cargo metadata: {e}"))? {
            Some(status) if status.success() => break,
            Some(status) => return Err(format!("cargo metadata --offline exited {status}")),
            None if started.elapsed() >= METADATA_WITHIN => {
                drop(child.kill());
                drop(child.wait());
                return Err(format!("cargo metadata didn't answer in {}s", METADATA_WITHIN.as_secs()));
            }
            None => std::thread::sleep(POLL),
        }
    }
    let stdout = reader
        .join()
        .map_err(|_| "cargo metadata's reader panicked".to_owned())?
        .map_err(|e| format!("cargo metadata's output: {e}"))?;
    let meta: serde_json::Value = serde_json::from_slice(&stdout).map_err(|e| format!("cargo metadata's JSON: {e}"))?;
    let pick = |k: &str| meta.get(k).and_then(serde_json::Value::as_str).map(PathBuf::from);
    let target = pick("target_directory").ok_or("cargo metadata named no target_directory")?;
    let build = pick("build_directory").unwrap_or_else(|| target.clone());
    Ok(Some((target, build)))
}

/// Cargo subcommands that compile or run nothing: the only ones `prova lock` runs without the build dir's lease.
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

    #[test]
    fn a_lock_wrapping_cargo_that_builds_holds_the_lease_and_light_cargo_or_anything_else_does_not() {
        let lock = |cmd: &str| wraps_heavy_cargo(&cmd.split(' ').map(String::from).collect::<Vec<_>>());
        assert!(lock("cargo -- cargo nextest run -p some-crate --profile prova"));
        assert!(lock("cargo -- /Users/x/.cargo/bin/cargo +nightly build --release"));
        assert!(lock("cargo -- cargo -q clippy --workspace"));
        assert!(lock("cargo -- cargo xtask install"), "an unknown subcommand is heavy by default");
        assert!(!lock("cargo -- cargo fmt --check"));
        assert!(!lock("cargo -- cargo metadata --format-version 1"));
        assert!(!lock("cargo -- cargo --version"));
        assert!(!lock("cargo -- jj st"), "not cargo");
        assert!(!lock("cargo"), "nothing wrapped");
    }

    /// The sweep's own take (an exclusive, non-blocking flock on the lease, as `space::strategy::Generic::hold`).
    fn sweep_takes(dir: &Path) -> bool {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LEASE))
            .unwrap_or_else(|e| panic!("{e}"));
        file.try_lock().is_ok()
    }

    /// [`sweep_takes`] within a second: a child another test thread forks mid-spawn holds a copy of every fd until its
    /// exec, so a just-dropped lock may still read held for that moment: a few
    /// looks, never one.
    fn sweep_takes_soon(dir: &Path) -> bool {
        (0..50).any(|_| {
            sweep_takes(dir) || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                false
            }
        })
    }

    /// E m/33453: a cargo project whose metadata can't be read gives its reason, never a silent None, so a run with
    /// no lease says so (Herald's gate at 091bc3e lost its test binaries to the sweep, and nothing said whether the
    /// lease was ever held). Outside a cargo project there is nothing to hold, and nothing is said. nextest runs each
    /// test in its own process, so the directory change is this row's alone.
    #[test]
    fn a_build_dir_cargo_cant_name_is_said_never_silent() {
        // The directory change is this row's alone under threaded `cargo test` too, as in every other cwd row.
        let _cwd = crate::CwdGuard::hold();
        let dir = std::env::temp_dir().join(format!("prova-build-lease-said-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(dir.join("Cargo.toml"), "this is not a manifest [[[").unwrap_or_else(|e| panic!("{e}"));
        std::env::set_current_dir(&dir).unwrap_or_else(|e| panic!("{e}"));
        let why = cargo_dirs().expect_err("a manifest cargo refuses names why");
        assert!(why.contains("cargo metadata"), "{why}");
        let outside = std::env::temp_dir().join(format!("prova-build-lease-none-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap_or_else(|e| panic!("{e}"));
        std::env::set_current_dir(&outside).unwrap_or_else(|e| panic!("{e}"));
        if !outside.ancestors().any(|d| d.join("Cargo.toml").is_file()) {
            assert_eq!(cargo_dirs(), Ok(None), "no cargo project: nothing to hold, nothing said");
        }
        drop(std::fs::remove_dir_all(&dir));
        drop(std::fs::remove_dir_all(&outside));
    }

    /// ergon:E/census-target-differs-in-sweep: a split target is leased beside the build dir, so the sweep can't take
    /// it while the run lives (a sweep's target was deleted under pressure between a test writing its census and the
    /// proof reading it), and can once the run ends. A target that is the build dir takes no second lease. Red with the
    /// target left unleased.
    #[test]
    fn a_split_target_is_leased_beside_the_build_dir() {
        let root = std::env::temp_dir().join(format!("prova-build-lease-target-{}", std::process::id()));
        let (target, build) = (root.join("target"), root.join("build"));
        std::fs::create_dir_all(&target).unwrap_or_else(|e| panic!("{e}"));
        let held = target_held(&target, &build);
        assert!(held.is_some(), "a split target is leased");
        assert!(!sweep_takes(&target), "the sweep can't take a leased target");
        drop(held);
        assert!(sweep_takes_soon(&target), "once the run ends, it can");
        assert!(target_held(&build, &build).is_none(), "the build dir's own lease is held once");
        drop(std::fs::remove_dir_all(&root));
    }

    /// E m/28458: while a run holds its build dir's lease the sweep can't take it, two runs share it, and once both
    /// end the sweep can.
    #[test]
    fn a_run_holds_its_build_dir_from_the_sweep_and_two_runs_share_it() {
        let dir = std::env::temp_dir().join(format!("prova-build-lease-{}", std::process::id()));
        let one = hold_at(&dir).unwrap_or_else(|e| panic!("{e}"));
        let two = hold_at(&dir).unwrap_or_else(|e| panic!("{e}"));
        assert!(!sweep_takes(&dir), "busy while a run holds it");
        drop(one);
        assert!(!sweep_takes(&dir), "still busy while the second run holds it");
        drop(two);
        assert!(sweep_takes_soon(&dir), "free once every run has let go");
        drop(std::fs::remove_dir_all(&dir));
    }

    /// D m/28476: a child the run spawns and that outlives it never keeps the dir unsweepable. std opens the lease
    /// O_CLOEXEC, so an exec'd child holds no copy of it: once the run lets go the sweep can take the dir while the
    /// child still runs.
    #[test]
    fn a_child_that_outlives_the_run_does_not_hold_its_lease() {
        let dir = std::env::temp_dir().join(format!("prova-build-lease-child-{}", std::process::id()));
        let lease = hold_at(&dir).unwrap_or_else(|e| panic!("{e}"));
        let mut child = std::process::Command::new("/bin/sleep").arg("30").spawn().unwrap_or_else(|e| panic!("{e}"));
        drop(lease);
        let freed = (0..50).any(|_| {
            sweep_takes(&dir) || {
                std::thread::sleep(std::time::Duration::from_millis(20));
                false
            }
        });
        let still_running = child.try_wait().ok().flatten().is_none();
        drop(child.kill());
        drop(child.wait());
        drop(std::fs::remove_dir_all(&dir));
        assert!(still_running, "the child outlived the run's lease");
        assert!(freed, "the sweep takes the dir while the run's child still runs");
    }

    /// A row's seam, by value (D m/34459): the waiting run says it's waiting here, so a row moves the dir only once the
    /// run is in its wait, never after a sleep that hopes it is. Keyed by the dir waited on: rows run in parallel, and
    /// one global sender let a second row replace the first's, which then read "the run never waited".
    static WAITING: std::sync::Mutex<Vec<(PathBuf, std::sync::mpsc::Sender<()>)>> = std::sync::Mutex::new(Vec::new());

    /// Dirs a row moves into its trash once, just before `take` opens their lease: `(dir, trash)`.
    static MOVE_BEFORE_OPEN: std::sync::Mutex<Vec<(PathBuf, PathBuf)>> = std::sync::Mutex::new(Vec::new());

    /// Dirs moved away before every open, each with how many opens it was moved before.
    static MOVE_EVERY_OPEN: std::sync::Mutex<Vec<(PathBuf, PathBuf, usize)>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn before_open(dir: &Path) {
        let mut moves = MOVE_BEFORE_OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = moves.iter().position(|(d, _)| d == dir) {
            let (dir, trash) = moves.remove(at);
            std::fs::rename(&dir, &trash).unwrap_or_else(|e| panic!("{e}"));
        }
        drop(moves);
        let mut every = MOVE_EVERY_OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((dir, trash, moved)) = every.iter_mut().find(|(d, _, _)| d == dir) {
            drop(std::fs::remove_dir_all(&*trash));
            std::fs::rename(&*dir, &*trash).unwrap_or_else(|e| panic!("{e}"));
            *moved += 1;
        }
    }

    /// A dir the sweep moves before every open is looked at once a POLL until the bound, never spun
    /// on. Half a second of rounds is about five opens; with no pause it was thousands. Red with the retry unpaused.
    #[test]
    fn a_dir_moved_before_every_open_is_retried_once_a_round() {
        let root = std::env::temp_dir().join(format!("prova-build-lease-moved-every-open-{}", std::process::id()));
        let (dir, trash) = (root.join("unit"), root.join("trash"));
        drop(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        MOVE_EVERY_OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((dir.clone(), trash, 0));
        let took = take(&dir, std::time::Duration::from_millis(500), None);
        let mut every = MOVE_EVERY_OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = every.iter().position(|(d, _, _)| *d == dir).unwrap_or_else(|| panic!("the row's dir"));
        let (_, _, opens) = every.remove(at);
        drop(every);
        drop(std::fs::remove_dir_all(&root));
        assert!(took.is_err(), "a dir that never stays has no lease to hold");
        assert!(opens <= 20, "{opens} opens in half a second: the retry spun instead of pausing a round");
    }

    /// The sweep's rename landing between `take` making the dir and opening its lease (the narrowest window, seen once
    /// in a full workspace run as "No such file or directory"): the run makes the dir again and holds the lease at the
    /// path, never stops on the vanished one. Red with the open's error returned as it was.
    #[test]
    fn a_dir_moved_between_its_making_and_the_open_is_made_again() {
        let root = std::env::temp_dir().join(format!("prova-build-lease-moved-before-open-{}", std::process::id()));
        let (dir, trash) = (root.join("unit"), root.join("trash"));
        drop(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        MOVE_BEFORE_OPEN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((dir.clone(), trash.clone()));
        let took = take(&dir, std::time::Duration::from_secs(5), None);
        let moved = trash.exists();
        let on_path = match took {
            Ok(Take::Held(file)) => is_the_path(&file, &dir.join(LEASE)),
            Ok(Take::Opened) => false,
            Err(e) => panic!("the run stopped on the moved dir: {e}"),
        };
        drop(std::fs::remove_dir_all(&root));
        assert!(moved, "the row moved the dir");
        assert!(on_path, "the run holds the lease at the path the dir was made again at");
    }

    pub(super) fn waiting_now(dir: &Path) {
        let waiting = WAITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, tx) in waiting.iter().filter(|(d, _)| d == dir) {
            let _ = tx.send(());
        }
    }

    /// An exclusive flock on `dir`'s lease, kept until dropped: the sweep's take, or a producer's open
    /// (`space::strategy::Generic::hold`, blocking here so a row knows it holds).
    fn held_exclusively(dir: &Path) -> File {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LEASE))
            .unwrap_or_else(|e| panic!("{e}"));
        file.lock().unwrap_or_else(|e| panic!("{e}"));
        file
    }

    /// The sweep's delete while a run waits on the lease: the sweep holds it, `wait` starts on its own thread, and once
    /// the run says it's waiting (by value, never a sleep) the dir is renamed into the trash and the hold let go. Hands
    /// back what `wait` came to and the dir's path; `name` keeps each row's scratch its own.
    fn moved_while_waiting<T: Send + 'static>(
        name: &str,
        wait: impl FnOnce(PathBuf) -> T + Send + 'static,
    ) -> (T, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("prova-build-lease-{name}-{}", std::process::id()));
        let (dir, trash) = (root.join("unit"), root.join("trash"));
        drop(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let sweep = held_exclusively(&dir);
        let (tx, rx) = std::sync::mpsc::channel();
        WAITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((dir.clone(), tx));
        let waiter = {
            let dir = dir.clone();
            std::thread::spawn(move || wait(dir))
        };
        rx.recv_timeout(std::time::Duration::from_secs(20)).unwrap_or_else(|e| panic!("the run never waited: {e}"));
        WAITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(d, _)| d != &dir);
        std::fs::rename(&dir, &trash).unwrap_or_else(|e| panic!("{e}"));
        drop(sweep);
        let got = waiter.join().unwrap_or_else(|_| panic!("the waiter panicked"));
        (got, dir, root)
    }

    /// L m/34435: the sweep holds the lease exclusively, renames the dir into its trash, and lets go. A run that was
    /// waiting ends holding the lease at the PATH, the dir cargo recreates, never the trashed file, so the sweep's next
    /// take of that dir is refused. The dir moves once the run says it's waiting (by value). Red with the old wait,
    /// whose lock landed on the trashed inode.
    #[test]
    fn a_run_waiting_while_the_sweep_moves_the_dir_holds_the_new_lease() {
        let (held, dir, root) =
            moved_while_waiting("moved", |dir| hold_within(&dir, std::time::Duration::from_secs(20)));
        let held = held.unwrap_or_else(|e| panic!("{e}"));
        let on_path = is_the_path(&held, &dir.join(LEASE));
        let swept_again = dir.exists() && sweep_takes(&dir);
        drop(held);
        drop(std::fs::remove_dir_all(&root));
        assert!(on_path, "the run holds the lease at the path, never the trashed file");
        assert!(!swept_again, "the sweep's next take of the recreated dir is refused");
    }

    /// The other half of L m/34435: a lease file the sweep renamed between a round's open and its lock is no longer the
    /// path's, so a lock granted on it is never counted. (A run already waiting reopens each round and never holds the
    /// old file; this is the one window the check closes.) Red if the check compared only the path.
    #[test]
    fn a_lease_file_renamed_away_is_not_the_paths() {
        let root = std::env::temp_dir().join(format!("prova-build-lease-renamed-{}", std::process::id()));
        let (dir, trash) = (root.join("unit"), root.join("trash"));
        drop(std::fs::remove_dir_all(&root));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let opened = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LEASE))
            .unwrap_or_else(|e| panic!("{e}"));
        let before = is_the_path(&opened, &dir.join(LEASE));
        std::fs::rename(&dir, &trash).unwrap_or_else(|e| panic!("{e}"));
        let gone = is_the_path(&opened, &dir.join(LEASE));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(dir.join(LEASE), b"").unwrap_or_else(|e| panic!("{e}"));
        let recreated = is_the_path(&opened, &dir.join(LEASE));
        drop(opened);
        drop(std::fs::remove_dir_all(&root));
        assert!(before, "the file opened at the path is the path's");
        assert!(!gone && !recreated, "renamed away, it's no longer the path's, nor once the path is recreated");
    }

    /// D m/34505: a run's build dir is its own lease's, never a process-wide value. Two runs in one process (the host
    /// service runs in its caller's), on two dirs, each name their own; a lease the sweep keeps names none.
    #[test]
    fn two_runs_in_one_process_each_name_their_own_build_dir() {
        let root = std::env::temp_dir().join(format!("prova-build-lease-two-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        let (one, two) = (root.join("one"), root.join("two"));
        let first = held_at(one.clone());
        let second = held_at(two.clone());
        let (named_one, named_two) = (first.dir(), second.dir());
        drop((first, second));
        let blocked = root.join("held-by-the-sweep");
        std::fs::create_dir_all(&blocked).unwrap_or_else(|e| panic!("{e}"));
        let sweep = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(blocked.join(LEASE))
            .unwrap_or_else(|e| panic!("{e}"));
        sweep.lock().unwrap_or_else(|e| panic!("{e}"));
        let refused = Held {
            _file: hold_within(&blocked, std::time::Duration::from_millis(200)).ok(),
            dir: Some(blocked),
            _target: None,
        };
        let named_none = refused.dir();
        drop((refused, sweep));
        drop(std::fs::remove_dir_all(&root));
        assert_eq!(named_one, Some(one.display().to_string()), "the first run names its own");
        assert_eq!(named_two, Some(two.display().to_string()), "the second names its own, never the first's");
        assert_eq!(named_none, None, "a lease not held names no dir");
    }

    /// Herald's gate at 9fc0efc (red on every prova main since 20ff71d): the gate opens its warm target as a space, and
    /// `space::host::open` holds its lease exclusively, in place, for the gate's life. A split target held that way is
    /// gone on from at once, said, never waited on as a sweep for SWEEP_WAIT (which held every nested prova in the gate
    /// past its proof's 60 s bound). Red with the target taken by `hold_at`, which waits the full 120 s.
    #[test]
    fn a_target_its_producer_holds_open_is_gone_on_from_without_waiting() {
        let root = std::env::temp_dir().join(format!("prova-build-lease-opened-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        let (target, build) = (root.join("target"), root.join("build"));
        std::fs::create_dir_all(&target).unwrap_or_else(|e| panic!("{e}"));
        // The producer's open: an exclusive flock on the lease, kept for its life.
        let producer = held_exclusively(&target);
        let started = std::time::Instant::now();
        let held = target_held(&target, &build);
        let took = started.elapsed();
        let still_the_producers = !sweep_takes(&target);
        drop((held.is_some(), producer));
        drop(std::fs::remove_dir_all(&root));
        assert!(took < SWEEP_WAIT / 4, "gone on from in {took:?}, never waited out as a sweep's ({SWEEP_WAIT:?})");
        assert!(took >= OPENED_AFTER, "only once its lease stayed in place for {OPENED_AFTER:?}: {took:?}");
        assert!(still_the_producers, "the producer's hold is left as it was");
    }

    /// The other side of the opener's reading: a sweep that moves the dir away while a run waits on its lease, with an
    /// opener's bound set, still ends with the run holding the new lease at the path, never read as held open. The bound
    /// is long here, so only the move ends the wait; the dir moves once the run says it's waiting (by value).
    #[test]
    fn a_sweep_moving_the_target_is_never_read_as_its_producer_holding_it() {
        let (took, dir, root) = moved_while_waiting("moved-open", |dir| {
            take(&dir, std::time::Duration::from_secs(40), Some(std::time::Duration::from_secs(20)))
        });
        let on_path = match took.unwrap_or_else(|e| panic!("{e}")) {
            Take::Held(file) => is_the_path(&file, &dir.join(LEASE)),
            Take::Opened => false,
        };
        drop(std::fs::remove_dir_all(&root));
        assert!(on_path, "the run holds the new lease at the path, never reads the move as an open");
    }

    /// The lease held exclusively in place, saying `line` as anemnez-ecosystem's `Held::says` writes it.
    fn held_saying(dir: &Path, line: &str) -> File {
        use std::io::Write as _;
        std::fs::create_dir_all(dir).unwrap_or_else(|e| panic!("{e}"));
        let mut file = held_exclusively(dir);
        file.write_all(line.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        file
    }

    /// What `take` with the opener's bound comes to on a lease held saying `line`, and how long it took.
    fn take_saying(name: &str, line: &str, wait: std::time::Duration) -> (std::io::Result<Take>, std::time::Duration) {
        take_saying_after(name, line, wait, OPENED_AFTER)
    }

    /// [`take_saying`] with the time rule's bound handed in.
    fn take_saying_after(
        name: &str,
        line: &str,
        wait: std::time::Duration,
        opened_after: std::time::Duration,
    ) -> (std::io::Result<Take>, std::time::Duration) {
        let dir = std::env::temp_dir().join(format!("prova-build-lease-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        let holder = held_saying(&dir, line);
        let started = std::time::Instant::now();
        let took = take(&dir, wait, Some(opened_after));
        let elapsed = started.elapsed();
        drop(holder);
        drop(std::fs::remove_dir_all(&dir));
        (took, elapsed)
    }

    /// ergon:E/opened-is-read-by-value (D's ruling on da9736b, rule 5): a sweep stalled past OPENED_AFTER before its
    /// rename (a busy volume, a TCC prompt on AIML) said its lease was a sweep's, so it is waited on, never read as an
    /// open and gone on from while the dir is deleted under the run. Red by time: read as opened at 500 ms.
    #[test]
    fn a_lease_saying_sweep_is_waited_on_past_the_opened_bound() {
        let line = format!("sweep {}\n", std::process::id());
        let (took, _) = take_saying("says-sweep", &line, OPENED_AFTER * 3);
        let timed_out = took.err().map(|e| e.kind()) == Some(std::io::ErrorKind::TimedOut);
        assert!(timed_out, "a live sweep is waited on to the bound, never read as opened");
    }

    /// The same by value: a lease saying its live producer opened it is gone on from as soon as the line reads twice,
    /// never after waiting OPENED_AFTER. Proven by value, not by the wall clock: the time rule's bound is set past
    /// the wait's, so only the line can read it as opened before the take times out, however loaded the host.
    #[test]
    fn a_lease_saying_open_is_read_as_opened_without_waiting_its_time() {
        let line = format!("open {}\n", std::process::id());
        let wait = std::time::Duration::from_secs(30);
        let (took, _) = take_saying_after("says-open", &line, wait, wait * 10);
        assert!(matches!(took, Ok(Take::Opened)), "read as opened by its line, before any time rule could");
    }

    /// A line whose holder is gone (its pid no process) says nothing: the time rule decides, as for a lease written
    /// before the line, so a stale `open` never lets a run past a sweep that took the lease after it.
    #[test]
    fn a_lease_whose_holder_is_gone_falls_back_to_time() {
        let (took, elapsed) = take_saying("says-gone", "open 2147483646\n", SWEEP_WAIT);
        assert!(matches!(took, Ok(Take::Opened)), "read as opened by time");
        assert!(elapsed >= OPENED_AFTER, "only after OPENED_AFTER: {elapsed:?}");
    }

    /// L m/28480, rule 4: while the sweep holds the lease, a run's wait for it ends at its bound with TimedOut, said,
    /// and never waits for good.
    #[test]
    fn a_runs_wait_for_the_sweep_ends_at_its_bound() {
        let dir = std::env::temp_dir().join(format!("prova-build-lease-bound-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let sweep = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LEASE))
            .unwrap_or_else(|e| panic!("{e}"));
        sweep.lock().unwrap_or_else(|e| panic!("{e}"));
        let got = hold_within(&dir, std::time::Duration::from_millis(300));
        drop(sweep);
        drop(std::fs::remove_dir_all(&dir));
        assert_eq!(got.err().map(|e| e.kind()), Some(std::io::ErrorKind::TimedOut), "ended at its bound");
    }
}
