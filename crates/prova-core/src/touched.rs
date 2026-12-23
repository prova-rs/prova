//! `--touched <path>`: which leaves a change reaches, judged by what each leaf declares it reads
//! (docs/plans/resume.md, "Touched"). A leaf runs when a touched path meets one of its declared
//! inputs or its own proof file. A leaf that declares nothing, says it is live, or keys on
//! `cargo:dep-info` (what a build reads, which no path list names) always runs: it fails closed.
//! So does every leaf when the change touches the manifest, `.prova/`, or Lua that is no leaf's
//! own proof file (a helper any proof may require).

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::modules::{path_is_absolute, path_norm_seps, walk_relative};

/// A change's paths, read once against the package root.
pub struct Touched {
    /// Each touched path relative to the root, `/`-separated (one outside the root has none).
    rel: Vec<String>,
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
        let mut canonical = BTreeSet::new();
        for path in paths {
            let full = if path.is_absolute() { path.clone() } else { root.join(path) };
            let inside = full.strip_prefix(root).ok().map(Path::to_path_buf).or_else(|| {
                let (f, r) = (full.canonicalize().ok()?, canonical_root.as_ref()?);
                f.strip_prefix(r).ok().map(Path::to_path_buf)
            });
            if let Some(inside) = inside {
                let norm = path_norm_seps(&inside.to_string_lossy());
                rel.push(norm.trim_start_matches("./").trim_end_matches('/').to_string());
            }
            if let Ok(c) = full.canonicalize() {
                canonical.insert(c);
            }
        }
        Touched { rel, canonical, root: root.to_path_buf(), asked: Default::default() }
    }

    /// Why every leaf runs, when the change touches what any proof may read: the manifest,
    /// `.prova/`, or Lua that isn't a proof file by its name (a `suite.lua`, a helper). A proof
    /// file is judged by name, not by this suite's files: each file may be a suite of its own.
    pub fn whole(&self) -> Option<String> {
        self.rel.iter().find_map(|r| {
            if r == "prova.toml" || r.starts_with(".prova/") {
                Some(format!("{r} is touched, and every proof reads it"))
            } else if r.ends_with(".lua") && !crate::suite::is_test_file(Path::new(r)) {
                Some(format!("{r} is touched, Lua that is no proof file, which any proof may require"))
            } else {
                None
            }
        })
    }

    /// Whether the change touches the root-relative `file` (a leaf's own proof file).
    pub fn names(&self, file: &str) -> bool {
        self.rel.iter().any(|r| r == file)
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
