//! A gate's scratch where its host says (ergon:E/gate-tmpdir-on-aiml, D's ruling m/55563).
//!
//! A host names a root in `PROVA_GATE_TMPDIR` (Herald's `[env]` on the Studio: a dir on AIML), so a gate's hermetic
//! swarms flush there and never on the live fabricd log's drive (`/var/folders`, the internal SSD). Each run gets its
//! own short dir inside the root, named `prova-<pid hex>` (macOS caps a socket path near 104 bytes), as `TMPDIR` for
//! every child. The root is this host's alone and prova's alone, since a dead run's dir is reaped by its pid on this
//! host. The root must already exist: an unmounted volume's mount point is never created on the drive under it.
//! Before anything runs, the dir is probed by a write and an fsync with its own deadline ([`PROBE`]). A root that
//! isn't there or doesn't answer (AIML unmounted, or a TCC prompt stalling every open) ends the run as host infra,
//! naming the variable, the path and its fix, never a silent fallback to `/var/folders`. The dir is removed when the
//! run ends, and a dead run's dir is reaped by the next run on the same root. The root is probed once per gate: the
//! run hands its children the TMPDIR inside it, and `PROVA_GATE_TMPDIR` no more.
//!
//! The reap is never inside the probe's bound. The probe only claims a dead run's dir, by renaming it to a name of its
//! own run's, as cheap as its own write. The claimed dirs are removed off the run's thread once the probe has answered,
//! so a big one can't fail every gate on its host (the Studio, 2026-12-23: a dead run's 29,142 files took the probe's
//! 10 s on 13 gates at once, at load 40 on 28 cores). A dir another run has claimed is its own until that run is gone,
//! so two runs never remove the same one.
//!
//! **A host's own file names it for every run.** An env reaches only the runs its setter starts: a gate's did, while a
//! session's hand run and `prova mcp` settled in `/var/folders`, where the same churn cost fseventsd 6.5 times the CPU
//! of a no_log volume (MB14M3, 2026-12-28). So `scratch_root` in the host's `$XDG_CONFIG_HOME/prova/host.toml`
//! (`~/.config/prova/host.toml`) names the root for a run whose env names none, with the same probe, refusal and reap.
//! The env still wins. A run that settled hands its children [`SETTLED`], so a child never reads the file and probes
//! the root again.
//! The file's root is a preference, where an env's is an order: one that isn't there (its volume unplugged) takes the
//! default, said once, and one that is there and can't be written is refused.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

#[cfg(test)]
#[path = "gate_tmpdir_tests.rs"]
mod tests;

pub(crate) const ENV: &str = "PROVA_GATE_TMPDIR";

/// Handed to every child of a run that settled its TMPDIR: the dir it settled. A child with it reads no host file.
pub(crate) const SETTLED: &str = "PROVA_GATE_TMPDIR_SETTLED";

/// What names a root the env gives, before its path in every refusal.
const ENV_BY: &str = "PROVA_GATE_TMPDIR=";

/// What [`SETTLED`] says when the host file's root was absent and the run took the default.
const DEFAULT: &str = "default";

/// Why a root can't hold the run's dir, ready to print, and whether the root is simply not there.
#[derive(Debug)]
struct Unusable {
    absent: bool,
    why: String,
}

/// The host file's schema this build reads (rule 8): a file that says none is schema 1.
const HOST_SCHEMA: i64 = 1;

/// The probe's own bound: a healthy volume answers a small write and fsync in milliseconds, and a stalled one
/// (a TCC prompt) never does, so the gate is told within this rather than at its conduct bound.
const PROBE: Duration = Duration::from_secs(10);

/// How long a run's end waits on its reap before leaving what is left to the next run on the root: a reap is never a
/// reason for a run to linger, and what it hasn't removed is still claimed by a pid that is gone once the run is.
const REAP_AT_END: Duration = Duration::from_secs(2);

/// How a claimed dir is removed: `std::fs::remove_dir_all`, its error dropped, in the run; a stalled one in a test.
type Remove = Box<dyn Fn(&Path) + Send>;

/// The run's gate dir, removed when dropped (when `main_body` returns), and the reap of the dead runs' dirs it claimed.
pub(crate) struct GateDir {
    dir: PathBuf,
    reaped: Option<mpsc::Receiver<()>>,
}

impl GateDir {
    /// The dir, with `claimed` removed by `remove` off this thread: the reap answers on `reaped` when it is done.
    fn reaping(dir: PathBuf, claimed: Vec<PathBuf>, remove: Remove) -> GateDir {
        if claimed.is_empty() {
            return GateDir { dir, reaped: None };
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for path in &claimed {
                remove(path);
            }
            let _ = tx.send(());
        });
        GateDir { dir, reaped: Some(rx) }
    }
}

impl Drop for GateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        if let Some(reaped) = self.reaped.take() {
            let _ = reaped.recv_timeout(REAP_AT_END);
        }
    }
}

/// Settle the run's TMPDIR from `PROVA_GATE_TMPDIR`: `Ok(None)` when unset, `Ok(Some(dir))` with `TMPDIR` set for
/// every child, or `Err(why)`, ready to print, when the root isn't usable.
pub(crate) fn settle() -> Result<Option<GateDir>, String> {
    let named = match std::env::var_os(ENV).filter(|v| !v.is_empty()) {
        Some(root) => Some((PathBuf::from(root), ENV_BY.to_string())),
        None if std::env::var_os(SETTLED).is_some_and(|v| !v.is_empty()) => None,
        None => host_root()?,
    };
    let Some((root, by)) = named else {
        return Ok(None);
    };
    let (dir, claimed) = match probed(&root, &by, PROBE) {
        Ok(probed) => probed,
        // The host file's root is a standing preference, and its volume may be unplugged (a laptop's AIML): the run
        // takes the default, says so once, and hands its children the same answer so none says it again. A root the
        // env names, or one that is there and can't be written, is still refused.
        Err(Unusable { absent: true, .. }) if by != ENV_BY => {
            prova_core::errln!("prova: WARN: {by}{} is absent: using the default", root.display());
            std::env::set_var(SETTLED, DEFAULT);
            return Ok(None);
        }
        Err(Unusable { why, .. }) => return Err(why),
    };
    // Before any thread of the run's own: the probe's thread has answered, and nothing else has started. The reap's
    // thread starts after, below.
    std::env::set_var("TMPDIR", format!("{}/", dir.display()));
    std::env::set_var(SETTLED, &dir);
    // The root is probed once, by the run the host started. A child (a nested prova above all) takes the TMPDIR it is
    // handed, inside the root, and never probes the root again: on a loaded host one stall of the volume otherwise made
    // every nested run in a proof end as tmpdir infra, and its row red on the host rather than its subject (Studio,
    // 12-21: three rows of one sweep). A child that names a root of its own in its env still settles on it.
    std::env::remove_var(ENV);
    Ok(Some(GateDir::reaping(dir, claimed, Box::new(|path| drop(std::fs::remove_dir_all(path))))))
}

/// The root this host's own file names for every run ([`HOST_SCHEMA`]), and what names it, or None where there is no
/// file or it names none. A file that can't be read, isn't TOML, or says a newer schema is refused by name.
fn host_root() -> Result<Option<(PathBuf, String)>, String> {
    let Ok(layout) = prova_core::layout::XdgSystemLayout::new() else { return Ok(None) };
    use prova_core::layout::SystemLayout as _;
    let file = layout.config_dir().join("host.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} can't be read: {e}", file.display())),
    };
    let (root, warns) = host_root_of(&text, &file)?;
    for warn in warns {
        prova_core::errln!("prova: WARN: {warn}");
    }
    Ok(root.map(|root| (root, format!("scratch_root in {}: ", file.display()))))
}

/// What `text`, the host file at `file`, names as the scratch root, and a WARN for each key this build doesn't know.
fn host_root_of(text: &str, file: &Path) -> Result<(Option<PathBuf>, Vec<String>), String> {
    let at = file.display();
    let table: toml::Table = text.parse().map_err(|e| format!("{at} isn't TOML: {e}"))?;
    let schema = match table.get("schema") {
        None => 1,
        Some(toml::Value::Integer(n)) => *n,
        Some(other) => return Err(format!("{at}: schema is {other}, where a whole number is read")),
    };
    if schema > HOST_SCHEMA {
        return Err(format!(
            "{at} is schema {schema}, and this prova reads schema {HOST_SCHEMA}: install a newer prova, \
             or write it as schema {HOST_SCHEMA}"
        ));
    }
    let warns = (table.keys().filter(|key| !matches!(key.as_str(), "schema" | "scratch_root")))
        .map(|key| format!("{at}: `{key}` is no key this prova reads, so it is skipped"))
        .collect();
    match table.get("scratch_root") {
        None => Ok((None, warns)),
        Some(toml::Value::String(root)) if !root.is_empty() => Ok((Some(PathBuf::from(root)), warns)),
        Some(other) => Err(format!("{at}: scratch_root is {other}, where a directory's full path is read")),
    }
}

/// The run's dir in `root`, named by `by`, probed within `within`, and the dead runs' dirs it claimed for its reap.
fn probed(root: &Path, by: &str, within: Duration) -> Result<(PathBuf, Vec<PathBuf>), Unusable> {
    let fix = "mount the volume (and answer any access prompt on the host), or unset it in the host's gate env or file";
    if !root.is_absolute() {
        let why =
            format!("{by}{} is not an absolute path: name the gate scratch root by its full path", root.display());
        return Err(Unusable { absent: false, why });
    }
    let me = std::process::id();
    let dir = root.join(format!("{PREFIX}{me:x}"));
    let (tx, rx) = mpsc::channel();
    let (probe_root, probe_dir) = (root.to_path_buf(), dir.clone());
    std::thread::spawn(move || {
        let _ = tx.send(probe(&probe_root, &probe_dir, me));
    });
    match rx.recv_timeout(within) {
        Ok(Ok(claimed)) => Ok((dir, claimed)),
        Ok(Err(e)) => Err(Unusable {
            absent: e.kind() == std::io::ErrorKind::NotFound,
            why: format!("{by}{} isn't usable: {e}; {fix}", root.display()),
        }),
        Err(_) => Err(Unusable {
            absent: false,
            why: format!("{by}{} didn't answer a write within {}s; {fix}", root.display(), within.as_secs()),
        }),
    }
}

/// Claim the dead runs' dirs, then make the run's own and write to it: what was claimed, for the reap.
fn probe(root: &Path, dir: &Path, me: u32) -> std::io::Result<Vec<PathBuf>> {
    // Only a root that isn't there reads as NotFound, which a host file's root answers with the default: one that is
    // there and isn't a directory is refused.
    match std::fs::metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(std::io::Error::new(e.kind(), "no such directory (is its volume mounted?)"));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(std::io::Error::other("it is there, and is not a directory"));
        }
        _ => {}
    }
    let claimed = claim_dead(root, me, gone);
    // 0700 whatever the umask: under 0277 a plain create is 0500 and the probe's own write is refused.
    prova_core::scratch::private_dir(dir)?;
    let file = dir.join(".probe");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file)?;
        f.write_all(b"prova")?;
        f.sync_all()?;
    }
    std::fs::remove_file(&file)?;
    Ok(claimed)
}

/// What every run's dir is named by before its pid: the reap takes only these, so nothing else in the root ("cafe", a
/// hash) is ever read as a dead run's (L's should reap-root-is-host-local-and-prova's).
const PREFIX: &str = "prova-";

/// What a claimed dir's name says after its claimer's pid: `prova-<pid hex>.reap-<n>`.
const CLAIMED: &str = ".reap-";

/// The pid a dir of the root's is named by: `prova-<pid hex>` for a run's own, `prova-<pid hex>.reap-<n>` for one it
/// claimed. None for any name prova didn't give.
fn named_pid(name: &str) -> Option<u32> {
    let rest = name.strip_prefix(PREFIX)?;
    let hex = rest.split_once(CLAIMED).map_or(rest, |(hex, n)| if n.parse::<u64>().is_ok() { hex } else { "" });
    u32::from_str_radix(hex, 16).ok()
}

/// Rename the dirs of runs that are gone (named by a pid no process holds now) to claims of `me`'s, so this run alone
/// removes them, and take back a claim of a dead run that held `me`'s pid. Only on a root this host alone writes:
/// another host's live run reads gone here (L's should). A pid reused by a live process keeps a dead run's dir until
/// that process ends too, the safe side (D's nit; a start time in the name would tell them apart, owed only if stale
/// dirs pile up). A dir another run renamed first is its, and is passed over.
fn claim_dead(root: &Path, me: u32, gone: impl Fn(u32) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    // Read whole before the first rename: a read still open may list the names the renames make (APFS does), and
    // each would be claimed again (L's should).
    let names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    let mine = format!("{PREFIX}{me:x}{CLAIMED}");
    let (mut claimed, mut n) = (Vec::new(), 0_u64);
    for name in &names {
        let Some(pid) = named_pid(name) else { continue };
        let path = root.join(name);
        if name.starts_with(&mine) {
            // Claimed by a dead run that held this pid: this run's now.
            claimed.push(path);
            continue;
        }
        // A run's own dir with this pid is a dead run's too: this run makes its own afresh.
        if pid != me && !gone(pid) {
            continue;
        }
        let to = loop {
            let to = root.join(format!("{mine}{n}"));
            n += 1;
            if !to.exists() {
                break to;
            }
        };
        if std::fs::rename(&path, &to).is_ok() {
            claimed.push(to);
        }
    }
    claimed
}

/// Whether no process holds `pid`: signal 0 is refused with ESRCH. Any other answer keeps the dir.
#[cfg(unix)]
fn gone(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else { return false };
    // SAFETY: kill with signal 0 only asks whether the pid exists; nothing is sent.
    let refused = unsafe { libc::kill(pid, 0) } != 0;
    refused && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Off unix (Windows is parked) no pid is checked, so no run's dir is ever read as gone: the reap takes nothing, the
/// safe side, as `build_lease::holder` trusts no line there.
#[cfg(not(unix))]
fn gone(_: u32) -> bool {
    false
}
