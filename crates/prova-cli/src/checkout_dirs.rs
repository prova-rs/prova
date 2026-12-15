//! Two checkouts never share a cargo target (ergon:E/prova-worktree-own-target, C).
//!
//! Cargo names a path crate's units by its workspace-relative path and judges them fresh by mtime, so two checkouts of
//! one repo building into one target dir (or one build dir) compile each other's crates: a worktree's crate linked
//! against its sibling tree's newer one (E0533, E0004 on code the worktree doesn't have). In a gate that's a green or a
//! red that isn't the head's. The dirs reach a checkout from outside it: a session launched in one checkout exports
//! `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR` for it (Horai's `horai home`), and every worktree that session makes
//! inherits the pair; an enclosing checkout's `.cargo/config.toml` is read from a nested one too. An inherited value
//! can't be told from an explicit one, so a run judges the dirs cargo resolved, by whose they are:
//!
//! - The checkout is the nearest directory at or above the run holding `.git`: a dir (a clone) or a file (a linked
//!   worktree). A worktree nested inside another checkout is its own checkout.
//! - A dir inside the checkout is its own. Else a dir's owner record says whose it is: prova's claim
//!   ([`CLAIM`], written in the dir) or the space's `SOURCE` beside it (Horai's ship targets), when the checkout it
//!   names still stands. An unclaimed dir seen from a checkout nested inside another is presumed the enclosing one's
//!   when it was inherited: an env var named it, or cargo resolves the enclosing checkout to it too. One only this
//!   checkout resolves (cargo's `build-dir` templated by `{workspace-path-hash}`) was never the enclosing one's. Any
//!   other unclaimed dir is claimed for this checkout, and kept.
//! - A dir that is another checkout's is replaced, and said by name. Target and build dir are kept together or
//!   replaced together, never one of each. The replacement lands in the displaced space's ROOT, on the same volume,
//!   under its catch-all class: `<root>/unregistered/checkout-<hash>/{target,build}`, keyed by the checkout's
//!   canonical path and claimed for it by value. The root is found by value: the nearest ancestor of the displaced dir
//!   holding an `unregistered/` dir. Horai's space scan reads each top-level dir of the root as a class and finds
//!   unopened builds only under `unregistered/`, so a pair anywhere else in the root (beside `warm/<space>`, say) is
//!   never measured, aged or reclaimed: unbounded growth (L, m/62730). A worktree builds tens of GB; build output off
//!   the space root, on the internal drive, is how MB16's disk filled (2026-11-29). Only an inherited dir with no
//!   space root above it falls back to `<checkout>/target`, said.
//!
//! Outside a checkout nothing is judged, and a run resolves as before.

use std::path::{Path, PathBuf};

/// The owner record prova keeps in a cargo dir: the checkout it is for, one path.
pub(crate) const CLAIM: &str = ".prova-checkout";

/// The owner record a space keeps beside its dirs (Horai's ship targets: `<space>/SOURCE`, `<space>/target`).
const SOURCE: &str = "SOURCE";

/// Whose a cargo dir is, seen from one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Owner {
    /// This checkout's: inside it, or claimed for it.
    Here,
    /// Another standing checkout's, by its record or presumed (named).
    Other(PathBuf),
    /// Nobody's yet: no record, or one naming a checkout that no longer stands.
    Unclaimed,
}

/// What a run does with its checkout's cargo dirs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Settled {
    /// Keep them as cargo resolved them, claiming the unclaimed ones for this checkout.
    Keep { claim: Vec<PathBuf> },
    /// Use `own` in place of each `(dir, whose)` that is another checkout's.
    Replace { own: Own, foreign: Vec<(PathBuf, PathBuf)> },
}

/// A checkout's own cargo dirs, when the ones it inherited are another checkout's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Own {
    pub(crate) target: PathBuf,
    pub(crate) build: PathBuf,
    /// The space they make up (claimed whole), or `None` for the fallback `<checkout>/target`.
    pub(crate) space: Option<PathBuf>,
}

/// The space name a checkout's own dirs take in a space root: `checkout-<12 hex of sha256(canonical path)>`.
pub(crate) fn space_name(checkout: &Path) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(checkout.display().to_string().as_bytes());
    format!("checkout-{}", &hex::encode(digest)[..12])
}

/// A space root's catch-all class dir: where Horai's scan finds the builds no class registered.
pub(crate) const UNREGISTERED: &str = "unregistered";

/// Where `checkout`'s own dirs go, given the inherited dir `displaced` it may not use:
/// `<root>/unregistered/checkout-<hash>/{target,build}`, where `<root>` is the nearest ancestor of `displaced` that
/// `has_unregistered`, never climbing through a checkout (`is_checkout`: a checkout's dirs are no space's); else
/// `<checkout>/target`. Pure.
pub(crate) fn own_dirs(
    checkout: &Path,
    displaced: &Path,
    is_checkout: &dyn Fn(&Path) -> bool,
    has_unregistered: &dyn Fn(&Path) -> bool,
) -> Own {
    let root = displaced.ancestors().skip(1).take_while(|d| !is_checkout(d)).find(|d| has_unregistered(d));
    match root {
        Some(root) => {
            let space = root.join(UNREGISTERED).join(space_name(checkout));
            Own { target: space.join("target"), build: space.join("build"), space: Some(space) }
        }
        None => Own { target: checkout.join("target"), build: checkout.join("target"), space: None },
    }
}

/// The checkout at or above `dir`: the nearest ancestor holding `.git`, a dir or a file.
pub(crate) fn checkout_of(dir: &Path) -> Option<PathBuf> {
    dir.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

/// Whose `dir` is, seen from `checkout`. Pure over its readings: `place` is the checkout `dir` sits in (if any),
/// `record` the checkout its owner record names (if any), `stands` whether a named checkout is still there.
pub(crate) fn owner(
    checkout: &Path,
    place: Option<&Path>,
    record: Option<&Path>,
    stands: &dyn Fn(&Path) -> bool,
) -> Owner {
    if place == Some(checkout) {
        return Owner::Here;
    }
    match record {
        Some(named) if named == checkout => Owner::Here,
        Some(named) if stands(named) => Owner::Other(named.to_path_buf()),
        _ => Owner::Unclaimed,
    }
}

/// What `checkout` does with its resolved `target` and `build` dirs (one dir when they are the same), given whose each
/// is. `enclosing` is the checkout `checkout` is nested in, if any: an unclaimed dir is presumed its. A replacement
/// lands in the first displaced dir's space root ([`own_dirs`]). Pure.
pub(crate) fn decide(
    checkout: &Path,
    enclosing: Option<&Path>,
    target: (&Path, &Owner),
    build: (&Path, &Owner),
    is_checkout: &dyn Fn(&Path) -> bool,
    has_unregistered: &dyn Fn(&Path) -> bool,
) -> Settled {
    let dirs: Vec<(&Path, &Owner)> = if target.0 == build.0 { vec![target] } else { vec![target, build] };
    let whose = |owner: &Owner| match (owner, enclosing) {
        (Owner::Other(o), _) => Some(o.clone()),
        (Owner::Unclaimed, Some(e)) => Some(e.to_path_buf()),
        _ => None,
    };
    let foreign: Vec<(PathBuf, PathBuf)> =
        dirs.iter().filter_map(|(dir, owner)| whose(owner).map(|o| (dir.to_path_buf(), o))).collect();
    if let Some((displaced, _)) = foreign.first() {
        return Settled::Replace { own: own_dirs(checkout, displaced, is_checkout, has_unregistered), foreign };
    }
    let claim = dirs.iter().filter(|(_, o)| **o == Owner::Unclaimed).map(|(d, _)| d.to_path_buf()).collect();
    Settled::Keep { claim }
}

/// The checkout a dir's owner record names: prova's claim in it, else its space's `SOURCE` beside it.
fn record_of(dir: &Path) -> Option<PathBuf> {
    let named = |p: PathBuf| std::fs::read_to_string(p).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    named(dir.join(CLAIM))
        .or_else(|| dir.parent().and_then(|space| named(space.join(SOURCE))))
        .map(|s| canonical(Path::new(&s)))
}

/// `path` as the filesystem names it, when it can; else as given.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// What names the target dir to cargo, and the build dir.
const TARGET_VARS: [&str; 2] = ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"];
const BUILD_VARS: [&str; 1] = ["CARGO_BUILD_BUILD_DIR"];

/// The env var of `vars` that names `dir`.
fn env_naming<'a>(dir: &Path, vars: &[&'a str]) -> Option<&'a str> {
    vars.iter().find(|v| std::env::var_os(v).is_some_and(|value| canonical(Path::new(&value)) == dir)).copied()
}

/// Whether `dir` reached this checkout from `enclosing`: the env named it, or cargo resolves `enclosing` to it too.
/// Cargo is asked only when the env says nothing, and one that can't answer leaves the dir presumed inherited: two
/// checkouts in one dir is a wrong verdict, a replaced dir is a cold build.
fn inherited(dir: &Path, enclosing: &Path) -> bool {
    if env_naming(dir, &TARGET_VARS).or_else(|| env_naming(dir, &BUILD_VARS)).is_some() {
        return true;
    }
    match crate::build_lease::cargo_dirs_at(enclosing) {
        Ok(Some((target, build))) => canonical(&target) == dir || canonical(&build) == dir,
        Ok(None) => false,
        Err(_) => true,
    }
}

/// Claim `dir` for `checkout`, best effort: a claim another run wrote first stands, and is judged by the next run.
fn claim(dir: &Path, checkout: &Path) {
    let path = dir.join(CLAIM);
    let written = std::fs::create_dir_all(dir).and_then(|()| {
        // A stale claim (its checkout gone) is replaced; an absent one is taken only if still absent.
        if path.exists() {
            std::fs::write(&path, checkout.display().to_string())
        } else {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
            std::io::Write::write_all(&mut file, checkout.display().to_string().as_bytes())
        }
    });
    if let Err(e) = written {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            prova_core::errln!("prova: {} could not be claimed for {}: {e}", dir.display(), checkout.display());
        }
    }
}

/// What named `dir` to cargo, for the said line: the env var that holds it, else cargo's config.
fn named_by(dir: &Path, vars: &[&str], config: &str) -> String {
    env_naming(dir, vars).unwrap_or(config).to_owned()
}

/// Settle the cargo dirs of the run at `here`, whose cargo resolved `target` and `build`: the build dir the run then
/// builds in (the one to lease). A replacement is set in this process's env, so cargo and every child prova spawns
/// build in the checkout's own dirs, and said once per foreign dir.
#[cfg(test)]
pub(crate) fn settle(here: &Path, target: PathBuf, build: PathBuf) -> PathBuf {
    settle_both(here, target, build).1
}

/// [`settle`], answering both dirs the run then builds in, `(target, build)`: the run leases each (crate::build_lease),
/// since the volume's sweep reclaims either by its own `.space-lease`.
pub(crate) fn settle_both(here: &Path, target: PathBuf, build: PathBuf) -> (PathBuf, PathBuf) {
    let resolved = target.clone();
    let Some(checkout) = checkout_of(&canonical(here)) else { return (resolved, build) };
    let (target, build) = (canonical(&target), canonical(&build));
    let stands = |p: &Path| p.join(".git").exists();
    let seen = |dir: &Path| owner(&checkout, checkout_of(dir).as_deref(), record_of(dir).as_deref(), &stands);
    let (target_owner, build_owner) = (seen(&target), seen(&build));
    // The enclosing checkout, when an unclaimed dir reached this one from it.
    let enclosing = checkout.parent().and_then(checkout_of).filter(|from| {
        [(&target, &target_owner), (&build, &build_owner)]
            .into_iter()
            .any(|(dir, owner)| *owner == Owner::Unclaimed && inherited(dir, from))
    });
    let has_unregistered = |d: &Path| d.join(UNREGISTERED).is_dir();
    let (t, b) = ((target.as_path(), &target_owner), (build.as_path(), &build_owner));
    match decide(&checkout, enclosing.as_deref(), t, b, &stands, &has_unregistered) {
        Settled::Keep { claim: unclaimed } => {
            for dir in unclaimed {
                claim(&dir, &checkout);
            }
            (resolved, build)
        }
        Settled::Replace { own, foreign } => {
            for (dir, whose) in foreign {
                let var = if dir == target {
                    named_by(&dir, &TARGET_VARS, "cargo's build.target-dir")
                } else {
                    named_by(&dir, &BUILD_VARS, "cargo's build.build-dir")
                };
                let used = if dir == target { &own.target } else { &own.build };
                prova_core::errln!(
                    "prova: {var} named {}, another checkout's space ({}); using {} for {}",
                    dir.display(),
                    whose.display(),
                    used.display(),
                    checkout.display()
                );
            }
            match &own.space {
                // Claimed whole and by value: the space, and each dir in it (what the next run reads).
                Some(space) => {
                    for dir in [space, &own.target, &own.build] {
                        claim(dir, &checkout);
                    }
                }
                None => prova_core::errln!(
                    "prova: no space root (an ancestor holding {UNREGISTERED}/) above the displaced dir to put {}'s \
                     own in; using {} (the checkout's own drive, off the build volume)",
                    checkout.display(),
                    own.target.display()
                ),
            }
            std::env::set_var("CARGO_TARGET_DIR", &own.target);
            std::env::set_var("CARGO_BUILD_BUILD_DIR", &own.build);
            (own.target, own.build)
        }
    }
}

#[cfg(test)]
#[path = "checkout_dirs_tests.rs"]
mod tests;
