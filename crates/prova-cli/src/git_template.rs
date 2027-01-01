//! Every git a run starts takes a template with no sample hooks.
//!
//! `git init` and `git clone` copy their template into each new repository: a stock git copies 14 sample hooks, a
//! description and `info/exclude`, about 18 paths before the repository holds anything. A suite that makes a fresh
//! repository per case pays that on every one, and fseventsd keeps every distinct path it is told of (MB16,
//! 2027-01-01: 15% of the 64k paths one Horai sweep made in 7 minutes were sample hooks). So a run hands its children
//! `GIT_TEMPLATE_DIR`, a template of empty `hooks/` and `info/` directories and nothing else. The directories stay:
//! a suite that writes a hook into `.git/hooks` without making the directory first still finds it. A template the
//! caller set, an empty one included, is theirs and wins.

use std::path::{Path, PathBuf};

#[cfg(test)]
#[path = "git_template_tests.rs"]
mod tests;

/// The variable every git reads for the template it copies into a new repository.
pub(crate) const ENV: &str = "GIT_TEMPLATE_DIR";

/// Hand every child the template in this host's prova cache, unless the caller named one. Before any thread of the
/// run's own. A cache that can't hold it leaves git's own template, said once: nothing a proof judges rests on it.
pub(crate) fn settle() {
    if std::env::var_os(ENV).is_some() {
        return;
    }
    let layout = match prova_core::layout::XdgSystemLayout::new() {
        Ok(layout) => layout,
        Err(why) => return prova_core::errln!("prova: WARN: git keeps its own template: no cache dir: {why}"),
    };
    use prova_core::layout::SystemLayout as _;
    match made(&layout.cache_dir().join("git-template")) {
        Ok(dir) => std::env::set_var(ENV, dir),
        Err(why) => prova_core::errln!("prova: WARN: git keeps its own template: {why}"),
    }
}

/// `dir` as a template of empty `hooks/` and `info/` directories, made where it isn't yet. One that holds anything
/// else is refused by that path, never used: git would copy it into every repository a run makes.
fn made(dir: &Path) -> Result<PathBuf, String> {
    for part in ["hooks", "info"] {
        let at = dir.join(part);
        std::fs::create_dir_all(&at).map_err(|e| format!("{} can't be made: {e}", at.display()))?;
    }
    for (at, allowed) in
        [(dir.to_path_buf(), &["hooks", "info"][..]), (dir.join("hooks"), &[]), (dir.join("info"), &[])]
    {
        let entries = std::fs::read_dir(&at).map_err(|e| format!("{} can't be read: {e}", at.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("{} can't be read: {e}", at.display()))?;
            if !allowed.iter().any(|a| entry.file_name() == *a) {
                return Err(format!(
                    "{} isn't prova's: remove it, and the template is made again",
                    entry.path().display()
                ));
            }
        }
    }
    Ok(dir.to_path_buf())
}
