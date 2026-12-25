//! `prova doctor [--json]`: what is wrong with this host's setup for prova, the fix as it would be run, and whose it
//! is. It changes nothing (the product architecture's §5.2 `doctor`): each line's fix is its own verb, run by whoever
//! the line names.

use std::process::ExitCode;

const USAGE: &str = "usage: prova doctor [--json]\n\n\
    What is wrong with this host's setup for prova: one line for each check, `ok` or `warn`, a warn\n\
    with the fix as it would be run and whose it is. It changes nothing. Exits 1 when any line warns.\n\n\
    stray-bundles     LaunchServices holds no gone app bundle under a temp root (`prova strays`)\n\
    spotlight-roots   Spotlight indexes no root a run writes (the temp roots, cargo's target and\n\
                      build dirs, this directory's target/ and .prova/var)\n\n\
    --json   one object: {\"lines\": [{\"name\", \"ok\", \"said\", \"fix\"?, \"whose\"?}]}";

/// One check's answer.
struct Line {
    name: &'static str,
    ok: bool,
    said: String,
    fix: Option<String>,
    whose: Option<&'static str>,
}

/// The stray-bundles line, from what [`crate::cmd_strays::read`] answered.
fn stray_bundles(read: Result<Option<Vec<String>>, String>) -> Line {
    let name = "stray-bundles";
    match read {
        Ok(None) => {
            Line { name, ok: true, said: "no LaunchServices on this host (not macOS)".into(), fix: None, whose: None }
        }
        Ok(Some(held)) if held.is_empty() => Line {
            name,
            ok: true,
            said: "LaunchServices holds no gone app bundle under a temp root".into(),
            fix: None,
            whose: None,
        },
        Ok(Some(held)) => Line {
            name,
            ok: false,
            said: format!(
                "LaunchServices holds {} app bundle(s) gone from a temp root, each churn for Spotlight's \
                 corespotlightd; clearing a gone one breaks nothing: {}{}",
                held.len(),
                held[0],
                if held.len() > 1 { format!(" and {} more", held.len() - 1) } else { String::new() }
            ),
            fix: Some(crate::cmd_strays::CLEAR.into()),
            whose: Some("this host's lane"),
        },
        Err(why) => Line {
            name,
            ok: false,
            said: format!("LaunchServices couldn't be read: {why}"),
            fix: Some("prova strays, again; if it stalls, the host is loaded or LaunchServices is wedged".into()),
            whose: Some("this host's lane"),
        },
    }
}

/// The spotlight-roots line, from what [`spotlight_read`] answered: each root a run writes, with how many of its items
/// Spotlight's index holds. Pure.
fn spotlight_roots(read: Option<Vec<(String, Result<u64, String>)>>) -> Line {
    let name = "spotlight-roots";
    let Some(roots) = read else {
        return Line { name, ok: true, said: "no Spotlight on this host (not macOS)".into(), fix: None, whose: None };
    };
    let indexed: Vec<String> =
        roots.iter().filter_map(|(r, n)| n.as_ref().ok().filter(|n| **n > 0).map(|n| format!("{r} ({n})"))).collect();
    let unread: Vec<String> =
        roots.iter().filter_map(|(r, n)| n.as_ref().err().map(|why| format!("{r}: {why}"))).collect();
    if indexed.is_empty() && unread.is_empty() {
        let mut said: Vec<&str> = roots.iter().map(|(r, _)| r.as_str()).collect();
        said.truncate(6);
        return Line {
            name,
            ok: true,
            said: format!("Spotlight indexes none of the {} root(s) a run writes: {}", roots.len(), said.join(", ")),
            fix: None,
            whose: None,
        };
    }
    if indexed.is_empty() {
        return Line {
            name,
            ok: false,
            said: format!("Spotlight's index couldn't be read for {}", unread.join("; ")),
            fix: Some("prova doctor, again; if mdfind stalls, the host is loaded or mds is wedged".into()),
            whose: Some("this host's lane"),
        };
    }
    Line {
        name,
        ok: false,
        said: format!(
            "Spotlight indexes {} root(s) a run churns, each write re-indexed by mds and corespotlightd: {}{}",
            indexed.len(),
            indexed.join(", "),
            if unread.is_empty() { String::new() } else { format!("; unread: {}", unread.join("; ")) }
        ),
        fix: Some(
            "add each root to System Settings › Spotlight › Search Privacy (or turn indexing off for a build \
             volume of its own: sudo mdutil -i off <volume>)"
                .into(),
        ),
        whose: Some("this host's person (the Privacy list is clicked, never written)"),
    }
}

/// Spotlight's own query tool.
const MDFIND: &str = "/usr/bin/mdfind";

/// A count over a large indexed tree is seconds on a loaded host; past this it is said, never waited on.
const COUNT_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);

/// The roots a run writes on this host, each once, as they exist: the temp roots, cargo's target and build dirs when
/// set, and this directory's `target` and `.prova/var`.
fn run_roots() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |p: std::path::PathBuf| {
        if let Ok(p) = p.canonicalize() {
            let p = p.display().to_string();
            if !out.contains(&p) {
                out.push(p);
            }
        }
    };
    add("/private/tmp".into());
    add(std::env::temp_dir());
    for var in ["CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
        if let Some(dir) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            add(dir.into());
        }
    }
    if let Ok(here) = std::env::current_dir() {
        add(here.join("target"));
        add(here.join(".prova").join("var"));
    }
    out
}

/// What Spotlight's index holds under each root a run writes, read now: `None` off macOS. Each count is bounded.
fn spotlight_read() -> Option<Vec<(String, Result<u64, String>)>> {
    if !std::path::Path::new(MDFIND).exists() {
        return None;
    }
    let count = |root: &str| {
        let mut cmd = std::process::Command::new(MDFIND);
        // Every item with a display name: `-name .` matches the same set, and says more on stderr.
        cmd.args(["-onlyin", root, "-count", "kMDItemDisplayName == \"*\""]);
        let out = crate::bounded::output(&mut cmd, None, COUNT_WITHIN).map_err(|why| format!("mdfind: {why}"))?;
        let text = String::from_utf8_lossy(&out);
        text.trim().parse::<u64>().map_err(|_| format!("mdfind answered {:?}, not a count", text.trim()))
    };
    let mut out = Vec::new();
    for root in run_roots() {
        let n = count(&root);
        out.push((root, n));
    }
    Some(out)
}

/// The verb.
pub(crate) fn doctor_subcommand(args: Vec<String>) -> ExitCode {
    let mut json = false;
    for arg in &args {
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--json" => json = true,
            other => {
                prova_core::errln!("prova doctor: no option {other:?}: it takes --json alone\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let lines = [stray_bundles(crate::cmd_strays::read()), spotlight_roots(spotlight_read())];
    if json {
        let lines: Vec<_> = lines
            .iter()
            .map(|l| {
                let mut o = serde_json::json!({ "name": l.name, "ok": l.ok, "said": l.said });
                if let Some(fix) = &l.fix {
                    o["fix"] = fix.clone().into();
                }
                if let Some(whose) = l.whose {
                    o["whose"] = whose.into();
                }
                o
            })
            .collect();
        prova_core::outln!("{}", serde_json::json!({ "lines": lines }));
    } else {
        for l in &lines {
            prova_core::outln!("{:<5} {}: {}", if l.ok { "ok" } else { "warn" }, l.name, l.said);
            if let Some(fix) = &l.fix {
                prova_core::outln!(
                    "      fix: {fix}{}",
                    l.whose.map(|w| format!("  (whose: {w})")).unwrap_or_default()
                );
            }
        }
    }
    if lines.iter().all(|l| l.ok) {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_stray_warns_with_its_fix_and_whose() {
        let line = stray_bundles(Ok(Some(vec!["/private/tmp/a.app".into(), "/private/tmp/b.app".into()])));
        assert!(!line.ok);
        assert!(
            line.said.contains("2 app bundle(s)") && line.said.contains("/private/tmp/a.app and 1 more"),
            "{}",
            line.said
        );
        assert_eq!(line.fix.as_deref(), Some("prova strays clear"));
        assert_eq!(line.whose, Some("this host's lane"));
    }

    #[test]
    fn none_held_or_no_launchservices_is_ok() {
        assert!(stray_bundles(Ok(Some(vec![]))).ok);
        assert!(stray_bundles(Ok(None)).ok);
    }

    #[test]
    fn an_indexed_root_warns_with_its_count_fix_and_whose() {
        let line = spotlight_roots(Some(vec![("/private/tmp".into(), Ok(0)), ("/v/target".into(), Ok(3856))]));
        assert!(!line.ok);
        assert!(line.said.contains("1 root(s)") && line.said.contains("/v/target (3856)"), "{}", line.said);
        assert!(!line.said.contains("/private/tmp"), "an unindexed root isn't named: {}", line.said);
        assert!(line.fix.as_deref().is_some_and(|f| f.contains("Search Privacy")));
        assert!(line.whose.is_some_and(|w| w.contains("person")));
    }

    #[test]
    fn no_root_indexed_or_no_spotlight_is_ok() {
        let line = spotlight_roots(Some(vec![("/private/tmp".into(), Ok(0)), ("/v/target".into(), Ok(0))]));
        assert!(line.ok && line.said.contains("none of the 2 root(s)"), "{}", line.said);
        assert!(spotlight_roots(None).ok);
    }

    #[test]
    fn an_unread_count_is_said_never_ok() {
        let line = spotlight_roots(Some(vec![("/private/tmp".into(), Err("mdfind: timed out after 60s".into()))]));
        assert!(!line.ok && line.said.contains("timed out"), "{}", line.said);
        let both = spotlight_roots(Some(vec![("/a".into(), Ok(2)), ("/b".into(), Err("mdfind: timed out".into()))]));
        assert!(!both.ok && both.said.contains("/a (2)") && both.said.contains("unread: /b"), "{}", both.said);
    }

    #[test]
    fn an_unread_launchservices_is_said_never_ok() {
        let line = stray_bundles(Err("lsregister -dump: timed out after 180s".into()));
        assert!(!line.ok && line.said.contains("timed out"), "{}", line.said);
    }
}
