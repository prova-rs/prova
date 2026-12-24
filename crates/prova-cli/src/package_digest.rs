//! A package named by its version and the sha256 of its archive (docs/design/package-system.md#package-by-version).
//!
//! The digest binds the package: bytes with another digest are never used, wherever they came from. This host keeps
//! each archive by its digest in prova's cache, beside the tree it unpacks to, and asks the `[[fetch.packages]]`
//! commands only for one it lacks: the user's own first (`~/.config/prova/config.toml`), then the package's. Which
//! command is asked next, and what its answer means, is the pinned pages' own [`kernel`], so a package and a pinned
//! page are read by one rule.
//!
//! An archive is a gzipped tar with the package's files at its root, as `git archive` writes one. Only files and
//! directories are unpacked, each under the tree: a link, a device, an absolute path or one that climbs out with
//! `..` refuses the whole archive by name, and nothing of it is used.
//!
//! The tree is used only while it is its archive: each read compares the two, file by file, and a tree with other
//! bytes (edited while debugging, a file a power cut left empty, one added or gone) is said and unpacked again, so no
//! run reads bytes under a digest they no longer have. Its files are written read-only and fsynced before the tree is
//! renamed into place.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use prova_core::SystemLayout;
use serde::Deserialize;

use crate::packages::{GitFetchOptions, PackageError};
use crate::pinned::kernel::{Answer, Asked, Held, Miss, Reading, Step};
use crate::pinned::{ask_filled, is_sha256, Cache};
use crate::plant::journal::sha256_hex;

/// The cache this keeps archives and their trees in, under prova's cache directory.
const KIND: &str = "packages-by-digest";
/// How long one fetch command has to answer with an archive.
const FETCH_WITHIN: Duration = Duration::from_secs(30);
/// The most an archive may unpack to. An archive past it is refused: a package is source, never a disk's worth.
const UNPACKED_AT_MOST: u64 = 256 * 1024 * 1024;
/// The most bytes a store's answer may be: the archive of a tree at most [`UNPACKED_AT_MOST`], with room for the tar's
/// own headers and padding. One past it, the fetch is stopped and refused by its size, never held whole in memory until
/// [`FETCH_WITHIN`].
const FETCHED_AT_MOST: u64 = UNPACKED_AT_MOST + UNPACKED_AT_MOST / 4;

/// `[fetch]`: the commands asked for bytes this machine doesn't hold. The user's own `~/.config/prova/config.toml`
/// may say the same table, and its lines are asked first.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FetchSection {
    /// Asked, in order, for a package named by `version` and `sha256` (`[[fetch.packages]]`).
    #[serde(default)]
    pub packages: Vec<FetchLine>,
}

/// One command asked for a package's archive, which it prints on stdout. Its words may say `{package}`,
/// `{version}` and `{sha256}`: one that says `{sha256}` alone asks by digest, one that says `{package}` and
/// `{version}` asks by version. `absent_code` is the exit it says "I hold no such bytes" with; unsaid, no failure
/// is read as that.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FetchLine {
    pub command: Vec<String>,
    #[serde(default)]
    pub absent_code: Option<i32>,
}

/// The package named `name` at `version`, whose archive's digest is `sha256`: the directory its files are in, unpacked
/// from this host's cache or from the first fetch command that gives those bytes. Commands run in `base_dir`.
pub(crate) fn tree(
    name: &str,
    version: &str,
    sha256: &str,
    base_dir: &Path,
    layout: &dyn SystemLayout,
    opts: &GitFetchOptions,
) -> Result<PathBuf, PackageError> {
    if !is_sha256(sha256) {
        return Err(format!("`sha256 = {sha256:?}` must be 64 lowercase hex characters").into());
    }
    let cache = Cache::under(layout, KIND);
    let tree = cache.dir.join(format!("{sha256}.d"));
    // The archive is what the digest binds, so the tree is judged by it: read first, from this host's cache (checked
    // by its digest) or a store.
    let archive = match cache.get(sha256) {
        Some(bytes) => bytes,
        None => fetched(name, version, sha256, base_dir, layout, opts, &cache)?,
    };
    let refused = |why: String| {
        PackageError::from(format!("{version} (sha256 {}): its archive is refused: {why}", short(sha256)))
    };
    let stale = tree.exists();
    if stale {
        match differs(&archive, &tree).map_err(refused)? {
            None => return Ok(tree),
            Some(how) => prova_core::errln!(
                "prova: package {name:?} {version}: its tree {} isn't its archive ({how}): unpacked again from the \
                 archive",
                tree.display()
            ),
        }
    }
    unpack(&archive, &tree, &cache.dir, sha256, stale).map_err(refused)?;
    Ok(tree)
}

/// The archive's bytes, from the first fetch command that gives them, kept in `cache` once read.
fn fetched(
    name: &str,
    version: &str,
    sha256: &str,
    base_dir: &Path,
    layout: &dyn SystemLayout,
    opts: &GitFetchOptions,
    cache: &Cache,
) -> Result<Vec<u8>, PackageError> {
    let user_file = layout.config_dir().join("config.toml");
    let mut lines = user_lines(&user_file)?;
    lines.extend(opts.package_fetch.iter().cloned());
    if lines.is_empty() {
        return Err(format!(
            "{version} (sha256 {sha256}) isn't in {}, and no command is said to fetch it. Add a `[[fetch.packages]]` \
             line saying `command = [...]` with `{{sha256}}`, or `{{package}}` and `{{version}}`, to {} for this \
             machine, or to this package's prova.toml for everyone who runs it",
            cache.dir.display(),
            user_file.display()
        )
        .into());
    }
    let asked = lines.iter().map(how).collect::<Result<Vec<_>, _>>()?;
    if opts.offline {
        return Err(PackageError::host(format!(
            "{version} (sha256 {}) isn't in {}, and --offline asks no command for it",
            short(sha256),
            cache.dir.display()
        )));
    }
    let fills = [("{package}", name), ("{version}", version), ("{sha256}", sha256)];
    let mut archive = None;
    let mut absent = Vec::new();
    let (mut reading, mut step) = Reading::begin(sha256, asked, Held::Nothing);
    loop {
        match step {
            Step::Ask(at) => {
                let answer = match ask_filled(&lines[at].command, &fills, base_dir, FETCH_WITHIN, FETCHED_AT_MOST) {
                    Ok(bytes) => {
                        let got = sha256_hex(&bytes);
                        if got == sha256 {
                            archive = Some(bytes);
                        }
                        Answer::Bytes { sha256: got }
                    }
                    Err(failed) if failed.code.is_some() && failed.code == lines[at].absent_code => {
                        absent.push(at);
                        Answer::Nothing { why: "it holds no such bytes".into() }
                    }
                    Err(failed) => Answer::Nothing { why: failed.why },
                };
                step = reading.answered(answer);
            }
            Step::Use { .. } => {
                let Some(archive) = archive else {
                    return Err(PackageError::host(format!(
                        "{version}: read, and its bytes are not at hand: a fault in prova"
                    )));
                };
                if let Err(why) = cache.put(sha256, &archive) {
                    prova_core::errln!(
                        "prova: package {name:?} {version} was read, and not kept in {}: {why}",
                        cache.dir.display()
                    );
                }
                return Ok(archive);
            }
            Step::Wrong { by, sha256: other } => {
                return Err(format!(
                    "{version} is pinned to sha256 {}, and `{}` holds that version with other bytes (sha256 {}): say \
                     the digest the version has",
                    short(sha256),
                    lines[by].command.join(" "),
                    short(&other)
                )
                .into());
            }
            Step::Unread => {
                let said = said(&lines, reading.misses());
                let message = format!(
                    "{version} (sha256 {}) couldn't be read: it isn't in {}; {}",
                    short(sha256),
                    cache.dir.display(),
                    said.join("; ")
                );
                // Every command's own word that it holds none is an answer about the change; anything else is
                // the host's, and says nothing of it.
                return Err(if absent.len() == lines.len() { message.into() } else { PackageError::host(message) });
            }
        }
    }
}

/// The user's own `[[fetch.packages]]` lines, from `file`. None is normal; a file that doesn't read is refused by
/// its name. Every other section of the file is another reader's.
fn user_lines(file: &Path) -> Result<Vec<FetchLine>, PackageError> {
    #[derive(Deserialize)]
    struct UserConfig {
        #[serde(default)]
        fetch: FetchSection,
    }
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    let config: UserConfig = toml::from_str(&text).map_err(|e| format!("invalid {}: {e}", file.display()))?;
    Ok(config.fetch.packages)
}

/// How a fetch line asks: by digest, or by package and version. One that names neither is refused, since it would
/// answer the same bytes whatever was asked.
fn how(line: &FetchLine) -> Result<Asked, PackageError> {
    let says = |word: &str| line.command.iter().any(|a| a.contains(word));
    let shown = line.command.join(" ");
    match (says("{package}"), says("{version}"), says("{sha256}")) {
        _ if line.command.first().is_none_or(|program| program.trim().is_empty()) => {
            Err(String::from("a `[[fetch.packages]]` command names no program").into())
        }
        (true, true, _) => Ok(Asked::Version),
        (false, false, true) => Ok(Asked::Digest),
        _ => Err(format!(
            "the `[[fetch.packages]]` command `{shown}` must say `{{sha256}}`, or both `{{package}}` and `{{version}}`"
        )
        .into()),
    }
}

/// What each command asked gave, in words.
fn said(lines: &[FetchLine], misses: &[(usize, Miss)]) -> Vec<String> {
    let one = |(at, miss): &(usize, Miss)| {
        let command = lines[*at].command.join(" ");
        match miss {
            Miss::Nothing(why) => format!("`{command}`: {why}"),
            Miss::Damaged(other) => {
                format!("`{command}` answered other bytes (sha256 {}): that store is damaged", short(other))
            }
        }
    };
    misses.iter().map(one).collect()
}

fn short(sha256: &str) -> &str {
    sha256.get(..12).unwrap_or(sha256)
}

/// One entry of an archive, once it is judged to be a package's: a directory, or a file with its bytes.
enum Item {
    Dir(PathBuf),
    File { rel: PathBuf, bytes: Vec<u8>, exec: bool },
}

/// Each entry of `archive`, in its order, to `visit`: only files and directories, each under the tree, and at most
/// [`UNPACKED_AT_MOST`] bytes of files. A link, a device, a path that is absolute or climbs out, or bytes that don't
/// read as a gzipped tar refuse the archive by name. Unpacking and judging a tree read the archive by this one walk.
fn walk(archive: &[u8], visit: &mut dyn FnMut(Item) -> Result<(), String>) -> Result<(), String> {
    use tar::EntryType;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive));
    let mut total = 0u64;
    for entry in tar.entries().map_err(|e| format!("it isn't a gzipped tar: {e}"))? {
        let mut entry = entry.map_err(|e| format!("it isn't a gzipped tar: {e}"))?;
        let kind = entry.header().entry_type();
        // `git archive` writes its commit in a pax global header; neither kind of pax header is a file.
        if matches!(kind, EntryType::XGlobalHeader | EntryType::XHeader) {
            continue;
        }
        let path = entry.path().map_err(|e| format!("an entry's path doesn't read: {e}"))?.into_owned();
        let shown = path.display().to_string();
        let rel = within(&path).ok_or_else(|| format!("the entry `{shown}` would be written outside the package"))?;
        match kind {
            EntryType::Directory => visit(Item::Dir(rel))?,
            EntryType::Regular | EntryType::Continuous => {
                total = total.saturating_add(entry.size());
                if total > UNPACKED_AT_MOST {
                    return Err(format!("it unpacks to more than {UNPACKED_AT_MOST} bytes"));
                }
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).map_err(|e| format!("{shown}: {e}"))?;
                let exec = entry.header().mode().is_ok_and(|m| m & 0o111 != 0);
                visit(Item::File { rel, bytes, exec })?;
            }
            EntryType::Symlink | EntryType::Link => {
                return Err(format!("the entry `{shown}` is a link, and a package's archive holds only files"));
            }
            other => {
                return Err(format!("the entry `{shown}` is a {other:?}, and a package's archive holds only files"));
            }
        }
    }
    Ok(())
}

/// Unpack `archive` to `tree`, whole or not at all: into a directory of its own under `cache_dir`, every file and
/// directory in it fsynced, then renamed into place and `cache_dir` fsynced. `replacing` a tree that isn't its
/// archive moves that one aside first, and removes it once the new one is in.
fn unpack(archive: &[u8], tree: &Path, cache_dir: &Path, sha256: &str, replacing: bool) -> Result<(), String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| format!("{}: {e}", cache_dir.display()))?;
    // Per process: a run resolves its packages one at a time, so no two of its threads stage one digest. If resolve ever
    // goes concurrent, this name takes the thread too.
    let staging = cache_dir.join(format!("{sha256}.d.{}.tmp", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    if let Err(why) = entries(archive, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(why);
    }
    let aside = cache_dir.join(format!("{sha256}.d.{}.stale", std::process::id()));
    // Another run may have moved it first: then there is nothing here to move.
    let moved = replacing && std::fs::rename(tree, &aside).is_ok();
    let placed = std::fs::rename(&staging, tree);
    if moved {
        let _ = std::fs::remove_dir_all(&aside);
    }
    if let Err(e) = placed {
        let _ = std::fs::remove_dir_all(&staging);
        // Another run unpacked the same bytes first: its tree is this one, and the next read judges it.
        if !tree.is_dir() {
            return Err(format!("{}: {e}", tree.display()));
        }
    }
    sync_dir(cache_dir).map_err(|e| format!("{}: {e}", cache_dir.display()))
}

/// Write each entry of `archive` under `into`: each file read-only (and executable where the archive says so) and
/// fsynced, then each directory fsynced, so the tree is on disk whole before it is renamed into place.
fn entries(archive: &[u8], into: &Path) -> Result<(), String> {
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
    let mut dirs = vec![into.to_path_buf()];
    walk(archive, &mut |item| match item {
        Item::Dir(rel) => {
            let at = into.join(&rel);
            std::fs::create_dir_all(&at).map_err(|e| format!("{}: {e}", rel.display()))?;
            dirs.push(at);
            Ok(())
        }
        Item::File { rel, bytes, exec } => {
            let at = into.join(&rel);
            let fail = |e: std::io::Error| format!("{}: {e}", rel.display());
            if let Some(parent) = at.parent() {
                std::fs::create_dir_all(parent).map_err(fail)?;
                dirs.push(parent.to_path_buf());
            }
            write_read_only(&at, &bytes, exec).map_err(fail)
        }
    })?;
    dirs.sort();
    dirs.dedup();
    for dir in &dirs {
        sync_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(())
}

/// `bytes` at `at`, a new file: fsynced, and read-only (`0444`, or `0555` when `exec`), so an edit to the tree is
/// stopped before it is made.
fn write_read_only(at: &Path, bytes: &[u8], exec: bool) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut file = std::fs::File::create(at)?;
    file.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(if exec { 0o555 } else { 0o444 }))?;
    }
    #[cfg(not(unix))]
    let _ = exec;
    file.sync_all()
}

/// fsync `dir`, so the entries made or renamed in it are on disk.
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// How `tree` differs from `archive`, the first difference found, or `None` when every file the archive holds is
/// in the tree with its bytes and the tree holds nothing else. A tree is no archive's while anything in it differs.
fn differs(archive: &[u8], tree: &Path) -> Result<Option<String>, String> {
    let mut held = std::collections::BTreeSet::new();
    let mut first = None;
    walk(archive, &mut |item| {
        let Item::File { rel, bytes, .. } = item else { return Ok(()) };
        if first.is_none() {
            first = match std::fs::read(tree.join(&rel)) {
                Ok(there) if there == bytes => None,
                Ok(_) => Some(format!("{} has other bytes", rel.display())),
                Err(_) => Some(format!("{} is gone", rel.display())),
            };
        }
        held.insert(rel);
        Ok(())
    })?;
    if first.is_some() {
        return Ok(first);
    }
    Ok(stray(tree, Path::new(""), &held))
}

/// The first thing under `tree` (from `rel`) that isn't one of the archive's `held` files: a file it doesn't hold, a
/// link, or anything that doesn't read.
fn stray(tree: &Path, rel: &Path, held: &std::collections::BTreeSet<PathBuf>) -> Option<String> {
    let Ok(listed) = std::fs::read_dir(tree.join(rel)) else {
        return Some(format!("{} doesn't read", tree.join(rel).display()));
    };
    for entry in listed {
        let Ok(entry) = entry else { return Some(format!("{} doesn't read", tree.join(rel).display())) };
        let at = rel.join(entry.file_name());
        let Ok(kind) = entry.file_type() else { return Some(format!("{} doesn't read", at.display())) };
        if kind.is_dir() {
            if let Some(found) = stray(tree, &at, held) {
                return Some(found);
            }
        } else if !kind.is_file() || !held.contains(&at) {
            return Some(format!("{} isn't in it", at.display()));
        }
    }
    None
}

/// `path` as a path under the tree, or `None` when it is absolute or climbs out of it.
fn within(path: &Path) -> Option<PathBuf> {
    let mut rel = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(p) => rel.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(rel)
}

#[cfg(test)]
mod tests {
    use super::within;
    use std::path::Path;

    #[test]
    fn a_path_is_kept_under_the_tree() {
        assert_eq!(within(Path::new("./lib/a.lua")).as_deref(), Some(Path::new("lib/a.lua")));
        assert_eq!(within(Path::new("../a.lua")), None);
        assert_eq!(within(Path::new("lib/../../a.lua")), None);
        assert_eq!(within(Path::new("/etc/passwd")), None);
    }
}
