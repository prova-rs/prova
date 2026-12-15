//! `prova dirs [--json]`: the cargo target and build dirs a run here builds into (D m/81032, H's should
//! the-record-sits-with-the-build). A run settles cargo's resolved dirs for its checkout before anything builds
//! (crate::checkout_dirs: another checkout's dirs replaced by this one's own space), so the dirs an outer process sees
//! in its environment are not where a run in another checkout builds. This answers the settled pair by the same
//! resolution a run uses, so a reader (prova.cargo's warm record for a cwd outside the run's checkout) never keeps a
//! second copy of the rule (rule 2).

use std::process::ExitCode;

const USAGE: &str = "usage: prova dirs [--json]\n\n\
    The cargo target and build dirs a run in this directory builds into, settled for its checkout\n\
    as every run settles them: cargo's own resolution (env, .cargo/config.toml), with a dir that is\n\
    another checkout's replaced by this checkout's own space and said. Outside a cargo project there\n\
    are none, and it says so.\n\n\
    Not a pure read: it claims each dir it answers that no checkout has claimed, as a run here would,\n\
    by writing this checkout's path to .prova-checkout in it.\n\n\
    --json   one object: {\"target\": \"…\", \"build\": \"…\"}, or {\"said\": \"…\"} when there are none";

/// The verb.
pub(crate) fn dirs_subcommand(args: Vec<String>) -> ExitCode {
    let mut json = false;
    for arg in &args {
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--json" => json = true,
            other => {
                prova_core::errln!("prova dirs: no option {other:?}: it takes --json alone\n\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    match crate::build_lease::settled_dirs() {
        Ok(Some((target, build))) => {
            if json {
                prova_core::outln!(
                    "{}",
                    serde_json::json!({ "target": target.display().to_string(), "build": build.display().to_string() })
                );
            } else {
                prova_core::outln!("target  {}\nbuild   {}", target.display(), build.display());
            }
            ExitCode::SUCCESS
        }
        Ok(None) => {
            let said = "not in a cargo project: no Cargo.toml here or above, so a run here builds nothing";
            if json {
                prova_core::outln!("{}", serde_json::json!({ "said": said }));
            } else {
                prova_core::outln!("{said}");
            }
            ExitCode::SUCCESS
        }
        Err(why) => {
            prova_core::errln!("prova dirs: the dirs couldn't be read: {why}");
            ExitCode::FAILURE
        }
    }
}
