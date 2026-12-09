//! `run { falsify, patch }` and `job { name }`: a plant over MCP is a named job (crate::plant::job). The
//! call starts `prova tests falsify --patch …`, detached, with the CLI's own flags, and answers at once;
//! what became of it is asked by name, within a bound.

use super::*;

/// How long `job` waits for an outcome when `wait_s` says nothing, and the longest it waits whatever it says.
const WAIT_DEFAULT_S: u64 = 10;
const WAIT_MAX_S: u64 = 20;

/// Whether `req` asks for a plant, or why it asks for one wrongly: the CLI's own refusals, in the tool's words.
pub(super) fn asks_plant(req: &RunRequest) -> Result<bool, String> {
    if req.patch.is_none() {
        if req.runs.is_some() || req.cases.is_some() {
            return Err(
                "runs and cases judge a plant — pass them with run { falsify = true, patch = \"<diff>\" }".into()
            );
        }
        return Ok(false);
    }
    if !req.selection.falsify.unwrap_or(false) {
        return Err("patch plants a defect for run { falsify = true, patch = \"<diff>\" }; it is not a run field \
                    on its own"
            .into());
    }
    if req.topology.is_some() {
        return Err("patch takes no topology: a plant's runs are cold, each its own".into());
    }
    let runs = req.runs.unwrap_or(1) as usize;
    if runs == 0 {
        return Err("runs expects a positive integer, got 0".into());
    }
    crate::plant::runs_refused(runs).map_or(Ok(true), |why| Err(format!("runs {why}")))
}

/// Start the plant `req` asks for in its package, and name its job.
pub(super) fn start_plant_blocking(env: &McpEnv, req: RunRequest) -> Result<(serde_json::Value, bool), String> {
    let package = req.selection.package.as_deref();
    // Said here, before a job is made of it; the child's own take of the tree is what decides.
    drop(env.hold(package)?);
    let home = job_home(env, package)?;
    let patch = patch_path(req.patch.as_deref().unwrap_or_default(), package)?;
    let argv = plant_argv(env, &home, &req, &patch)?;
    let dir =
        crate::runstate::dir(&home).and_then(|d| prova_core::portable::canonicalize(&d)).map_err(|e| e.to_string())?;
    let job = crate::plant::job::start(&dir, &home.dir, argv)?;
    let log = crate::plant::job::log_path(&dir, &job);
    let said = format!("ask with {}", ask_call(&job, package));
    Ok((json!({ "job": job, "state": "running", "log": log, "said": said }), false))
}

/// The `job` call that asks after `job`, as its caller spells it.
fn ask_call(job: &str, package: Option<&str>) -> String {
    match package {
        Some(package) => format!("job {{ name = {job:?}, package = {package:?} }}"),
        None => format!("job {{ name = {job:?} }}"),
    }
}

fn job_home(env: &McpEnv, package: Option<&str>) -> Result<Home, String> {
    env.locate(package)?.ok_or_else(|| match package {
        Some(p) => format!("no prova.toml found in {p:?} or any parent"),
        None => "no prova.toml found in this directory or any parent".to_string(),
    })
}

/// The patch, absolute: a relative one is the target package's (the directory `package` names), as a CLI
/// run from there would read it.
fn patch_path(patch: &str, package: Option<&str>) -> Result<PathBuf, String> {
    let from = match package.map(Path::new) {
        Some(p) if p.is_file() => p.parent().unwrap_or(p),
        Some(p) => p,
        None => Path::new("."),
    };
    let path = from.join(patch);
    let found =
        prova_core::portable::canonicalize(&path).map_err(|e| format!("patch: cannot read {}: {e}", path.display()))?;
    if !found.is_file() {
        return Err(format!("patch: {} is not a file", found.display()));
    }
    Ok(found)
}

/// The CLI invocation `req` is: every field under the flag it mirrors, joined to its value so no value is
/// ever read as a flag.
fn plant_argv(env: &McpEnv, home: &Home, req: &RunRequest, patch: &Path) -> Result<Vec<String>, String> {
    let manifest = prova_core::portable::canonicalize(&home.manifest)
        .map_err(|e| format!("the manifest {}: {e}", home.manifest.display()))?;
    let mut argv = vec!["tests".to_string(), "falsify".to_string()];
    argv.push(format!("--manifest={}", manifest.display()));
    argv.push(format!("--patch={}", patch.display()));
    let sel = &req.selection;
    let startup = if sel.package.is_none() { env.profile.as_ref() } else { None };
    let singles = [
        ("--runs", req.runs.map(|n| n.to_string())),
        ("--profile", sel.profile.as_ref().or(startup).cloned()),
        ("--jobs", req.jobs.map(|n| n.max(1).to_string())),
        ("--requires", req.requires.clone()),
    ];
    argv.extend(singles.into_iter().filter_map(|(flag, v)| v.map(|v| format!("{flag}={v}"))));
    let lists = [
        ("--case=", &req.cases),
        ("-k=", &sel.keywords),
        ("-k=!", &sel.keyword_excludes),
        ("--tags=", &sel.tags),
        ("--tags=!", &sel.tag_excludes),
        ("--node=", &sel.nodes),
        ("--covering=", &sel.covering),
        ("--switch=", &sel.switches),
    ];
    for (flag, values) in lists {
        argv.extend(values.iter().flatten().map(|v| format!("{flag}{v}")));
    }
    let bare = [("--last-failed", sel.last_failed), ("--promises", sel.promises), ("--due", req.due)];
    argv.extend(bare.into_iter().filter(|(_, on)| on.unwrap_or(false)).map(|(flag, _)| flag.to_string()));
    argv.extend(env.cli_packages.iter().map(|p| format!("--package={p}")));
    Ok(argv)
}

/// `job` — what became of a plant, within the bound: running, done, or died without an outcome.
pub(super) fn job_blocking(env: &McpEnv, req: JobRequest) -> Result<(serde_json::Value, bool), String> {
    let package = req.package.as_deref();
    let dir = crate::var::path(&job_home(env, package)?).join("running");
    let wait = std::time::Duration::from_secs(req.wait_s.unwrap_or(WAIT_DEFAULT_S).min(WAIT_MAX_S));
    let answer = crate::plant::job::ask(&dir, &req.name, wait)?;
    let log = crate::plant::job::log_path(&dir, &req.name);
    let job = req.name.as_str();
    Ok(match answer {
        crate::plant::job::Answer::Running => {
            let said = format!("still running; ask again with {}", ask_call(job, package));
            (json!({ "job": job, "state": "running", "log": log, "said": said }), false)
        }
        crate::plant::job::Answer::Done(outcome) => {
            let pass = outcome.exit == 0;
            let body = json!({
                "job": job, "state": "done", "exit": outcome.exit, "pass": pass,
                "last_line": outcome.last_line, "runs": outcome.runs, "log": log,
            });
            (body, !pass)
        }
        crate::plant::job::Answer::Died => {
            let said = format!("the job died without an outcome; its log is {}", log.display());
            (json!({ "job": job, "state": "died", "log": log, "said": said }), true)
        }
    })
}
