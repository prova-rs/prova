//! A scratch directory a Unix socket still fits under (`agent-ergonomics.md#a-short-tempdir-holds-a-socket`).
//!
//! A socket's path has a hard cap, 104 bytes on macOS, and the per-user temp directory spends 49 of them before a
//! program adds a name. A proof can't fix that from outside, so proofs made their own directory in `/tmp` by name:
//! off whatever volume the run was given, and left behind by a killed run. Here the caller says the longest socket
//! path it will put under the directory, and the run's own root is used whenever that fits, measured on the resolved
//! path. Only when it doesn't is the directory made under `/tmp`, in a root of this user's and this run's own.

use std::path::{Path, PathBuf};

/// The longest socket path that binds everywhere prova runs: macOS's 104 bytes less the closing NUL. Linux takes four
/// more, and isn't given them, so one proof gets one answer on both.
pub const SOCKET_PATH_MAX: usize = 103;

/// A directory with room for the socket, and what to say when it isn't under the run's own root.
#[derive(Debug)]
pub struct Short {
    pub dir: PathBuf,
    pub told: Option<String>,
}

/// The bytes `socket` takes as a path under `dir`.
pub fn spent(dir: &Path, socket: &str) -> usize {
    dir.as_os_str().len() + 1 + socket.len()
}

/// Whether `socket`, under `dir`, is a path a socket can be bound at: as `dir` is written and as it resolves, since
/// the program may use either (`/tmp` is `/private/tmp` on macOS, 8 bytes more).
pub fn fits(dir: &Path, socket: &str) -> bool {
    let resolved = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    !cfg!(unix) || spent(dir, socket).max(spent(&resolved, socket)) <= SOCKET_PATH_MAX
}

/// Refuse a `socket` that names nothing under a directory.
pub fn checked(socket: &str) -> Result<(), String> {
    let inside = !socket.is_empty()
        && !socket.contains('\0')
        && Path::new(socket).components().all(|c| matches!(c, std::path::Component::Normal(_)));
    if inside {
        return Ok(());
    }
    Err(format!(
        "socket = {socket:?} is not a path inside the directory: give the longest socket path you will make there, such as \"run/app.sock\""
    ))
}

/// A fresh directory, `label` in its name, that `socket` fits under.
pub fn short_dir(label: &str, socket: &str) -> Result<Short, String> {
    checked(socket)?;
    let io = |e: std::io::Error| e.to_string();
    let dir = super::run_dir(label).map_err(io)?;
    if fits(&dir, socket) {
        return Ok(Short { dir, told: None });
    }
    let long = std::fs::canonicalize(&dir).map_or(spent(&dir, socket), |d| spent(&d, socket).max(spent(&dir, socket)));
    super::remove(&dir);
    let root = owned(&fallback_base())?.join(format!("run-{}", std::process::id()));
    let root = super::ensure(root).map_err(io)?;
    let dir = super::numbered(&root, label).map_err(io)?;
    if fits(&dir, socket) {
        let told = format!(
            "tempdir: a socket at {socket} would be {long} bytes under this run's temp directory, over the {SOCKET_PATH_MAX} a socket path may be, so this one is {}",
            dir.display()
        );
        return Ok(Short { dir, told: Some(told) });
    }
    let least = spent(&std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone()), socket);
    super::remove(&dir);
    Err(format!(
        "a socket at {socket} is {long} bytes under this run's temp directory and {least} under /tmp, over the {SOCKET_PATH_MAX} a socket path may be: shorten it or the directory's name"
    ))
}

/// Where a directory too long elsewhere is made: this user's own, since `/tmp` is everyone's.
pub fn fallback_base() -> PathBuf {
    #[cfg(unix)]
    // SAFETY: geteuid reads this process's own id and can't fail.
    let name = format!("prova-{}", unsafe { libc::geteuid() });
    #[cfg(not(unix))]
    let name = "prova".to_owned();
    PathBuf::from("/tmp").join(name)
}

/// `base`, made for this user alone, or why it can't be used: in `/tmp` anyone may have made that name first, and a
/// link or another user's directory there would put a proof's files in their hands.
pub fn owned(base: &Path) -> Result<PathBuf, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match std::fs::DirBuilder::new().mode(0o700).create(base) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", base.display())),
        }
        let at = std::fs::symlink_metadata(base).map_err(|e| format!("{}: {e}", base.display()))?;
        // SAFETY: as in `fallback_base`.
        let ours = at.uid() == unsafe { libc::geteuid() };
        if !at.is_dir() || !ours || at.mode() & 0o022 != 0 {
            return Err(format!(
                "{} is not a directory only this user can write, so nothing is made there: remove it, or run with a shorter TMPDIR",
                base.display()
            ));
        }
    }
    #[cfg(not(unix))]
    super::ensure(base.to_path_buf()).map_err(|e| e.to_string())?;
    Ok(base.to_path_buf())
}

/// Reap dead runs' roots under the fallback, when there is one and it's this user's.
pub fn sweep() {
    let base = fallback_base();
    if base.symlink_metadata().is_ok() && owned(&base).is_ok() {
        super::sweep_dead_in(&base, "run");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The cap is the platform's: a socket binds at exactly that many bytes, and at none more on macOS.
    #[test]
    fn a_socket_binds_at_the_longest_path_that_fits_and_not_past_it() {
        let root = super::super::run_dir("").expect("a directory");
        let base = std::fs::canonicalize(owned(&fallback_base()).expect("ours")).expect("resolves");
        let dir = base.join(format!("cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("made");
        let name = "s".repeat(SOCKET_PATH_MAX - dir.as_os_str().len() - 1);
        assert!(fits(&dir, &name));
        std::os::unix::net::UnixListener::bind(dir.join(&name)).expect("the longest that fits binds");
        let over = format!("{name}s");
        assert!(!fits(&dir, &over));
        let past = std::os::unix::net::UnixListener::bind(dir.join(&over));
        assert_eq!(past.is_err(), cfg!(target_os = "macos"), "one byte more");
        super::super::remove(&dir);
        super::super::remove(&root);
    }

    /// `/tmp` is shared: a link where our directory should be, or one others may write, is never used.
    #[test]
    fn a_base_someone_else_could_write_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let root = super::super::run_dir("").expect("a directory");
        assert!(owned(&root.join("new")).is_ok(), "made");
        assert!(owned(&root.join("new")).is_ok(), "and found again");
        std::os::unix::fs::symlink(root.join("new"), root.join("link")).expect("linked");
        assert!(owned(&root.join("link")).is_err(), "a link");
        std::fs::create_dir(root.join("open")).expect("made");
        std::fs::set_permissions(root.join("open"), std::fs::Permissions::from_mode(0o777)).expect("opened");
        assert!(owned(&root.join("open")).is_err(), "anyone's to write");
        super::super::remove(&root);
    }

    #[test]
    fn a_socket_is_a_path_inside_the_directory() {
        for good in ["a.sock", "run/app.sock"] {
            assert!(checked(good).is_ok(), "{good}");
        }
        for bad in ["", "/a.sock", "../a.sock", "a/../../b", "."] {
            assert!(checked(bad).is_err(), "{bad:?}");
        }
    }
}
