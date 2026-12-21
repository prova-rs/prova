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

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

pub(crate) const ENV: &str = "PROVA_GATE_TMPDIR";

/// The probe's own bound: a healthy volume answers a small write and fsync in milliseconds, and a stalled one
/// (a TCC prompt) never does, so the gate is told within this rather than at its conduct bound.
const PROBE: Duration = Duration::from_secs(10);

/// The run's gate dir, removed when dropped (when `main_body` returns).
pub(crate) struct GateDir(PathBuf);

impl Drop for GateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Settle the run's TMPDIR from `PROVA_GATE_TMPDIR`: `Ok(None)` when unset, `Ok(Some(dir))` with `TMPDIR` set for
/// every child, or `Err(why)`, ready to print, when the root isn't usable.
pub(crate) fn settle() -> Result<Option<GateDir>, String> {
    let Some(root) = std::env::var_os(ENV).filter(|v| !v.is_empty()).map(PathBuf::from) else {
        return Ok(None);
    };
    let fix = "mount the volume (and answer any access prompt on the host), or unset it in the host's gate env";
    if !root.is_absolute() {
        return Err(format!(
            "{ENV}={} is not an absolute path: name the gate scratch root by its full path",
            root.display()
        ));
    }
    let dir = root.join(format!("{PREFIX}{:x}", std::process::id()));
    let (tx, rx) = mpsc::channel();
    let (probe_root, probe_dir) = (root.clone(), dir.clone());
    std::thread::spawn(move || {
        let _ = tx.send(probe(&probe_root, &probe_dir));
    });
    match rx.recv_timeout(PROBE) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(format!("{ENV}={} isn't usable: {e}; {fix}", root.display())),
        Err(_) => {
            return Err(format!("{ENV}={} didn't answer a write within {}s; {fix}", root.display(), PROBE.as_secs()))
        }
    }
    // Before any thread of the run's own: the probe's thread has answered, and nothing else has started.
    std::env::set_var("TMPDIR", format!("{}/", dir.display()));
    // The root is probed once, by the run the host started. A child (a nested prova above all) takes the TMPDIR it is
    // handed, inside the root, and never probes the root again: on a loaded host one stall of the volume otherwise made
    // every nested run in a proof end as tmpdir infra, and its row red on the host rather than its subject (Studio,
    // 12-21: three rows of one sweep). A child that names a root of its own in its env still settles on it.
    std::env::remove_var(ENV);
    Ok(Some(GateDir(dir)))
}

fn probe(root: &Path, dir: &Path) -> std::io::Result<()> {
    if !root.is_dir() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no such directory (is its volume mounted?)"));
    }
    reap_dead(root);
    // A dead run with our pid: its leavings are no one's.
    let _ = std::fs::remove_dir_all(dir);
    // 0700 whatever the umask: under 0277 a plain create is 0500 and the probe's own write is refused.
    prova_core::scratch::private_dir(dir)?;
    let file = dir.join(".probe");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&file)?;
        f.write_all(b"prova")?;
        f.sync_all()?;
    }
    std::fs::remove_file(&file)
}

/// What every run's dir is named by before its pid: the reap takes only these, so nothing else in the root ("cafe", a
/// hash) is ever read as a dead run's (L's should reap-root-is-host-local-and-prova's).
const PREFIX: &str = "prova-";

/// Remove the dirs of runs that are gone (named by a pid no process holds now), so a killed gate's dir is reaped. Only
/// on a root this host alone writes: another host's live run reads gone here (L's should). A pid reused by a live
/// process keeps a dead run's dir until that process ends too, the safe side (D's nit; a start time in the name would
/// tell them apart, owed only if stale dirs pile up).
fn reap_dead(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid = name.to_str().and_then(|n| n.strip_prefix(PREFIX)).and_then(|n| i32::from_str_radix(n, 16).ok());
        let Some(pid) = pid else { continue };
        if gone(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Whether no process holds `pid`: signal 0 is refused with ESRCH. Any other answer keeps the dir.
#[cfg(unix)]
fn gone(pid: i32) -> bool {
    // SAFETY: kill with signal 0 only asks whether the pid exists; nothing is sent.
    let refused = unsafe { libc::kill(pid, 0) } != 0;
    refused && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Off unix (Windows is parked) no pid is checked, so no run's dir is ever read as gone: the reap takes nothing, the
/// safe side, as `build_lease::holder` trusts no line there.
#[cfg(not(unix))]
fn gone(_: i32) -> bool {
    false
}
