//! `prova run`, the manifest-declared runner trampoline, and `prova switches`.

use super::*;

/// `prova run [<lane>]` — the lanes front door. A lane is a `[profiles.<name>]` table; the verb
/// is sugar for `--profile <lane>` (the composable primitive stays — it is what other verbs
/// compose with: `prova list -p ut`), never a second code path. `prova run --list` shows the
/// package's lanes offline, from the manifest alone — the "what can I run right now" answer,
/// mirroring `init --list`.
pub(crate) fn run_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let mut args = args.into_iter().peekable();
    match args.peek().map(String::as_str) {
        Some("-h") | Some("--help") => {
            prova_core::outln!(
                "usage: prova run [<lane>] [run options]\n\
                 \x20      prova run --list [--json]\n\
                 \x20      prova run show <run-id> --format json\n\n\
                 A lane is a [profiles.<name>] table in prova.toml — a named way to run the\n\
                 suite (its own selection, guarantees, env). `prova run ut` is exactly\n\
                 `prova --profile ut`; everything after the lane composes as usual\n\
                 (`prova run ut -k orders`). With no lane, same as bare `prova`."
            );
            ExitCode::SUCCESS
        }
        // One run's record by its id (E m/18306): `show` is the verb, never a lane named show.
        Some("show") => {
            args.next();
            crate::record::show_subcommand(args.collect())
        }
        Some("--list") => {
            args.next();
            let json = args.next().as_deref() == Some("--json");
            // For machinery (Horai picks a lane by name, E m/11644, L m/11656): the manifest prova
            // found, its default run, and every named lane with its line, under `schema` (rule 8: a reader
            // refuses a higher one by name and skips keys it doesn't know). The default run is not a lane,
            // so it has no name a reader could hand to `prova run` (D m/11690). No manifest is an answer,
            // `{"schema": 1, "manifest": null, "default": null, "profiles": []}` and exit 0, never an error
            // to read words from.
            if json {
                let home = match home::find(std::path::Path::new(".")) {
                    Ok(Some(h)) => h,
                    Ok(None) => {
                        prova_core::outln!(
                            "{}",
                            serde_json::json!({ "schema": 1, "manifest": null, "default": null, "profiles": [] })
                        );
                        return ExitCode::SUCCESS;
                    }
                    Err(e) => {
                        prova_core::errln!("prova: {e}");
                        return crate::exit::config();
                    }
                };
                let manifest = match read_manifest(&home) {
                    Ok(m) => m,
                    Err(code) => return code,
                };
                let lanes: Vec<serde_json::Value> = manifest
                    .profiles
                    .iter()
                    .map(|(name, p)| serde_json::json!({ "name": name, "about": lane_line(p) }))
                    .collect();
                prova_core::outln!(
                    "{}",
                    serde_json::json!({
                        "schema": 1,
                        "manifest": home.manifest.display().to_string(),
                        "default": { "about": "the [run] table — what bare `prova` runs" },
                        "profiles": lanes,
                    })
                );
                return ExitCode::SUCCESS;
            }
            let home = match resolve_home(None) {
                Ok(h) => h,
                Err(code) => return code,
            };
            let manifest = match read_manifest(&home) {
                Ok(m) => m,
                Err(code) => return code,
            };
            prova_core::outln!("  {:<12}  the [run] table — what bare `prova` runs", "(default)");
            for (name, p) in &manifest.profiles {
                prova_core::outln!("  {:<12}  {}", name, lane_line(p));
            }
            if manifest.profiles.is_empty() {
                prova_core::outln!();
                prova_core::outln!("  No lanes declared — add [profiles.<name>] tables to prova.toml.");
            }
            ExitCode::SUCCESS
        }
        // A leading non-flag argument is the lane, full stop — never a path, so a lane named for
        // the directory it covers (`clients` beside `clients/`) is still the lane. A path handed
        // here is a slip, but only the manifest can say so: its correction rides the unknown-
        // profile error (`resolve_from_manifest`), after the lookup has failed.
        Some(first) if !first.starts_with('-') => {
            let lane = first.to_string();
            args.next();
            let mut rest: Vec<String> = vec!["--profile".to_string(), lane];
            rest.extend(args);
            run(rest, clock)
        }
        // No lane: same as bare `prova`, with whatever flags followed.
        _ => run(args.collect(), clock),
    }
}

/// One `run --list` line for a lane: its declared description, else a summary of what it changes.
pub(crate) fn lane_line(p: &crate::manifest::Profile) -> String {
    if let Some(d) = p.description.as_deref().filter(|d| !d.trim().is_empty()) {
        return d.to_string();
    }
    let mut chips: Vec<String> = Vec::new();
    if !p.tags.is_empty() {
        chips.push(format!("tags: {}", p.tags.join(", ")));
    }
    if !p.proofs.is_empty() {
        chips.push(format!("proofs: {}", p.proofs.join(", ")));
    }
    if let Some(jobs) = p.jobs {
        chips.push(format!("jobs: {jobs}"));
    }
    if let Some(budget) = p.budget.as_deref() {
        chips.push(format!("budget: {budget}"));
    }
    if !p.must_run.is_empty() {
        chips.push(format!("must_run: {}", p.must_run.join(", ")));
    }
    match p.heed.resolve() {
        crate::manifest::Heed::None => {}
        crate::manifest::Heed::All => chips.push("heeds all reminders".to_string()),
        crate::manifest::Heed::Matching(sels) => chips.push(format!("heeds: {}", sels.join(", "))),
    }
    if !p.env.is_empty() {
        chips.push(format!("env: {} var(s)", p.env.len()));
    }
    if !p.dependencies.is_empty() {
        chips.push(format!("deps: {}", p.dependencies.len()));
    }
    if chips.is_empty() {
        "(no overrides — same as default)".to_string()
    } else {
        chips.join("; ")
    }
}

/// `prova reminders` — the attention account, read back from the run record.
///
/// A query verb: executes nothing, evaluates nothing (conditions evaluate during RUNS — see
/// docs/design/reminders.md). Reports every reminder with its recorded state, DUE first, and exits
/// non-zero when any is due — the `attest` pattern, so "is anything owed attention?" is one exit
/// code for a pipeline.
/// Is any file at/under `root` modified after `stamped`? The freshness sweep behind the
/// `[runner] sources` skip — cheap (hundreds of stats), and errs toward "newer" on any
/// unreadable entry so doubt always rebuilds.
pub(crate) fn newer_than(root: &std::path::Path, stamped: std::time::SystemTime) -> bool {
    let meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(_) => return true,
    };
    if meta.is_dir() {
        let entries = match std::fs::read_dir(root) {
            Ok(e) => e,
            Err(_) => return true,
        };
        for entry in entries {
            match entry {
                Ok(e) => {
                    if newer_than(&e.path(), stamped) {
                        return true;
                    }
                }
                Err(_) => return true,
            }
        }
        false
    } else {
        meta.modified().map(|m| m > stamped).unwrap_or(true)
    }
}

/// The declared `[runner] bin` on this platform: the path as written, else with the platform's
/// executable suffix. A manifest names `target/debug/prova` once for every OS; on Windows the
/// file is `prova.exe`, and reading the bare name found nothing, so freshness fell back to the
/// cached stamp and the hop rebuilt the very binary it was running in (Build, windows, 2026-11-02).
fn subject_path(home: &Home, bin: &str) -> std::path::PathBuf {
    subject_path_with(home, bin, std::env::var_os("CARGO_TARGET_DIR").as_deref())
}

/// [`subject_path`] with the target dir given, so a test never reads the environment it runs in.
fn subject_path_with(home: &Home, bin: &str, cargo_target_dir: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    let path = declared_under(&home.dir, bin, cargo_target_dir);
    if path.exists() || std::env::consts::EXE_SUFFIX.is_empty() {
        return path;
    }
    let mut suffixed = path.clone().into_os_string();
    suffixed.push(std::env::consts::EXE_SUFFIX);
    let suffixed = std::path::PathBuf::from(suffixed);
    if suffixed.exists() {
        suffixed
    } else {
        path
    }
}

/// Where a declared `bin` is: under `home`, except that one under `target/` follows a non-empty
/// `CARGO_TARGET_DIR`, exactly as the cargo build that provisions it does. A gate that points cargo
/// elsewhere (Herald's per-repository target) otherwise looked for the subject in a `target/` cargo
/// never wrote, and every nested proof ran a missing binary (exit 127, Herald, 2026-11-09).
fn declared_under(home: &std::path::Path, bin: &str, cargo_target_dir: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    let declared = std::path::Path::new(bin);
    match (declared.strip_prefix("target"), cargo_target_dir.filter(|d| !d.is_empty())) {
        (Ok(rest), Some(target)) => home.join(target).join(rest),
        _ => home.join(declared),
    }
}

/// Where the provision stamp is: in the target dir the subject is built into, so it speaks for that
/// build alone. A stamp kept in `target/` whatever `CARGO_TARGET_DIR` said let a build into one
/// directory vouch for an old binary in another, and a suite judged a prova two releases behind.
/// A `bin` outside `target/` never moves, and neither does its stamp.
fn stamp_path(home: &Home, bin: &str, cargo_target_dir: Option<&std::ffi::OsStr>) -> std::path::PathBuf {
    let follows = cargo_target_dir.filter(|_| std::path::Path::new(bin).starts_with("target"));
    declared_under(&home.dir, "target/.prova-runner-stamp", follows)
}

/// When the subject was last made current: the LATER of the provision stamp and the bin's own
/// mtime. A direct `cargo build` of the subject produces exactly the artifact `prova.bin`
/// injects — it IS a provision, and the stamp not knowing about it once sent an MCP handshake
/// into a redundant multi-second build (measured live, under the retired re-exec model).
/// `None` when there is no bin: whatever the stamp says, a subject that isn't there is never current.
fn provision_reference(
    home: &Home,
    runner: &crate::manifest::RunnerSection,
    stamp: &std::path::Path,
) -> Option<std::time::SystemTime> {
    let read = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let bin = read(&subject_path(home, &runner.bin))?;
    Some(read(stamp).map_or(bin, |stamped| stamped.max(bin)))
}

fn provision_runner(home: &Home, runner: &crate::manifest::RunnerSection, force: bool) -> Option<ExitCode> {
    let build = runner.build.as_deref()?;
    let stamp = stamp_path(home, &runner.bin, std::env::var_os("CARGO_TARGET_DIR").as_deref());
    let fresh = !force
        && !runner.sources.is_empty()
        && provision_reference(home, runner, &stamp)
            .map(|stamped| {
                let mut roots: Vec<std::path::PathBuf> = runner.sources.iter().map(|s| home.dir.join(s)).collect();
                roots.push(home.manifest.clone());
                !roots.iter().any(|r| newer_than(r, stamped))
            })
            .unwrap_or(false);
    if fresh {
        return None;
    }
    // The build IS a critical section under the package's declared locks (`[runner] locks =
    // ["cargo"]`): the provision must never race a proof holding `writes("cargo")` in another
    // prova instance — the exact house rule the suite encodes. Blocking hold: waiting for the
    // other holder is the point, and dropping the handles releases.
    let mut held: Vec<prova_core::locks::Hold> = Vec::new();
    for token in &runner.locks {
        // Narrated with its duration (docs/design/agent-ergonomics.md#narrate-lock-waits): the
        // provision is the first thing a run does, so a silent blocking hold here reads as prova
        // hanging before it has said anything at all.
        match prova_core::locks::hold_timed(token, false, false, Some(&home.dir)) {
            Ok((handle, waited)) => {
                if waited >= std::time::Duration::from_millis(400) {
                    prova_core::errln!(
                        "prova: waited {:.1}s for lock {token:?} (held by another prova instance) \
                         before provisioning the subject",
                        waited.as_secs_f64()
                    );
                }
                held.push(handle);
            }
            Err(e) => prova_core::errln!(
                "prova: [runner] lock {token:?}: {e} — provisioning without the cross-instance \
                 hold (visible degradation, never silent)"
            ),
        }
    }
    let mut command = if cfg!(windows) {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", build]);
        c
    } else {
        let mut c = std::process::Command::new("sh");
        c.args(["-c", build]);
        c
    };
    // The build writes to OUR stderr and reads no stdin: a run's stdout carries the report
    // (`--format json`), and inside `prova mcp` stdin and stdout ARE the JSON-RPC channel — a
    // line of build chatter there is a corrupt frame, a read is a stolen request.
    let status = build_status(&mut command, &home.dir);
    drop(held);
    match status {
        Ok(s) if s.success() => {
            if !runner.sources.is_empty() {
                if let Some(dir) = stamp.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&stamp, b"");
            }
            None
        }
        Ok(s) => {
            prova_core::errln!(
                "prova: [runner] build failed ({s}) — the declared runner could not be \
                 provisioned; fix the build, or invoke a prova without this manifest"
            );
            Some(crate::exit::host())
        }
        Err(e) => {
            prova_core::errln!("prova: [runner] build could not start: {e}");
            Some(crate::exit::host())
        }
    }
}

/// The `[runner]` section, read leniently (bridging version skew is its job — a field this
/// binary predates must not silently disarm it). `None` when the manifest declares none.
pub(crate) fn declared_subject(home: &Home) -> Option<Result<crate::manifest::RunnerSection, ExitCode>> {
    let text = std::fs::read_to_string(&home.manifest).ok()?;
    let value: toml::Value = toml::from_str(&text).ok()?;
    let table = value.get("runner")?.as_table()?;
    // A DECLARED [runner] that cannot be read is loud, never a silent proceed: a typo'd `bin`
    // would put the conductor in the subject's seat — the installed binary judging the tree,
    // the exact footgun this section exists to kill.
    let Some(bin) = table.get("bin").and_then(|v| v.as_str()) else {
        prova_core::errln!(
            "prova: [runner] declares no readable `bin` — the subject cannot be resolved; fix \
             the manifest ([runner] bin = \"<home-relative path>\")"
        );
        return Some(Err(crate::exit::config()));
    };
    Some(Ok(crate::manifest::RunnerSection {
        build: table.get("build").and_then(|v| v.as_str()).map(String::from),
        bin: bin.to_string(),
        sources: table
            .get("sources")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).map(String::from).collect())
            .unwrap_or_default(),
        locks: table
            .get("locks")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).map(String::from).collect())
            .unwrap_or_default(),
    }))
}

/// Provision the binary under test — just in time, only when a RUN asks: the CLI run path, or an
/// MCP `run` (docs/design/manifest.md#runner-is-the-subject-not-the-conductor). Nothing re-execs:
/// the binary you invoke conducts, and `[runner]` names the SUBJECT — the build `prova.bin`
/// injects, so nested proofs judge this tree's build while your installed prova stays the tool
/// in your hand. Freshness compares sources against the LATER of the provision stamp and the
/// bin's own mtime (a direct `cargo build` of the subject IS a provision); `force` (-U) builds
/// unconditionally. `Some(code)` is a provisioning failure to exit with.
pub(crate) fn provision_subject(home: &Home, force: bool) -> Option<ExitCode> {
    // A `prova.bin` child inside a proof IS the subject — rebuilding underneath a live suite
    // would thrash it. Empty counts as unset, so a sandbox proof re-arms provisioning.
    let nested = std::env::var("PROVA_RUN_DEPTH").map(|v| !v.is_empty()).unwrap_or(false);
    if nested {
        return None;
    }
    let runner = match declared_subject(home)? {
        Ok(r) => r,
        Err(code) => return Some(code),
    };
    provision_runner(home, &runner, force)
}

/// The env override naming the subject outright: an absolute path to the binary `prova.bin` must
/// resolve to, ahead of any declared `[runner]`.
///
/// For the one caller that builds a DIFFERENT artifact of this same tree and needs the suite to
/// exercise THAT one — coverage. The layered conduct runs the suite through an instrumented build
/// and depends on `prova.bin` children being instrumented too, because the recursion is where the
/// runtime actually executes; with the declared `[runner]` winning, every child was the ordinary
/// uninstrumented `target/debug/prova`, contributing nothing. Measured: a 197-second conduct wrote
/// TWO profraws and the layer read 45% against a 69% floor, with no coverage having been lost.
///
/// An ENV var rather than a flag because the recursion is arbitrarily deep: a flag stops at the
/// first child, while every descendant inherits this (the same reason `LLVM_PROFILE_FILE` works).
/// Precedent: `PROVA_RUN_DEPTH`, also run-scoped mechanism rather than configuration.
///
/// Deliberately NOT a general configuration surface — the manifest is where a package says what it
/// tests, and reading the subject from the ambient environment is exactly the silent split
/// `[runner]` exists to remove. Nothing in prova sets it; a conduct that means it sets it, and the
/// coverage proof asserts afterwards that the recursion was actually measured, so this cannot fail
/// quietly the way the arrangement it replaces did.
const SUBJECT_BIN_ENV: &str = "PROVA_SUBJECT_BIN";

/// The binary nested proofs reach as `prova.bin`: the explicit override when one is set, else the
/// declared subject when the manifest names one, else this executable. Resolution only —
/// provisioning is the run path's explicit act.
pub(crate) fn subject_bin(home: Option<&Home>) -> Option<std::path::PathBuf> {
    // Empty counts as unset, matching `PROVA_RUN_DEPTH`: a child that clears the variable rather
    // than removing it means "no override", not "the subject is the empty path".
    if let Some(path) = std::env::var_os(SUBJECT_BIN_ENV).filter(|v| !v.is_empty()) {
        return Some(std::path::PathBuf::from(path));
    }
    if let Some(home) = home {
        if let Some(Ok(runner)) = declared_subject(home) {
            return Some(subject_path(home, &runner.bin));
        }
    }
    prova_core::current_exe().ok()
}

pub(crate) fn switches_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    for arg in &args {
        if arg == "-h" || arg == "--help" {
            prova_core::outln!(
                "usage: prova switches\n\n\
                 Lists every declared opt-in class (`switch = \"<class>\"` on a test, group, or\n\
                 suite.config): how many tests it gates, and who throws it — [run] (every run),\n\
                 the profiles listing it in `switches = [...]`, or nobody (ad-hoc only: `-s`).\n\n\
                 Collects the suite but executes nothing. An ad-hoc-only class is a legitimate\n\
                 posture, surfaced so it is a visible fact rather than an accident."
            );
            return ExitCode::SUCCESS;
        }
    }
    let mut full = vec!["--switches-list".to_string()];
    full.extend(args);
    run(full, clock)
}

/// `--wait-timeout`'s argument, in the one grammar `PROVA_LOCK_WAIT_TIMEOUT` also speaks.
fn parse_wait_timeout(raw: &str) -> Result<Option<std::time::Duration>, String> {
    prova_core::locks::parse_bound(raw)
}

/// `prova locks [--machine|--all]` — who holds what, right now.
///
/// The question this answers used to have no answer at all: a `flock` is anonymous, so an
/// operator staring at a queued build could only reach for `ps` (docs/plans/lock-starvation.md).
/// Held-ness is asked of the KERNEL and identity of the sidecar records, which is why a token can
/// legitimately read as held with nobody named — an external tool joining the convention from a
/// Makefile owes prova no record, and reporting that honestly beats implying the token is free.
pub(crate) fn locks_subcommand(args: Vec<String>) -> ExitCode {
    let mut machine = false;
    let mut all = false;
    for arg in &args {
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova locks [--machine] [--all]\n\n\
                     Every lock token in scope, held or free, with who is holding it — the\n\
                     answer to \"what is my build queued behind?\" (`prova learn locks`).\n\n\
                     (default)   this package's tokens (<home>/.prova/var/locks/)\n\
                     --machine   the box-wide tokens instead (ports, cross-repo rules)\n\
                     --all       both scopes\n\n\
                     A held token with no holder named is an external tool holding the same\n\
                     file — supported, and reported as what it is. Nothing here can release\n\
                     another process's flock; only ending that process does."
                );
                return ExitCode::SUCCESS;
            }
            "--machine" => machine = true,
            "--all" => all = true,
            other => {
                prova_core::errln!("prova: locks: unknown option {other:?} (see --help)");
                return crate::exit::config();
            }
        }
    }

    let home = home::find(std::path::Path::new(".")).ok().flatten();
    let project_dir = home.as_ref().map(|h| h.dir.as_path());
    let mut scopes: Vec<(&str, bool)> = Vec::new();
    if all || !machine {
        if project_dir.is_none() && !all && !machine {
            prova_core::errln!(
                "prova: no prova.toml found walking up — package locks need a package \
                 (use --machine for the box-wide tokens)"
            );
            return crate::exit::config();
        }
        if project_dir.is_some() {
            scopes.push(("package", false));
        }
    }
    if all || machine {
        scopes.push(("machine", true));
    }

    let mut any = false;
    for (label, is_machine) in scopes {
        let rows = prova_core::locks::survey(is_machine, project_dir);
        if rows.is_empty() {
            // Say WHERE nothing was found. An empty scope is exactly when the question is "am I
            // even looking in the same place as the other process?", and a silent skip is how a
            // forked lock directory stays invisible
            // (docs/design/architecture.md#machine-lock-dir-follows-tmpdir).
            prova_core::outln!(
                "{label}  ({}) — no tokens",
                prova_core::locks::lock_dir(is_machine, project_dir).display()
            );
            any = true;
            continue;
        }
        any = true;
        // The directory once, not the path per row: every token below is `<token>.lock` inside
        // it, and that address is the contract — an external tool joins the house rule by
        // flocking a file here, so printing it is teaching, not decoration.
        prova_core::outln!("{label}  ({})", prova_core::locks::lock_dir(is_machine, project_dir).display());
        for row in rows {
            let state = if row.held { "HELD" } else { "free" };
            prova_core::outln!("  {state:<4}  {}", row.token);
            for entry in &row.holders {
                match entry {
                    prova_core::locks::holder::Entry::Live(h) => {
                        let mode = if h.shared { "reader" } else { "writer" };
                        let held_in = h.package.as_deref().map(|p| format!(" (in {p})"));
                        prova_core::outln!(
                            "          {mode} pid {} — {}{}",
                            h.pid,
                            h.what,
                            held_in.unwrap_or_default()
                        );
                    }
                    prova_core::locks::holder::Entry::Unreadable { pid, why } => {
                        prova_core::outln!("          pid {pid} — record unreadable ({why})");
                    }
                }
            }
            if row.held && row.holders.is_empty() {
                prova_core::outln!("          held by an unregistered holder (an external tool on the same file)");
            }
        }
    }
    if !any {
        prova_core::outln!("no lock tokens yet (a token's file appears the first time it is held)");
    }
    ExitCode::SUCCESS
}

/// What `prova lock` was asked for: the token, its mode and scope, the wait policy, and the
/// command to run under the hold.
type LockRequest = (String, bool, bool, prova_core::locks::WaitPolicy, Vec<String>);

/// Parse `prova lock`'s arguments. `Ok(None)` is `--help` (printed, nothing to do); `Err` carries
/// the exit code a usage error or a bad duration should produce.
fn parse_lock_args(args: Vec<String>) -> Result<Option<LockRequest>, ExitCode> {
    let usage = || {
        prova_core::errln!(
            "usage: prova lock <token> [--reads] [--machine] [--wait-timeout <dur>] \
             -- <command> [args…]"
        );
        Err(crate::exit::config())
    };
    let mut token: Option<String> = None;
    let mut shared = false;
    let mut machine = false;
    let mut policy = prova_core::locks::WaitPolicy::default();
    let mut it = args.into_iter();
    let command: Vec<String> = loop {
        match it.next().as_deref() {
            Some("-h") | Some("--help") => {
                prova_core::outln!(
                    "usage: prova lock <token> [--reads] [--machine] [--wait-timeout <dur>] \
                     -- <command> [args…]\n\n\
                     Hold the package lock <token> while <command> runs — the same flock the\n\
                     suite's `locks = {{ … }}` and the [runner] provision hold, so an external\n\
                     build joins the house rule (`prova learn locks`). A bare token is a WRITE\n\
                     hold; --reads is the concurrent hold; --machine spans every repo on the\n\
                     box. Blocks until held, naming the holder while it waits and re-saying so\n\
                     every 60s; forwards the command's exit code; the kernel releases on exit —\n\
                     crashes included.\n\n\
                     --wait-timeout <dur>  give up if the token is not held within <dur> (30m,\n\
                     2h; 60m by default, 0 waits forever). `prova locks` shows who is holding what.\n\
                     PROVA_LOCK_WAIT_TIMEOUT sets the same bound for every prova on this box."
                );
                return Ok(None);
            }
            Some("--reads") => shared = true,
            Some("--writes") => shared = false, // the explicit spelling of the default
            Some("--machine") => machine = true,
            Some("--wait-timeout") => match it.next().as_deref().map(parse_wait_timeout) {
                Some(Ok(bound)) => policy.bound = bound,
                Some(Err(e)) => {
                    prova_core::errln!("prova: lock: --wait-timeout {e}");
                    return Err(crate::exit::config());
                }
                None => return usage(),
            },
            Some("--") => break it.collect(),
            Some(word) if token.is_none() && !word.starts_with('-') => {
                token = Some(word.to_string());
            }
            Some(_) | None => return usage(),
        }
    };
    let (Some(token), false) = (token, command.is_empty()) else {
        return usage();
    };
    Ok(Some((token, shared, machine, policy, command)))
}

/// What `prova lock` says once its command ends: how long it waited and how long the command ran, whenever it waited at
/// all, however briefly. `None` when the token was free and no wait was said.
fn waited_said(token: &str, waited: Option<std::time::Duration>, ran: std::time::Duration) -> Option<String> {
    let waited = waited?;
    Some(format!("prova: waited {:.1}s for lock {token:?}, ran {:.1}s", waited.as_secs_f64(), ran.as_secs_f64()))
}

/// `prova lock <token> [--reads] [--machine] -- <command…>` — the shell-portable spelling of
/// the lock contract (docs/design/architecture.md#lock-wrapper-verb): hold the token, run the
/// command, forward its exit code, release on exit. The suite's own vocabulary: a bare token
/// is a WRITE hold (exclusive, like `locks = { "cargo" }`); `--reads` is the concurrent hold;
/// `--machine` widens past the package. Exists because macOS ships no flock(1) — a Makefile or
/// CI step joins the house rule with this one incantation, and never provisions anything.
pub(crate) fn lock_subcommand(args: Vec<String>) -> ExitCode {
    let (token, shared, machine, policy, command) = match parse_lock_args(args) {
        Ok(Some(parsed)) => parsed,
        Ok(None) => return ExitCode::SUCCESS, // --help
        Err(code) => return code,
    };

    let home = home::find(std::path::Path::new(".")).ok().flatten();
    if home.is_none() && !machine {
        prova_core::errln!(
            "prova: no prova.toml found walking up — a package lock needs a package \
             (use --machine for a box-wide token, or run inside a package)"
        );
        return crate::exit::config();
    }
    let project_dir = home.as_ref().map(|h| h.dir.as_path());
    // Try without blocking first, purely so a wait is SAID — then block for real. The first line
    // now names the holder rather than just the fact of a queue: "held elsewhere" was true for
    // fourteen hours once and pointed at nobody (docs/plans/lock-starvation.md).
    // Set once the wait is said, by the clock, so a wait that was said always ends by saying how long it was: a
    // holder that lets go in the same millisecond leaves nothing on the stall counter.
    let mut waited = None;
    let held = match prova_core::locks::try_hold(&token, shared, machine, project_dir) {
        Ok(Some(f)) => Ok(f),
        _ => {
            match prova_core::locks::lock_path(&token, machine, project_dir) {
                Some(p) => {
                    prova_core::errln!(
                        "prova: waiting for lock {token:?} — {}",
                        prova_core::locks::holder::describe_holders(&p)
                    )
                }
                None => prova_core::errln!("prova: waiting for lock {token:?}…"),
            }
            let since = std::time::Instant::now();
            prova_core::locks::hold_with(&token, shared, machine, project_dir, &policy)
                .inspect(|_| waited = Some(since.elapsed()))
        }
    };
    let _held = match held {
        Ok(f) => f,
        Err(e) => {
            prova_core::errln!("prova: lock {token:?}: {e}");
            return crate::exit::host();
        }
    };
    let ran_from = std::time::Instant::now();
    // Tell the child what we hold, so a prova-shaped command inside the wrapper inherits the hold
    // instead of queuing behind its own parent forever
    // (docs/design/agent-ergonomics.md#a-lock-wrapper-can-wait-on-its-own-parent). Appending to
    // whatever WE inherited is what makes nesting compose.
    let mut child = std::process::Command::new(&command[0]);
    child.args(&command[1..]);
    if let Some(p) = prova_core::locks::lock_path(&token, machine, project_dir) {
        let entry = prova_core::locks::held_env_entry(&token, shared, &p);
        child.env(prova_core::locks::HELD_ENV, prova_core::locks::held_env_value(&entry));
    }
    match child.status() {
        Ok(status) => {
            // The split is the whole point (docs/design/agent-ergonomics.md#narrate-lock-waits):
            // this wrapper is where an operator watches a queued build, and "done in 841.8s"
            // sends them to profile a command that ran for 190s.
            if let Some(said) = waited_said(&token, waited, ran_from.elapsed()) {
                prova_core::errln!("{said}");
            }
            ExitCode::from(status.code().unwrap_or(1) as u8)
        }
        Err(e) => {
            prova_core::errln!("prova: lock: cannot run {:?}: {e}", command[0]);
            crate::exit::host()
        }
    }
}

/// The project's own build, run with its stdout on prova's stderr. Its output is passed through as it is,
/// unmasked: it is the project's build, run before any proof, and a pipe here would hold its live output
/// (docs/design/gate-signals.md#console-is-redacted names this exception).
#[allow(clippy::disallowed_methods, reason = "a child's stdout handed our stderr fd; the build is the project's own")]
fn build_status(
    command: &mut std::process::Command,
    dir: &std::path::Path,
) -> std::io::Result<std::process::ExitStatus> {
    command
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(std::io::stderr()))
        .status()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `prova lock` says "waiting for lock", and a holder that lets go at once still leaves that line answered: a run
    /// that queued says so at its end, and one that never queued says nothing.
    #[test]
    fn a_wait_that_was_said_is_always_answered() {
        use std::time::Duration;
        let ran = Duration::from_millis(1200);
        assert_eq!(
            waited_said("cargo", Some(Duration::ZERO), ran).as_deref(),
            Some("prova: waited 0.0s for lock \"cargo\", ran 1.2s")
        );
        assert_eq!(waited_said("cargo", None, ran), None, "no wait was said, so none is answered");
    }

    /// One manifest `bin` for every OS: the subject is found whether the file carries the
    /// platform's executable suffix or not, so freshness reads the binary just built.
    #[test]
    fn the_declared_bin_is_found_with_the_platform_executable_suffix() {
        let dir = std::env::temp_dir().join(format!("prova-subject-path-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("target/debug")).unwrap();
        let built = dir.join(format!("target/debug/prova{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&built, b"").unwrap();
        let home = Home { manifest: dir.join(".prova.toml"), dir: dir.clone() };
        assert_eq!(subject_path_with(&home, "target/debug/prova", None), built);
        assert_eq!(subject_path_with(&home, "target/debug/absent", None), dir.join("target/debug/absent"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A subject declared under `target/` is found where cargo put it: under `CARGO_TARGET_DIR`
    /// when one is set (relative to home, or absolute), else under home; any other path is home's.
    #[test]
    fn a_declared_bin_under_target_follows_cargo_target_dir() {
        let home = std::path::Path::new("/repo");
        let ctd = |d: &str| Some(std::ffi::OsString::from(d));
        assert_eq!(declared_under(home, "target/debug/prova", None), home.join("target/debug/prova"));
        assert_eq!(
            declared_under(home, "target/debug/prova", ctd("/work/prova/target").as_deref()),
            std::path::PathBuf::from("/work/prova/target/debug/prova")
        );
        assert_eq!(declared_under(home, "target/debug/prova", ctd("out").as_deref()), home.join("out/debug/prova"));
        assert_eq!(declared_under(home, "target/debug/prova", ctd("").as_deref()), home.join("target/debug/prova"));
        assert_eq!(declared_under(home, "bin/prova", ctd("/elsewhere").as_deref()), home.join("bin/prova"));
    }

    /// A lane's `--list` line: the declared description verbatim when present, else a chip
    /// summary of exactly what the lane overrides — and an honest "same as default" when nothing.
    #[test]
    fn lane_line_prefers_description_then_summarizes_overrides() {
        let mut p = crate::manifest::Profile::default();
        assert_eq!(lane_line(&p), "(no overrides — same as default)");

        p.tags = vec!["unit".into()];
        p.jobs = Some(4);
        p.env.insert("RUST_LOG".into(), "debug".into());
        assert_eq!(lane_line(&p), "tags: unit; jobs: 4; env: 1 var(s)");

        p.description = Some("the fast lane".into());
        assert_eq!(lane_line(&p), "the fast lane");
        p.description = Some("   ".into());
        assert_ne!(lane_line(&p), "   ", "a blank description is no description");
    }

    /// The `[runner] sources` freshness sweep: older trees say no, any newer file says yes,
    /// and an unreadable root errs toward "newer" so doubt always rebuilds.
    #[test]
    fn newer_than_finds_the_one_fresh_file_and_doubts_toward_rebuild() {
        let root = std::env::temp_dir().join(format!("prova-newer-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/lib.rs"), "x").unwrap();

        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
        assert!(!newer_than(&root, future), "nothing is newer than a future stamp");

        let past = std::time::SystemTime::UNIX_EPOCH;
        assert!(newer_than(&root, past), "everything is newer than the epoch");

        assert!(newer_than(&root.join("absent"), future), "unreadable ⇒ assume newer");
        let _ = std::fs::remove_dir_all(&root);
    }
}
