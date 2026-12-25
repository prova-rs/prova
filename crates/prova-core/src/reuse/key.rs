//! The verdict key: every part a carried verdict may depend on, each named, and one pure digest of
//! them (docs/plans/resume.md#phase-2-as-built-2026-10-29, "The verdict key").
//!
//! A leaf's verdict depends on more than its inputs' bytes: the compiler that built what it ran,
//! the host's Nix profile its tools came from, what cargo reads from the environment, the variables
//! the leaf names, its own definition, and the Prova and package versions that judged it. Each is a
//! part of [`Key`], so a change to any one of them is another key, and the verdict is earned again.
//! The tree the verdict was earned on is not a part: a rebase that leaves every part alone carries.
//!
//! The digest is pure. What it reads from the host is gathered once per run by [`HostFacts::gather`],
//! from what a run hands it, so a proof can move each part alone.

use std::path::Path;

use crate::reuse::ToolAnswer;

/// The prefix of an `inputs` entry that names an environment variable: `env:RUSTFLAGS` keys the
/// leaf on that variable's value (`<unset>` when unset), never on a path.
pub const ENV_PREFIX: &str = "env:";

/// One leaf's key, part by part. Every field joins the digest, length-prefixed, in this order.
#[derive(Debug, Clone, Copy)]
pub struct Key<'a> {
    /// The key's version tag ([`crate::reuse::KEY_VERSION`]).
    pub version: &'a str,
    /// The leaf's id: its file-qualified path.
    pub leaf: &'a str,
    /// Its proof file, root-relative.
    pub file: &'a str,
    /// Its definition: the proof file's digest.
    pub definition: &'a str,
    /// The digest of its declared inputs' contents.
    pub inputs: &'a str,
    /// The digest of its declared tools' answers.
    pub tools: &'a str,
    /// The digest of the variables it names (`env:<NAME>` entries).
    pub env: &'a str,
    /// What the host answered once for the run.
    pub host: &'a HostFacts,
    /// The digest of the packages the run resolved (the standards among them).
    pub packages: &'a str,
    /// The Prova version that judged it: its version, never the binary's fingerprint, which carries
    /// the executable's path and mtime and so would never match across machines or checkouts.
    pub prova: &'a str,
}

impl Key<'_> {
    /// The key, as one digest of its parts, each length-prefixed so no two questions share a byte stream.
    #[must_use]
    pub fn digest(&self) -> String {
        let h = self.host;
        crate::modules::digest_of_parts(&[
            self.version,
            self.leaf,
            self.file,
            self.definition,
            self.prova,
            self.inputs,
            self.tools,
            self.env,
            &h.toolchain,
            &h.xcode,
            &h.nix,
            &h.cargo_env,
            self.packages,
        ])
    }
}

/// What the host answers once for a run: the parts of every key that no leaf declares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostFacts {
    /// `rustc -vV` as the package root resolves it (its rust-toolchain.toml honoured), or `absent`.
    pub toolchain: String,
    /// The selected Xcode: its developer dir and the bytes of its version.plist, or `absent`.
    pub xcode: String,
    /// The Nix profiles' store paths: the system's and the user's, each or `absent`.
    pub nix: String,
    /// What cargo reads from the environment that changes a build ([`cargo_env`]).
    pub cargo_env: String,
}

/// What [`HostFacts::gather`] reads, handed in so a proof can set each alone.
pub struct HostReads<'a> {
    /// The environment.
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// Every variable set, for [`cargo_env`].
    pub vars: &'a dyn Fn() -> Vec<(String, String)>,
    /// Ask a command line for its stdout, bounded (crate::reuse::ask_tool).
    pub ask: &'a dyn Fn(&str) -> ToolAnswer,
    /// Whether a program is on the PATH: one that isn't answers `absent`, never a failure.
    pub found: &'a dyn Fn(&str) -> bool,
    /// Follow a link to where it ends, or `None` when nothing is there.
    pub resolve: &'a dyn Fn(&Path) -> Option<std::path::PathBuf>,
    /// A file's bytes, or `None`.
    pub read: &'a dyn Fn(&Path) -> Option<Vec<u8>>,
}

const ABSENT: &str = "absent";

impl HostFacts {
    /// Gather the host's parts once. `Err` when the compiler is there and didn't answer: every keyed
    /// leaf then executes, never carried on a toolchain nobody read.
    pub fn gather(r: &HostReads<'_>) -> Result<HostFacts, String> {
        let toolchain = if (r.found)("rustc") { (r.ask)(crate::cargo_deps::TOOLCHAIN)? } else { ABSENT.to_string() };
        Ok(HostFacts { toolchain, xcode: xcode(r), nix: nix(r), cargo_env: cargo_env((r.vars)()) })
    }
}

/// The selected Xcode, read from files and never by running it: `DEVELOPER_DIR`, else the link
/// `xcode-select` keeps, resolved, and the version.plist of the Xcode that holds it.
fn xcode(r: &HostReads<'_>) -> String {
    let link = (r.env)("DEVELOPER_DIR").map_or_else(|| "/var/db/xcode_select_link".into(), std::path::PathBuf::from);
    let Some(dir) = (r.resolve)(&link) else { return ABSENT.to_string() };
    let plist = dir.parent().map(|contents| contents.join("version.plist"));
    let version = plist.and_then(|p| (r.read)(&p)).map_or_else(|| ABSENT.to_string(), |b| hex_digest(&b));
    format!("{}\n{version}", dir.display())
}

/// The system's Nix profile and the user's, each by the store path it resolves to.
fn nix(r: &HostReads<'_>) -> String {
    let user = (r.env)("HOME").map(|h| Path::new(&h).join(".nix-profile"));
    [Some(std::path::PathBuf::from("/run/current-system")), user]
        .into_iter()
        .map(|p| p.and_then(|p| (r.resolve)(&p)).map_or_else(|| ABSENT.to_string(), |p| p.display().to_string()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What cargo reads from the environment that changes what it builds, sorted, one `NAME=value` a
/// line: the flags, the compiler, the build and profile settings, and each target's; and what a
/// build script's C toolchain reads: the compilers and their flags, in the cc crate's plain,
/// `_<target>`, `TARGET_` and `HOST_` forms, the SDK, the deployment target and the Xcode in use.
/// A wrapper (`RUSTC_WRAPPER`), a cache and `PATH` change no bytes, and stay out. Where a
/// build is put (`CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`, `CARGO_BUILD_BUILD_DIR`) and how many
/// jobs build it are left out: they change neither its bytes nor its verdict, and keying them would
/// tie a verdict to one checkout. A profile and features a leaf's command names are its definition.
#[must_use]
pub fn cargo_env(vars: Vec<(String, String)>) -> String {
    const NAMED: [&str; 10] = [
        "RUSTFLAGS",
        "RUSTDOCFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_ENCODED_RUSTDOCFLAGS",
        "RUSTC",
        "RUSTC_BOOTSTRAP",
        "SDKROOT",
        "MACOSX_DEPLOYMENT_TARGET",
        "IPHONEOS_DEPLOYMENT_TARGET",
        "DEVELOPER_DIR",
    ];
    const PREFIXES: [&str; 3] = ["CARGO_BUILD_", "CARGO_PROFILE_", "CARGO_TARGET_"];
    // The cc crate's, each also read as `<NAME>_<target>`, `TARGET_<NAME>` and `HOST_<NAME>`.
    const C_TOOLCHAIN: [&str; 9] =
        ["CC", "CXX", "AR", "RANLIB", "CFLAGS", "CXXFLAGS", "CPPFLAGS", "ARFLAGS", "LDFLAGS"];
    let c_side = |n: &str| {
        let bare = n.strip_prefix("TARGET_").or_else(|| n.strip_prefix("HOST_")).unwrap_or(n);
        C_TOOLCHAIN.iter().any(|c| bare == *c || n.strip_prefix(c).is_some_and(|rest| rest.starts_with('_')))
    };
    const WHERE: [&str; 4] =
        ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "CARGO_BUILD_JOBS"];
    let mut lines: Vec<String> = vars
        .into_iter()
        .filter(|(n, _)| NAMED.contains(&n.as_str()) || PREFIXES.iter().any(|p| n.starts_with(p)) || c_side(n))
        .filter(|(n, _)| !WHERE.contains(&n.as_str()))
        .map(|(n, v)| format!("{n}={v}"))
        .collect();
    lines.sort();
    lines.join("\n")
}

/// The variables a leaf names (`env:<NAME>` entries), sorted, each `NAME=value` or `NAME=<unset>`.
#[must_use]
pub fn env_digest(inputs: &[String], env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut names: Vec<&str> = inputs.iter().filter_map(|i| i.strip_prefix(ENV_PREFIX)).collect();
    if names.is_empty() {
        return "no-env".to_string();
    }
    names.sort_unstable();
    names.dedup();
    let lines: Vec<String> =
        names.iter().map(|n| format!("{n}={}", env(n).unwrap_or_else(|| "<unset>".to_string()))).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    crate::modules::digest_of_parts(&refs)
}

/// Is `name` a variable name an `env:` entry may give: a letter or `_`, then letters, digits or `_`.
#[must_use]
pub fn is_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The run's packages, by name and content: each package's module root digested whole (or its one
/// file), sorted by name. A package that moves, the standards above all, is another key.
#[must_use]
pub fn packages_digest(packages: &[(String, std::path::PathBuf, bool)]) -> String {
    let mut parts: Vec<(String, String)> = packages
        .iter()
        .map(|(name, path, dir)| {
            let d = if *dir {
                crate::modules::digest_paths_relative(&["**".to_string()], path)
            } else {
                crate::reuse::file_digest(path)
            };
            (name.clone(), d)
        })
        .collect();
    parts.sort();
    parts.dedup();
    let flat: Vec<&str> = parts.iter().flat_map(|(n, d)| [n.as_str(), d.as_str()]).collect();
    crate::modules::digest_of_parts(&flat)
}

/// Whether `program` is a file in one of `path`'s directories: one that isn't is absent, a value of
/// its own, never a failure.
#[must_use]
pub fn on_path(program: &str, path: Option<&std::ffi::OsStr>) -> bool {
    path.is_some_and(|p| std::env::split_paths(p).any(|dir| dir.join(program).is_file()))
}

fn hex_digest(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

#[cfg(test)]
#[path = "key_tests.rs"]
mod tests;
