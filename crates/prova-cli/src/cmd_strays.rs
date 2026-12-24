//! `prova strays [--json]` and `prova strays clear`: the app bundles a run placed under a temp root, gone since, that
//! LaunchServices still holds. macOS registers an Apple-signed bundle the first time its own signature is checked, and a
//! proof that places a product's .app under a fresh root leaves one entry per root. LaunchServices keeps an entry whose
//! path is gone, and each one is index-set churn for corespotlightd (2,345 of them held a Studio's core at ~195%). A
//! run unregisters what it placed; this finds what an older or killed run left, and clears it.
//!
//! The decision is [`strays`], pure: a dump and an existence predicate in, the paths out. The host reads the dump and
//! unregisters, each call bounded.

use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

/// LaunchServices' own tool, where every macOS release keeps it.
const LSREGISTER: &str =
    "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

/// The roots a run places under, as LaunchServices writes them (macOS's `/tmp` and `$TMPDIR` resolve here).
const TEMP_ROOTS: [&str; 3] = ["/private/tmp/", "/private/var/folders/", "/tmp/"];

/// A dump reads every registered bundle: seconds on a quiet host, a minute on a loaded one.
const DUMP_WITHIN: Duration = Duration::from_secs(180);

/// One unregistration is milliseconds; past this the host is stalled, and it is said.
const UNREGISTER_WITHIN: Duration = Duration::from_secs(30);

/// The verb that clears them, as the doctor line says it.
pub(crate) const CLEAR: &str = "prova strays clear";

const USAGE: &str = "usage: prova strays [--json]\n       prova strays clear\n\n\
    The app bundles under a temp root (/private/tmp, /private/var/folders) that LaunchServices still\n\
    holds though their path is gone: mostly what a run that placed a signed .app left behind, and\n\
    any installer's that went the same way. Each is index-set churn for Spotlight's corespotlightd.\n\
    A run unregisters what it placed; this finds what an older or killed run left. An entry whose\n\
    path is gone serves nothing, so clearing one never breaks an app; one still on disk is kept.\n\n\
    clear    unregister each one (lsregister -u, this user's own database: no sudo), and say how many\n\
    --json   one object: {\"strays\": [\"…\"]}, or {\"said\": \"…\"} off macOS\n\n\
    Exits 1 when any is held (prova doctor's stray-bundles line reads the same).";

/// The bundle paths `dump` (`lsregister -dump`) registers under a temp root that `exists` says are gone, each once,
/// sorted. A path outside the temp roots is never a stray: the person's apps are theirs, gone or not, and a path with a
/// `..` part is taken for one outside, since it may start under a temp root and resolve elsewhere (lsregister writes
/// canonical paths, so none is expected). Whose bundle it was isn't asked: a gone path serves nothing, and a filter by
/// identifier would be a house's, never prova's.
pub(crate) fn strays(dump: &str, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let mut out: Vec<String> = dump
        .lines()
        .filter_map(registered_path)
        .filter(|p| p.ends_with(".app") && TEMP_ROOTS.iter().any(|root| p.starts_with(root)))
        .filter(|p| !p.split('/').any(|part| part == ".."))
        .filter(|p| !exists(p))
        .map(str::to_owned)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The path a dump's `path:` line names: `path:   <path> (0x<id>)`, the id said only when it is there.
fn registered_path(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("path:")?.trim();
    let path = match rest.rfind(" (0x") {
        Some(at) if rest.ends_with(')') => rest[..at].trim_end(),
        _ => rest,
    };
    (!path.is_empty()).then_some(path)
}

/// What this host holds, read now: `Ok(None)` off macOS, where there is no LaunchServices.
pub(crate) fn read() -> Result<Option<Vec<String>>, String> {
    if !Path::new(LSREGISTER).exists() {
        return Ok(None);
    }
    let dump = crate::bounded::output(Command::new(LSREGISTER).arg("-dump"), None, DUMP_WITHIN)
        .map_err(|why| format!("lsregister -dump: {why}"))?;
    Ok(Some(strays(&String::from_utf8_lossy(&dump), |p| Path::new(p).exists())))
}

/// The verb.
pub(crate) fn strays_subcommand(args: Vec<String>) -> ExitCode {
    let mut json = false;
    let mut clear = false;
    for arg in &args {
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--json" => json = true,
            "clear" => clear = true,
            other => {
                prova_core::errln!("prova strays: no option {other:?}: it takes clear, or --json\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let held = match read() {
        Ok(Some(held)) => held,
        Ok(None) => {
            let said = "this host has no LaunchServices (not macOS), so no bundle is held";
            if json {
                prova_core::outln!("{}", serde_json::json!({ "said": said }));
            } else {
                prova_core::outln!("{said}");
            }
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            prova_core::errln!("prova strays: LaunchServices couldn't be read: {why}");
            return ExitCode::FAILURE;
        }
    };
    if clear {
        return clear_all(&held);
    }
    if json {
        prova_core::outln!("{}", serde_json::json!({ "strays": held }));
    } else if held.is_empty() {
        prova_core::outln!("none: LaunchServices holds no gone bundle under a temp root");
    } else {
        for path in &held {
            prova_core::outln!("{path}");
        }
        prova_core::outln!("{} held; `{CLEAR}` unregisters them", held.len());
    }
    if held.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// What one clear did with each path it was given.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Cleared {
    /// Unregistered.
    pub(crate) gone: Vec<String>,
    /// There again when it came to it (a run placed a bundle at that path since the dump), so left registered.
    pub(crate) kept: Vec<String>,
    /// Not unregistered, and why.
    pub(crate) failed: Vec<(String, String)>,
}

/// Unregisters each of `held` that `exists` still says is gone, asked again just before its own call: the dump that
/// listed it was read up to its bound earlier, and a path a run has placed a bundle at since is that run's, live.
pub(crate) fn cleared(
    held: &[String],
    exists: impl Fn(&str) -> bool,
    unregister: impl Fn(&str) -> Result<(), String>,
) -> Cleared {
    let mut out = Cleared::default();
    for path in held {
        if exists(path) {
            out.kept.push(path.clone());
        } else {
            match unregister(path) {
                Ok(()) => out.gone.push(path.clone()),
                Err(why) => out.failed.push((path.clone(), why)),
            }
        }
    }
    out
}

/// Unregisters each of `held` still gone, one bounded call apiece, and says how many went, how many came back, and the
/// first that didn't go, by name.
fn clear_all(held: &[String]) -> ExitCode {
    let done = cleared(
        held,
        |p| Path::new(p).exists(),
        |p| crate::bounded::output(Command::new(LSREGISTER).args(["-u", p]), None, UNREGISTER_WITHIN).map(drop),
    );
    let back = match done.kept.len() {
        0 => String::new(),
        n => format!("; {n} kept, there again since the dump"),
    };
    prova_core::outln!("cleared {} of {}: LaunchServices no longer holds them{back}", done.gone.len(), held.len());
    match done.failed.first() {
        None => ExitCode::SUCCESS,
        Some((path, why)) => {
            prova_core::errln!("{} not cleared; the first, {path}: {why}", done.failed.len());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[path = "cmd_strays_tests.rs"]
mod tests;
