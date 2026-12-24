//! `prova doctor [--json]`: what is wrong with this host's setup for prova, the fix as it would be run, and whose it
//! is. It changes nothing (the product architecture's §5.2 `doctor`): each line's fix is its own verb, run by whoever
//! the line names.

use std::process::ExitCode;

const USAGE: &str = "usage: prova doctor [--json]\n\n\
    What is wrong with this host's setup for prova: one line for each check, `ok` or `warn`, a warn\n\
    with the fix as it would be run and whose it is. It changes nothing. Exits 1 when any line warns.\n\n\
    stray-bundles   LaunchServices holds no gone app bundle under a temp root (`prova strays`)\n\n\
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
    let lines = [stray_bundles(crate::cmd_strays::read())];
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
    fn an_unread_launchservices_is_said_never_ok() {
        let line = stray_bundles(Err("lsregister -dump: timed out after 180s".into()));
        assert!(!line.ok && line.said.contains("timed out"), "{}", line.said);
    }
}
