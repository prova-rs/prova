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
    if tree.is_dir() {
        return Ok(tree);
    }
    let archive = match cache.get(sha256) {
        Some(bytes) => bytes,
        None => fetched(name, version, sha256, base_dir, layout, opts, &cache)?,
    };
    unpack(&archive, &tree, &cache.dir, sha256).map_err(|why| {
        PackageError::from(format!("{version} (sha256 {}): its archive is refused: {why}", short(sha256)))
    })?;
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
                let answer = match ask_filled(&lines[at].command, &fills, base_dir, FETCH_WITHIN) {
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

/// Unpack `archive` to `tree`, whole or not at all: into a directory of its own under `cache_dir`, renamed into place
/// once every entry is in.
fn unpack(archive: &[u8], tree: &Path, cache_dir: &Path, sha256: &str) -> Result<(), String> {
    std::fs::create_dir_all(cache_dir).map_err(|e| format!("{}: {e}", cache_dir.display()))?;
    let staging = cache_dir.join(format!("{sha256}.d.{}.tmp", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let unpacked = entries(archive, &staging);
    if let Err(why) = unpacked {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(why);
    }
    if let Err(e) = std::fs::rename(&staging, tree) {
        let _ = std::fs::remove_dir_all(&staging);
        // Another run unpacked the same bytes first: its tree is this one.
        if !tree.is_dir() {
            return Err(format!("{}: {e}", tree.display()));
        }
    }
    Ok(())
}

fn entries(archive: &[u8], into: &Path) -> Result<(), String> {
    use tar::EntryType;
    std::fs::create_dir_all(into).map_err(|e| format!("{}: {e}", into.display()))?;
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
        let at = into.join(&rel);
        match kind {
            EntryType::Directory => std::fs::create_dir_all(&at).map_err(|e| format!("{shown}: {e}"))?,
            EntryType::Regular | EntryType::Continuous => {
                total = total.saturating_add(entry.size());
                if total > UNPACKED_AT_MOST {
                    return Err(format!("it unpacks to more than {UNPACKED_AT_MOST} bytes"));
                }
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).map_err(|e| format!("{shown}: {e}"))?;
                if let Some(parent) = at.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("{shown}: {e}"))?;
                }
                std::fs::write(&at, &bytes).map_err(|e| format!("{shown}: {e}"))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let exec = entry.header().mode().is_ok_and(|m| m & 0o111 != 0);
                    let mode = if exec { 0o755 } else { 0o644 };
                    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(mode))
                        .map_err(|e| format!("{shown}: {e}"))?;
                }
            }
            EntryType::Symlink | EntryType::Link => {
                return Err(format!("the entry `{shown}` is a link, and a package's archive holds only files"));
            }
            other => {
                return Err(format!("the entry `{shown}` is a {other:?}, and a package's archive holds only files"))
            }
        }
    }
    Ok(())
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
