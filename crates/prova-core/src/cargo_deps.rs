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
//! The dep-info is the last build's, in a build dir this tree may share with another checkout, or
//! one an older build left (a leaf whose cargo built elsewhere this run). Dep-info paths are
//! relative to the root that built them, so another tree's units would read as ours. Each unit is
//! judged by cargo's own freshness rule against THIS tree ([`fresh_here`]): one naming a file this
//! tree lacks, or a file newer than its record, is a unit cargo would rebuild here, and is left
//! out. What's left is what cargo would use as it is, so a warm dir where the leaf built nothing
//! still files. A dir holding nothing fresh is refused by name, never filed as an older read set.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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
///
/// `run_began` is when this run started, handed in (rule 3): a unit is judged fresh against the
/// tree as it stood then, so a file another leaf touched later never makes a unit this run used
/// read as another tree's ([`fresh_here`]).
pub fn expand(root: &Path, meta: &Metadata, run_began: SystemTime) -> Result<Expanded, String> {
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut pinned: Vec<PathBuf> = meta.pinned.iter().map(|p| normalize(p)).collect();
    pinned.push(normalize(&meta.build_dir));
    let place = |p: &Path| placed(p, root, &root_canon, &pinned);
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let mut vars: BTreeSet<String> = BTreeSet::new();
    let mut saw_dep_info = false;
    let mut would_rebuild = 0usize;
    for file in walk_files(&meta.build_dir) {
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if name.ends_with(".d") {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let deps = parse_dep_info(&text);
            if !fresh_here(&file, deps.iter().map(PathBuf::from), root, &place, run_began, Missing::Stale) {
                would_rebuild += 1;
                continue;
            }
            for dep in deps {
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
            let script_reads = package.map(|pkg| declared.changed.iter().map(|p| pkg.dir.join(p)).collect::<Vec<_>>());
            if !fresh_here(&file, script_reads.unwrap_or_default(), root, &place, run_began, Missing::Reruns) {
                would_rebuild += 1;
                continue;
            }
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
        let stale = match would_rebuild {
            0 => String::new(),
            1 => "; 1 unit there would rebuild against this tree, so its reads aren't this tree's".to_string(),
            n => format!("; {n} units there would rebuild against this tree, so their reads aren't this tree's"),
        };
        return Err(format!(
            "no dep-info under {} names a file in this package (the leaf built nothing here, or built in another dir){stale}",
            meta.build_dir.display()
        ));
    }
    // What changes cargo's build without any file of the package changing (L m/60180's should):
    // its flag variables here, and its config files in [`config_digest`], read from the root it's asked at.
    vars.extend(CARGO_FLAG_VARS.iter().map(|v| (*v).to_string()));
    Ok(Expanded { paths: paths.into_iter().collect(), env: vars.into_iter().collect() })
}

/// What a read path that isn't there says of its unit, by cargo's own rule.
#[derive(Clone, Copy)]
enum Missing {
    /// rustc's dep-info: a source gone means cargo rebuilds, and the new dep-info won't name it.
    Stale,
    /// A script's `rerun-if-changed` path: cargo reruns such a script on every build, so its report
    /// is always this build's, and the path being absent says nothing against it.
    Reruns,
}

/// Whether cargo would call the unit whose dep-info or script report is `record` fresh against the
/// tree at `root` as it stood when the run began: every file it names that nothing pins is there
/// (for dep-info), and none is newer than the record, unless it changed after `run_began` (cargo's
/// own rule, by mtime). A unit that would rebuild here was built from another tree: another
/// checkout sharing the build dir, an older build, or a dir the leaf's cargo didn't use this run.
/// Its relative paths resolve against ours, so its read set isn't ours, and it is left out
/// (ergon:E/dep-info-leafs-own-build-dir, L m/60705).
///
/// Leaving a unit out is only sound for a unit this run's cargo didn't use, so every doubt keeps
/// it, since a kept unit only keys more: a file changed after the run began (another leaf touched
/// it, after this unit was built), and a directory a script names (its files join the key through
/// it whatever their times).
fn fresh_here(
    record: &Path,
    reads: impl IntoIterator<Item = PathBuf>,
    root: &Path,
    place: &dyn Fn(&Path) -> Placed,
    run_began: SystemTime,
    missing: Missing,
) -> bool {
    let Some(at) = mtime(record) else { return false };
    reads.into_iter().all(|p| {
        if place(&p) == Placed::Pinned {
            return true;
        }
        let abs = if p.is_absolute() { p } else { root.join(p) };
        match std::fs::metadata(&abs) {
            Ok(m) if m.is_dir() => true,
            Ok(m) => m.modified().is_ok_and(|t| t <= at || t >= run_began),
            Err(_) => matches!(missing, Missing::Reruns),
        }
    })
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// The variables that name where cargo builds.
const DIR_VARS: [&str; 3] = ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "CARGO_BUILD_TARGET_DIR"];

/// Why a command this run launched may build in a dir other than the one the expansion reads, or
/// `None`. The expansion reads the dir `cargo metadata` names in prova's own environment, at the
/// package root; a leaf whose cargo built elsewhere leaves that dir holding another build's units,
/// some genuinely fresh for this tree (an identical build script), so the set it files would lack
/// what the leaf read (ergon:E/dep-info-leafs-own-build-dir). Judged where prova launches it, by its
/// words, its `env` overlay and its `cwd`:
/// - a dir variable set to another value than prova's own (`own`), `--target-dir`, a `--config`
///   naming a dir, or a dir variable assigned inside a shell string;
/// - a cargo command that builds in another workspace, whose cargo then uses that workspace's dir
///   (D m/61396): its `cwd` outside `root`, a `--manifest-path` outside it, or a `cd` in a shell
///   string to a target that doesn't read as inside it. Judged for cargo commands only, so a `cd`
///   into a tempdir costs no repo its reuse. With no `root`, nothing is judged by place (the run
///   files no dep-info then anyway). Pure but for normalising a relative `cwd` against `here`.
pub fn elsewhere(
    words: &[String],
    env: &[(String, String)],
    cwd: Option<&str>,
    (root, here): (Option<&Path>, &Path),
    own: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    for (k, v) in env {
        if DIR_VARS.contains(&k.as_str()) && own(k).as_deref() != Some(v.as_str()) {
            return Some(format!("a command's env sets {k}={v}"));
        }
    }
    for w in words {
        if w == "--target-dir" || w.starts_with("--target-dir=") {
            return Some("a command passes --target-dir".to_string());
        }
        if w.contains("build.target-dir") || w.contains("build.build-dir") {
            return Some(format!("a command's config names its dir ({w})"));
        }
        if let Some(var) = DIR_VARS.iter().find(|v| w.contains(&format!("{v}="))) {
            return Some(format!("a shell command assigns {var}"));
        }
    }
    let cargo = words.iter().any(|w| Path::new(w).file_name().is_some_and(|n| n == "cargo"));
    let root = root.filter(|_| cargo)?;
    let root = normalize(root);
    let outside = |p: &str| {
        let p = Path::new(p);
        !normalize(&if p.is_absolute() { p.to_path_buf() } else { here.join(p) }).starts_with(&root)
    };
    if let Some(dir) = cwd.filter(|d| outside(d)) {
        return Some(format!("a cargo command runs in {dir}, outside the package"));
    }
    for (i, w) in words.iter().enumerate() {
        let manifest = w
            .strip_prefix("--manifest-path=")
            .or_else(|| (w == "--manifest-path").then(|| words.get(i + 1).map(String::as_str)).flatten());
        if let Some(m) = manifest.filter(|m| outside(m)) {
            return Some(format!("a cargo command names --manifest-path {m}, outside the package"));
        }
        // A `cd` in a shell string: inside only when it reads as inside, relative to where the command starts.
        if w == "cd" {
            let start = cwd.map_or_else(|| here.to_path_buf(), |c| here.join(c));
            let target = words.get(i + 1).map(|t| t.trim_end_matches([';', '&']).to_string()).unwrap_or_default();
            let to = if Path::new(&target).is_absolute() { PathBuf::from(&target) } else { start.join(&target) };
            if target.is_empty()
                || target.starts_with('$')
                || target.starts_with('~')
                || !normalize(&to).starts_with(&root)
            {
                return Some(format!("a shell command runs cargo after `cd {target}`, outside the package"));
            }
        }
    }
    None
}

/// A command prova launched, as the run's watch reads it: an argv run directly, or one string run
/// through a shell (`shell.run("…")`), whose words no parse can honestly read.
pub enum Launched<'a> {
    Argv(&'a [String]),
    Shell(&'a str),
}

/// The cargo subcommands a run may launch and still file its dep-info (E m/62443, L m/62447, D
/// m/62449), with `nextest run` beside them: each builds this workspace with cargo itself, so its
/// units land in the dir the expansion reads, and [`elsewhere`] judges the rest of its words.
const READ_VERBS: [&str; 7] = ["build", "check", "clippy", "test", "doc", "fmt", "bench"];

/// Why a command this run launched is one prova can't read, or `None` when it's an argv cargo
/// command running a subcommand in [`READ_VERBS`] (or `nextest run`). An allow-list, because no
/// parse of what a command may do closes it: a shell string (`sh -c "cd ../other && cargo build"`,
/// a subshell, `pushd`), a script, `make`, `env -C`, each can run cargo in another workspace. So
/// any shell string, any program that isn't cargo, `cargo run` (it runs arbitrary code), an alias
/// or external subcommand (`cargo xtask`), and a flag before the subcommand (`cargo -C dir build`)
/// is refused by name, and the run files no `cargo:dep-info` pass. The program is judged by the
/// file name of the path the spawn would run (`resolve`: argv0 through PATH), not by its spelling;
/// rustup's `cargo +toolchain` is cargo, judged by the subcommand after it.
pub fn unreadable(launched: &Launched<'_>, resolve: &dyn Fn(&str) -> Option<PathBuf>) -> Option<String> {
    let argv = match launched {
        Launched::Shell(s) => return Some(format!("a command prova can't read ran: `{}` (a shell string)", shown(s))),
        Launched::Argv(argv) => *argv,
    };
    let whole = shown(&argv.join(" "));
    let Some(program) = argv.first() else { return Some("an empty command ran".to_string()) };
    let Some(path) = resolve(program) else {
        return Some(format!("a command prova can't read ran: `{whole}` (`{program}` isn't on PATH)"));
    };
    if path.file_name().is_none_or(|n| n != "cargo") {
        return Some(format!("a command prova can't read ran: `{whole}`"));
    }
    let mut rest = &argv[1..];
    if rest.first().is_some_and(|w| w.starts_with('+')) {
        rest = &rest[1..];
    }
    match rest {
        [verb, ..] if READ_VERBS.contains(&verb.as_str()) => None,
        [nextest, run, ..] if nextest == "nextest" && run == "run" => None,
        [verb, ..] if verb == "run" => Some(format!("`cargo run` runs arbitrary code: `{whole}`")),
        [flag, ..] if flag.starts_with('-') => {
            Some(format!("a cargo command prova can't read ran (`{flag}` before its subcommand): `{whole}`"))
        }
        [verb, ..] => Some(format!("`cargo {verb}` is an alias or external subcommand: `{whole}`")),
        [] => Some(format!("a cargo command with no subcommand ran: `{whole}`")),
    }
}

/// A command as a reason names it: on one line, cut at 60 characters.
fn shown(s: &str) -> String {
    const MAX: usize = 60;
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= MAX {
        return flat;
    }
    format!("{}…", flat.chars().take(MAX - 1).collect::<String>())
}

/// The path a spawn of `program` would run: a name with a `/` as it's spelled, any other through
/// `path` (the command's PATH), the first executable file there.
pub fn resolve_program(program: &str, path: Option<&str>) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    std::env::split_paths(path?).map(|d| d.join(program)).find(|p| std::fs::metadata(p).is_ok_and(|m| executable(&m)))
}

#[cfg(unix)]
fn executable(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    m.is_file() && m.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(m: &std::fs::Metadata) -> bool {
    m.is_file()
}

/// What one run's commands said of where they built (ergon:E/dep-info-leafs-own-build-dir): kept in that run's own
/// Lua state, so a process serving many runs at once (prova's MCP face) never mixes them (L m/61395, D m/61396).
/// The run's Summary carries it out (`Summary::dep_info_elsewhere`), as `build_dir` is (D m/34505).
pub struct Watch {
    root: Option<PathBuf>,
    reason: std::sync::Mutex<Option<String>>,
}

/// Start watching for this run's Lua state, judging places against `root`.
pub fn watch(lua: &mlua::Lua, root: Option<&Path>) {
    lua.set_app_data(Watch { root: root.map(Path::to_path_buf), reason: std::sync::Mutex::new(None) });
}

/// Judge a command this run is launching: first whether prova can read it at all ([`unreadable`]), then whether it
/// builds elsewhere ([`elsewhere`]). The run keeps its first reason, so the refusal is said once, naming the first
/// command it couldn't read. A state not watched notes nothing.
pub fn note(lua: &mlua::Lua, launched: &Launched<'_>, env: &[(String, String)], cwd: Option<&str>) {
    let Some(watch) = lua.app_data_ref::<Watch>() else { return };
    let mut reason = watch.reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if reason.is_some() {
        return;
    }
    // The PATH the spawn resolves argv0 through: the command's env overlay's, else prova's own.
    let path =
        env.iter().rev().find(|(k, _)| k == "PATH").map(|(_, v)| v.clone()).or_else(|| std::env::var("PATH").ok());
    let resolve = |p: &str| resolve_program(p, path.as_deref());
    *reason = unreadable(launched, &resolve).or_else(|| {
        let Launched::Argv(words) = launched else { return None };
        let here = std::env::current_dir().unwrap_or_default();
        let own = |k: &str| std::env::var(k).ok();
        elsewhere(words, env, cwd, (watch.root.as_deref(), &here), &own)
    });
}

/// This run's reason, if any of its commands built elsewhere: no [`DEP_INFO`] pass of the run is filed then. Judged
/// per run, never per leaf: it costs reuse, never a verdict.
pub fn watched(lua: &mlua::Lua) -> Option<String> {
    lua.app_data_ref::<Watch>().and_then(|w| w.reason.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone())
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
