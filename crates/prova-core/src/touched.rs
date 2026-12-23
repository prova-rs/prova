//! `--touched <path>`: which leaves a change reaches, judged by what each leaf declares it reads
//! (docs/plans/resume.md, "Touched"). A leaf runs when a touched path meets one of its declared
//! inputs or its own proof file. A leaf that declares nothing, says it is live, or keys on
//! `cargo:dep-info` (what a build reads, which no path list names) always runs: it fails closed.
//! So does every leaf when the change touches the manifest, `.prova/`, or Lua that is no leaf's
//! own proof file (a helper any proof may require). A touched directory stands for everything
//! under it: it meets any pattern that may reach inside it, and runs the whole suite when it is
//! the root, holds `.prova/` or Lua that is no proof file, or can't be read.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::modules::{path_is_absolute, path_norm_seps, walk_relative};

/// A change's paths, read once against the package root.
pub struct Touched {
    /// Each touched path relative to the root, `/`-separated (one outside the root has none).
    rel: Vec<String>,
    /// Each touched path that is a directory (one that exists, or one spelled with a trailing
    /// `/`), relative to the root as `rel` spells it: `""` is the root itself.
    dirs: Vec<String>,
    /// How many touched paths lie outside the root: met only by what a link reaches.
    outside: usize,
    /// Each touched path that exists, canonical: how a change behind a link is met.
    canonical: BTreeSet<PathBuf>,
    root: PathBuf,
    /// Each distinct pattern list's answer, asked once a run.
    asked: std::cell::RefCell<HashMap<Vec<String>, bool>>,
}

impl Touched {
    /// The change's `paths`, each relative to `root` unless absolute.
    pub fn new(paths: &[PathBuf], root: &Path) -> Self {
        let canonical_root = root.canonicalize().ok();
        let mut rel = Vec::new();
        let mut dirs = Vec::new();
        let mut outside = 0;
        let mut canonical = BTreeSet::new();
        for path in paths {
            let spelled_dir = path.to_string_lossy().ends_with(['/', '\\']);
            let full = if path.is_absolute() { path.clone() } else { root.join(path) };
            let lexical = full.strip_prefix(root).ok().filter(|p| {
                // `..` climbs: only the canonical path says where it lands.
                !p.components().any(|c| matches!(c, std::path::Component::ParentDir))
            });
            let inside = lexical.map(Path::to_path_buf).or_else(|| {
                let (f, r) = (full.canonicalize().ok()?, canonical_root.as_ref()?);
                f.strip_prefix(r).ok().map(Path::to_path_buf)
            });
            match inside {
                Some(inside) => {
                    let norm = path_norm_seps(&inside.to_string_lossy());
                    let mut r = norm.trim_start_matches("./").trim_end_matches('/').to_string();
                    if r == "." {
                        r.clear();
                    }
                    if spelled_dir || full.is_dir() {
                        dirs.push(r.clone());
                    }
                    rel.push(r);
                }
                None => outside += 1,
            }
            if let Ok(c) = full.canonicalize() {
                canonical.insert(c);
            }
        }
        Touched { rel, dirs, outside, canonical, root: root.to_path_buf(), asked: Default::default() }
    }

    /// How many touched paths lie outside the package root, judged only by what a link reaches:
    /// said in the account, so a mistyped path never reads as nothing touched.
    pub fn outside(&self) -> usize {
        self.outside
    }

    /// Why every leaf runs, when the change touches what any proof may read: the manifest,
    /// `.prova/`, or Lua that isn't a proof file by its name (a `suite.lua`, a helper). A proof
    /// file is judged by name, not by this suite's files: each file may be a suite of its own.
    pub fn whole(&self) -> Option<String> {
        if let Some(why) = self.dirs.iter().find_map(|d| self.whole_dir(d)) {
            return Some(why);
        }
        self.rel.iter().find_map(|r| {
            if r == "prova.toml" || r == ".prova" || r.starts_with(".prova/") {
                Some(format!("{r} is touched, and every proof reads it"))
            } else if r.ends_with(".lua") && !crate::suite::is_test_file(Path::new(r)) {
                Some(format!("{r} is touched, Lua that is no proof file, which any proof may require"))
            } else {
                None
            }
        })
    }

    /// Why a touched directory runs every leaf: it is the root, `.prova/` or holds it, holds Lua
    /// that is no proof file, or can't be read (gone, so what it held is unknown).
    fn whole_dir(&self, dir: &str) -> Option<String> {
        if dir.is_empty() {
            return Some("the package root is touched, and every proof is under it".to_string());
        }
        let full = self.root.join(dir);
        if dir == ".prova" || dir.starts_with(".prova/") || full.join(".prova").exists() {
            return Some(format!("{dir}/ is touched, and every proof reads .prova/"));
        }
        match helper_lua_under(&full) {
            Ok(None) => None,
            Ok(Some(helper)) => Some(format!(
                "{dir}/ is touched, and holds {helper}, Lua that is no proof file, which any proof may require"
            )),
            Err(_) => Some(format!("{dir}/ is touched and can't be read, so what it held is unknown")),
        }
    }

    /// Whether the change touches the root-relative `file` (a leaf's own proof file): by its
    /// name, or by a touched directory it is under.
    pub fn names(&self, file: &str) -> bool {
        self.rel.iter().any(|r| r == file) || self.dirs.iter().any(|d| under(file, d))
    }

    /// Whether a touched path meets one of `patterns` (package-root-relative globs, as `inputs`
    /// declares them): by its spelling, the path or one of its directories matching (a deleted
    /// file too), or by what the declared walk reaches, canonically (a change behind a link). An
    /// absolute pattern, or one that isn't a glob, always meets: it can't be judged, so it runs.
    pub fn meets(&self, patterns: &[String]) -> bool {
        if let Some(&known) = self.asked.borrow().get(patterns) {
            return known;
        }
        let answer = self.judge(patterns);
        self.asked.borrow_mut().insert(patterns.to_vec(), answer);
        answer
    }

    fn judge(&self, patterns: &[String]) -> bool {
        let mut relative = Vec::new();
        for pattern in patterns {
            if path_is_absolute(pattern) {
                return true;
            }
            let norm = path_norm_seps(pattern).trim_start_matches("./").to_string();
            let Ok(glob) = globset::GlobBuilder::new(norm.trim_end_matches('/')).literal_separator(true).build() else {
                return true;
            };
            let matcher = glob.compile_matcher();
            if self.rel.iter().any(|r| spelled(&matcher, r)) {
                return true;
            }
            let reach = literal_prefix(&norm);
            if self.dirs.iter().any(|d| under(&reach, d) || under(d, &reach)) {
                return true;
            }
            relative.push(norm);
        }
        if self.canonical.is_empty() || relative.is_empty() {
            return false;
        }
        let (reached, _) = walk_relative(&relative, &self.root, false);
        reached
            .iter()
            .filter_map(|(rel, _)| self.root.join(rel).canonicalize().ok())
            .any(|c| self.canonical.contains(&c))
    }
}

/// The path, or one of its directories, matches: a directory stands for everything under it.
fn spelled(matcher: &globset::GlobMatcher, rel: &str) -> bool {
    let mut candidate = rel;
    loop {
        if matcher.is_match(candidate) {
            return true;
        }
        match candidate.rsplit_once('/') {
            Some((parent, _)) => candidate = parent,
            None => return false,
        }
    }
}

/// Whether `path` is `dir` or lies under it (`dir` `""` is the root, under which all lies).
fn under(path: &str, dir: &str) -> bool {
    dir.is_empty() || path == dir || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// The directories a pattern names before its first glob part: what it can reach lies under them
/// (`""` when its first part is a glob, so it may reach anywhere).
fn literal_prefix(pattern: &str) -> String {
    let parts: Vec<&str> =
        pattern.trim_end_matches('/').split('/').take_while(|part| !part.contains(['*', '?', '[', '{'])).collect();
    parts.join("/")
}

/// The first Lua file under `dir` that is no proof file by its name, root-relative to `dir`.
fn helper_lua_under(dir: &Path) -> std::io::Result<Option<String>> {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "lua") && !crate::suite::is_test_file(&path) {
                let shown = path.strip_prefix(dir).unwrap_or(&path).to_string_lossy();
                return Ok(Some(path_norm_seps(&shown)));
            }
        }
    }
    Ok(None)
}
