//! Portable paths: where a native path becomes a string, and the only place it may.
//!
//! Prova keeps two kinds of path apart by type (docs/design/portable-paths.md):
//!
//! - **Native** (`Path` / `PathBuf`): for touching the filesystem and spawning processes. Its
//!   string form is whatever the OS uses, so it is never an identity.
//! - **Portable** ([`RelativePathBuf`]): for anything that is an identity or crosses machines —
//!   claim addresses, proof directories, report and junit keys, baselines, paths handed to Lua.
//!   Always `/`-separated and relative to a stated root, on every OS.
//!
//! Crossing between them goes through this module: [`relative`] / [`from_relative`] to make a
//! portable path, `RelativePath::to_path(root)` to get a native one back. Absolute paths shown to
//! people or Lua leave through `modules::emit_path`; URLs through [`file_url`]; canonical paths
//! come from [`canonicalize`], which never carries the Windows `\\?\` prefix.

use std::path::{Component, Path, PathBuf};

pub use relative_path::{RelativePath, RelativePathBuf};

/// The one exit for an absolute path shown to people or to Lua: `/`-separated, no `\\?\\` prefix.
pub use crate::modules::emit_path;

/// `path` relative to `root`, as a portable path. `None` when `path` is not under `root`.
///
/// Non-UTF-8 components are converted lossily: a portable path is a string by definition.
pub fn relative(root: &Path, path: &Path) -> Option<RelativePathBuf> {
    path.strip_prefix(root).ok().map(from_relative)
}

/// An already-relative native path as a portable one: its normal components joined with `/`.
/// `.` components are dropped; `..`, a root or a drive prefix are kept as written segments, so an
/// odd input stays visible rather than silently rebased.
pub fn from_relative(rel: &Path) -> RelativePathBuf {
    let mut out = RelativePathBuf::new();
    for c in rel.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => out.push(".."),
            Component::Normal(s) => out.push(s.to_string_lossy().as_ref()),
            Component::RootDir | Component::Prefix(_) => out.push(c.as_os_str().to_string_lossy().as_ref()),
        }
    }
    out
}

/// A `file://` URL for an absolute path, correct on every OS (`file:///C:/…` on Windows).
/// Relative paths are resolved against the current directory first.
pub fn file_url(path: &Path) -> String {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    };
    match url::Url::from_file_path(&abs) {
        Ok(u) => u.to_string(),
        // Only a non-absolute path reaches here; render it the portable way rather than fail.
        Err(()) => format!("file://{}", from_relative(&abs)),
    }
}

/// `std::fs::canonicalize` without the Windows verbatim `\\?\` prefix, so a canonical path still
/// compares, strips and prints like the paths around it. Identical to std on Unix.
pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    dunce::canonicalize(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_is_slash_separated_and_rooted() {
        let root = Path::new("project");
        let p = root.join("docs").join("design.md");
        assert_eq!(relative(root, &p).unwrap().as_str(), "docs/design.md");
        assert!(relative(root, Path::new("elsewhere/x")).is_none(), "outside the root is no relative path");
    }

    #[test]
    fn from_relative_drops_dot_and_keeps_parent() {
        assert_eq!(from_relative(Path::new("./a/./b")).as_str(), "a/b");
        assert_eq!(from_relative(Path::new("a/../b")).as_str(), "a/../b");
    }

    #[test]
    fn a_portable_path_round_trips_to_a_native_one() {
        let root = Path::new("project");
        let rel = relative(root, &root.join("src").join("lib.rs")).unwrap();
        assert_eq!(rel.to_path(root), root.join("src").join("lib.rs"));
    }

    #[cfg(unix)]
    #[test]
    fn file_url_is_a_file_url() {
        assert_eq!(file_url(Path::new("/tmp/a b/x.git")), "file:///tmp/a%20b/x.git");
    }

    /// The reason this module exists: on Windows a native relative path renders `\`, and an id
    /// built from it must not.
    #[cfg(windows)]
    #[test]
    fn windows_separators_never_reach_a_portable_path() {
        assert_eq!(from_relative(Path::new(r"docs\guide.md")).as_str(), "docs/guide.md");
        let root = Path::new(r"C:\work\project");
        assert_eq!(relative(root, Path::new(r"C:\work\project\src\deep\proofs")).unwrap().as_str(), "src/deep/proofs");
        assert_eq!(file_url(Path::new(r"C:\Users\me\repo.git")), "file:///C:/Users/me/repo.git");
        assert!(!canonicalize(".").unwrap().to_string_lossy().starts_with(r"\\?\"));
    }
}
