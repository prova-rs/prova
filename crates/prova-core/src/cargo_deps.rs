//! `inputs = { "cargo:dep-info" }` — a cargo leaf's inputs, read from what cargo itself recorded
//! reading (ergon:E/prova-inputs-from-dep-info).
//!
//! A leaf that runs cargo (clippy, nextest, fmt) can't honestly list its inputs as globs: rustc
//! reads `include_str!` paths, and build scripts read what they please (a proto tree, a stub
//! library). Cargo already knows: every compilation writes a dep-info `.d` file naming each file
//! rustc read, and every build script prints `cargo:rerun-if-changed=` for its own reads. This
//! module expands the reserved input into that set, read by value right after the leaf's own run,
//! and the pass is filed with it (crate::reuse::Reads). A later lookup re-digests that stored set,
//! never the build dir as it is then (L m/60180, D m/60195): the build dir holds whatever the last
//! builds there compiled, which may be another command's, or pruned.
//!
//! Why it is sound: a file the NEXT run of this command would newly read can only arrive by a
//! change to a file THIS run read (the `mod` line, the `include_str!`, the build script) or to the
//! manifests and lock, which the author declares beside it. The stored set is read after this
//! leaf's own build, so it holds what its command compiled. It may hold more (another command's
//! units in the same dir), which only keys more. What the expansion can't see is refused, never
//! assumed:
//! - no dep-info after the run (the leaf built nothing) → its pass isn't filed, said by name;
//! - a build script that names no `rerun-if-changed` → its whole package is the input (cargo's
//!   own rule for such a script);
//! - `rerun-if-env-changed=VAR`, and the variables that change what cargo builds (`RUSTFLAGS` and
//!   kin) → their values join the digest;
//! - cargo's config files, the package's and each ancestor's `.cargo/config(.toml)` and
//!   `$CARGO_HOME`'s → read by contents from the root asked at ([`config_digest`]);
//! - `cargo metadata` not answering → nothing filed, said by name.
//!
//! A path outside the package root is judged by value. Under a root something else pins, it's left
//! out: cargo's registry and git checkouts (`Cargo.lock`'s checksum and rev), the toolchain's
//! sysroot (`tools`), and the build dir (derived: OUT_DIR). Any other outside path joins the key by
//! its absolute path and contents. That covers a path dependency in a sibling checkout
//! (`../artichoke`), which `Cargo.lock` records with no hash, so a lock-only key would carry it
//! stale (D m/60136).
//!
//! The dep-info is the last build's, in a build dir this tree may share with another checkout.
//! That's sound because the key holds the read set's paths as well as their contents: a different
//! read set is a different key, never the same key with other bytes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The reserved `inputs` entry this module expands.
pub const DEP_INFO: &str = "cargo:dep-info";

/// The tool a [`DEP_INFO`] leaf's key always asks, declared or not: the expansion leaves the
/// toolchain's sysroot out as pinned, and this answer is that pin (D m/60432).
pub const TOOLCHAIN: &str = "rustc -vV";

/// What the expansion found: root-relative paths (files, and package dirs for scripts that name
/// nothing), absolute paths outside the root that nothing pins, and the names of the variables the
/// builds read (their values are digested by crate::reuse::reads_digest).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Expanded {
    pub paths: Vec<String>,
    pub env: Vec<String>,
}

/// One workspace package: its name and its directory.
#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub dir: PathBuf,
}

/// What `cargo metadata --no-deps` says this expansion needs: where dep-info lives, and the
/// workspace's packages (to resolve a build script's relative paths against its own package).
/// `pinned` holds the roots outside the package whose files something else already keys (cargo's
/// registry and git checkouts, the toolchain's sysroot). The build dir is pinned without being listed.
#[derive(Debug, Clone)]
pub struct Metadata {
    pub build_dir: PathBuf,
    pub packages: Vec<Package>,
    pub pinned: Vec<PathBuf>,
}

/// Read `cargo metadata --no-deps` from `root`, bounded as a tool is. The build directory is
/// `build_directory` when cargo reports one (a configured build-dir), else `target_directory`.
pub fn metadata(root: &Path) -> Result<Metadata, String> {
    let out = crate::reuse::ask_tool(
        "cargo metadata --no-deps --format-version 1 --offline",
        root,
        crate::reuse::TOOL_WITHIN,
    )?;
    let mut meta = parse_metadata(&out)?;
    meta.pinned = pinned_roots(root);
    Ok(meta)
}

/// The roots outside a package that something else keys: `$CARGO_HOME/registry` and `/git` (the
/// lock's checksum and rev pin what's under them) and the toolchain's sysroot (`tools` pins it).
/// A sysroot that doesn't answer is left out, so its files join the key by contents: slower, never
/// wrong.
fn pinned_roots(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = cargo_home() {
        out.push(home.join("registry"));
        out.push(home.join("git"));
    }
    if let Ok(sysroot) = crate::reuse::ask_tool("rustc --print sysroot", root, crate::reuse::TOOL_WITHIN) {
        let sysroot = sysroot.trim();
        if !sysroot.is_empty() {
            out.push(PathBuf::from(sysroot));
        }
    }
    out
}

/// The parse half of [`metadata`], pure.
pub fn parse_metadata(json: &str) -> Result<Metadata, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("cargo metadata did not read as JSON: {e}"))?;
    let dir = v
        .get("build_directory")
        .and_then(serde_json::Value::as_str)
        .or_else(|| v.get("target_directory").and_then(serde_json::Value::as_str))
        .ok_or("cargo metadata named no target or build directory")?;
    let packages = v
        .get("packages")
        .and_then(serde_json::Value::as_array)
        .map(|ps| {
            ps.iter()
                .filter_map(|p| {
                    let name = p.get("name")?.as_str()?.to_string();
                    let manifest = PathBuf::from(p.get("manifest_path")?.as_str()?);
                    Some(Package { name, dir: manifest.parent()?.to_path_buf() })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Metadata { build_dir: PathBuf::from(dir), packages, pinned: Vec::new() })
}

/// Expand [`DEP_INFO`] for the package at `root`: every dep-info file under the build directory,
/// every build script's declared reads, cargo's config files, and the variables cargo's builds
/// read. Refused when there's nothing to read: no dep-info names any file under `root`.
pub fn expand(root: &Path, meta: &Metadata) -> Result<Expanded, String> {
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut pinned: Vec<PathBuf> = meta.pinned.iter().map(|p| normalize(p)).collect();
    pinned.push(normalize(&meta.build_dir));
    let place = |p: &Path| placed(p, root, &root_canon, &pinned);
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut vars: BTreeSet<String> = BTreeSet::new();
    let mut saw_dep_info = false;
    for file in walk_files(&meta.build_dir) {
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.ends_with(".d") {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            for dep in parse_dep_info(&text) {
                match place(Path::new(&dep)) {
                    Placed::Root(rel) => {
                        saw_dep_info = true;
                        paths.insert(rel);
                    }
                    Placed::Outside(abs) => {
                        paths.insert(abs);
                    }
                    Placed::Pinned => {}
                }
            }
        } else if (name == "output" || name == "stdout") && is_build_script_output(&file) {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let package = package_of_output(&file, &meta.packages);
            let declared = parse_build_output(&text);
            match package {
                Some(pkg) if declared.changed.is_empty() => {
                    // A script that names nothing reruns on any change to its package: so do we.
                    match place(&pkg.dir) {
                        // A directory reaches every file under it, but the package root's own
                        // relative name is empty, and "." matches no file: say it as "**".
                        Placed::Root(rel) => {
                            paths.insert(if rel.is_empty() { "**".to_string() } else { rel });
                        }
                        Placed::Outside(abs) => {
                            paths.insert(abs);
                        }
                        Placed::Pinned => {}
                    }
                }
                Some(pkg) => {
                    for p in &declared.changed {
                        match place(&pkg.dir.join(p)) {
                            Placed::Root(rel) | Placed::Outside(rel) => {
                                paths.insert(rel);
                            }
                            Placed::Pinned => {}
                        }
                    }
                }
                None => {}
            }
            vars.extend(declared.env);
        }
    }
    if !saw_dep_info {
        return Err(format!(
            "no dep-info under {} names a file in this package (the leaf built nothing here)",
            meta.build_dir.display()
        ));
    }
    // What changes cargo's build without any file of the package changing (L m/60180's should):
    // its flag variables here, and its config files in [`config_digest`], read from the root it's asked at.
    vars.extend(CARGO_FLAG_VARS.iter().map(|v| (*v).to_string()));
    Ok(Expanded { paths: paths.into_iter().collect(), env: vars.into_iter().collect() })
}

/// The variables that change what cargo builds and appear in no dep-info.
pub const CARGO_FLAG_VARS: [&str; 5] =
    ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_BUILD_TARGET"];

/// Cargo's config files as cargo reads them for a build at `root`: `.cargo/config.toml` and
/// `.cargo/config` in the root and each ancestor, nearest first, then `$CARGO_HOME`'s. A file that
/// exists joins by its place (nearest first) and contents. An absent one adds nothing, so two
/// checkouts with no config above them agree, and a config appearing anywhere moves the digest.
/// Read from the root it's asked at, at filing and at lookup alike, never a stored path list.
pub fn config_digest(root: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut dirs: Vec<PathBuf> = root.ancestors().map(|d| d.join(".cargo")).collect();
    dirs.extend(cargo_home());
    for (i, dir) in dirs.iter().enumerate() {
        for name in ["config.toml", "config"] {
            if let Ok(text) = std::fs::read_to_string(dir.join(name)) {
                parts.push(format!("{i}:{name}"));
                parts.push(text);
            }
        }
    }
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    crate::modules::digest_of_parts(&refs)
}

/// `$CARGO_HOME`, else `$HOME/.cargo`.
fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
}

/// The dependency paths a `.d` file lists, every target's, with `\ ` unescaped. A line is
/// `target: dep dep …`; a line with no colon-space separator names no dependency.
pub fn parse_dep_info(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((_, deps)) = split_target(line) else { continue };
        let mut cur = String::new();
        let mut chars = deps.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek() == Some(&' ') => {
                    cur.push(' ');
                    chars.next();
                }
                ' ' | '\t' => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(c),
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

/// A dep-info line's target and its dependencies: split at the first `: ` that isn't escaped (a
/// Windows drive's `C:` is followed by `\`, never a space).
fn split_target(line: &str) -> Option<(&str, &str)> {
    let i = line.find(": ")?;
    Some((&line[..i], &line[i + 2..]))
}

/// What a build script's `output` declares it reads.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Declared {
    pub changed: Vec<String>,
    pub env: Vec<String>,
}

/// Parse a build script's `output`: `cargo:rerun-if-changed=` and `cargo:rerun-if-env-changed=`,
/// in either spelling (`cargo:` and `cargo::`).
pub fn parse_build_output(text: &str) -> Declared {
    let mut d = Declared::default();
    for line in text.lines() {
        let rest = line.strip_prefix("cargo::").or_else(|| line.strip_prefix("cargo:"));
        let Some(rest) = rest else { continue };
        if let Some(p) = rest.strip_prefix("rerun-if-changed=") {
            d.changed.push(p.to_string());
        } else if let Some(v) = rest.strip_prefix("rerun-if-env-changed=") {
            d.env.push(v.to_string());
        }
    }
    d
}

/// A build script's report of its run, in either build-dir layout: the classic
/// `…/build/<package>-<16 hex>/output`, or the newer `…/build/<package>/<16 hex>/run/stdout`. Each
/// sits beside the run's `root-output`, which no other file has.
fn is_build_script_output(file: &Path) -> bool {
    let Some(parent) = file.parent() else { return false };
    if !parent.join("root-output").exists() {
        return false;
    }
    let up = |p: &Path, n: usize| {
        p.ancestors().nth(n).and_then(|g| g.file_name()).and_then(|n| n.to_str()).map(str::to_owned)
    };
    match file.file_name().and_then(|n| n.to_str()) {
        Some("output") => up(parent, 1).as_deref() == Some("build"),
        Some("stdout") => {
            parent.file_name().and_then(|n| n.to_str()) == Some("run") && up(parent, 3).as_deref() == Some("build")
        }
        _ => false,
    }
}

/// The workspace package whose build script wrote the report. Classic layout: its dir is
/// `<name>-<16 hex>`, a package name's dashes kept. Newer layout: `<name>/<16 hex>/run`.
fn package_of_output<'a>(output: &Path, packages: &'a [Package]) -> Option<&'a Package> {
    let parent = output.parent()?;
    let is_hash = |h: &str| h.len() == 16 && h.chars().all(|c| c.is_ascii_hexdigit());
    let name = if parent.file_name()?.to_str()? == "run" {
        let hash_dir = parent.parent()?;
        is_hash(hash_dir.file_name()?.to_str()?).then_some(())?;
        hash_dir.parent()?.file_name()?.to_str()?.to_string()
    } else {
        let (stem, hash) = parent.file_name()?.to_str()?.rsplit_once('-')?;
        is_hash(hash).then_some(())?;
        stem.to_string()
    };
    packages.iter().find(|p| p.name == name)
}

/// Where a read path stands for the key: under the package root (keyed root-relative), under a
/// pinned root (left out), or anywhere else outside (keyed by its absolute path and contents).
#[derive(Debug, PartialEq, Eq)]
enum Placed {
    Root(String),
    Pinned,
    Outside(String),
}

fn placed(path: &Path, root: &Path, root_canon: &Path, pinned: &[PathBuf]) -> Placed {
    if let Some(rel) = under_root(path, root, root_canon) {
        return Placed::Root(rel);
    }
    let abs = normalize(&if path.is_absolute() { path.to_path_buf() } else { root.join(path) });
    if pinned.iter().any(|p| abs.starts_with(p)) {
        return Placed::Pinned;
    }
    Placed::Outside(abs.to_string_lossy().replace('\\', "/"))
}

/// `path` relative to `root` (`/`-separated), when it lies under it, else `None`. Relative paths
/// in dep-info are the workspace root's; `..` segments resolve lexically first.
fn under_root(path: &Path, root: &Path, root_canon: &Path) -> Option<String> {
    let abs = if path.is_absolute() { path.to_path_buf() } else { root.join(path) };
    let abs = normalize(&abs);
    let rel = abs.strip_prefix(normalize(root)).ok().or_else(|| abs.strip_prefix(root_canon).ok())?;
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// `..` and `.` resolved without touching the disk.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Directories under a build dir that hold no dep-info and no script report, and can hold most of
/// its bytes: never entered (rule 4: a build dir is tens of GB). `out` is entered: the newer layout
/// keeps each unit's dep-info there.
const NOT_ENTERED: [&str; 4] = ["incremental", ".fingerprint", "fingerprint", "doc"];

/// How deep a dep-info or a script's report sits under the build dir: the newer layout's
/// `<target>/<profile>/build/<pkg>/<hash>/run/stdout` is the deepest, at 6.
const WALK_DEPTH: usize = 6;

/// The files under `dir` a dep-info read can need, depth-first, bounded by [`WALK_DEPTH`] and never
/// entering [`NOT_ENTERED`]. Symlinks are not followed, and a dir that doesn't read is empty.
fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((d, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                let skip = e.file_name().to_str().is_some_and(|n| NOT_ENTERED.contains(&n));
                if !skip && depth < WALK_DEPTH {
                    stack.push((e.path(), depth + 1));
                }
            } else if ft.is_file() {
                out.push(e.path());
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "cargo_deps_tests.rs"]
mod tests;
