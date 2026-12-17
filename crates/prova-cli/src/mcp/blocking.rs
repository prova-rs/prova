//! The `*_blocking` tool bodies — the synchronous work each MCP tool wraps in `blocking(...)`.
//! Split out of `mcp.rs` to keep it under the file-size gate and leave room for new tools
//! (query consolidation, increment 8). A child module, so `use super::*` sees `mcp.rs`'s
//! private types (McpEnv, the request structs, the warm registry, to_selection, …); only the
//! entry fns the tool methods call are `pub(super)`.
#![allow(clippy::result_large_err)]

use super::*;

/// A run is TESTING on either transport, so an MCP run provisions the `[runner]` subject exactly
/// as the CLI run path does (docs/design/manifest.md#runner-is-the-subject-not-the-conductor);
/// the handshake and the query tools never do. A server outlives every edit — without this, each
/// run judged whatever `bin` the last CLI run happened to leave behind.
fn provision_for_run(home: &crate::home::Home) -> Result<(), String> {
    if crate::cmd_run::provision_subject(home, false).is_none() {
        return Ok(());
    }
    // The CLI's reason went to stderr, which a client never sees — the refusal must carry it.
    Err(match crate::cmd_run::declared_subject(home) {
        Some(Ok(runner)) => format!(
            "[runner] build failed — the subject could not be provisioned, so nothing was \
             judged. Reproduce it in {}: `{}` (its output went to the server's stderr)",
            home.dir.display(),
            runner.build.unwrap_or_default()
        ),
        _ => "[runner] declares no readable `bin` — the subject cannot be resolved; fix the \
              manifest ([runner] bin = \"<home-relative path>\")"
            .to_string(),
    })
}

pub(super) fn run_blocking(env: &McpEnv, req: RunRequest) -> Result<(serde_json::Value, bool), String> {
    let call = env.resolve_call(req.selection.profile.as_deref(), req.selection.package.as_deref())?;
    provision_for_run(&call.home)?;

    let mut selection = to_selection(&req.selection);
    // `last_failed`: fold the previous run's failed node paths in, exactly like `--last-failed`.
    // State lives in the home the call RESOLVED to (`call.home`) — a `package` call must read and
    // write that package's state, not the server's startup affinity.
    let lf_home = Some(call.home.clone());
    let mut note: Option<String> = None;
    if req.selection.last_failed.unwrap_or(false) {
        match crate::load_last_failed(&lf_home) {
            Some(paths) if !paths.is_empty() => selection.nodes.extend(paths),
            // Over MCP stderr is invisible — carry the fallback in the result, or the caller
            // cannot tell "re-ran the red set" from "ran everything".
            _ => note = Some("last_failed: no failure state from a previous run here; ran everything".to_string()),
        }
    }

    let suites = crate::collect_suites(&call.base_dir, &call.declared, &call.proofs, true)?;
    if suites.is_empty() {
        // The same explanation the CLI gives — an agent hits this exact wall, and a bare "no
        // declaration files found" sends it hunting for a bug that is really a layout question.
        let base = "no declaration files found (looked for *.prova.lua, plus the accepted *_test.lua / *.test.lua)"
            .to_string();
        return Err(match crate::stray_proof_hint(&call.base_dir, &call.proofs) {
            Some(hint) => format!("{base}\n{hint}"),
            None => base,
        });
    }

    let jobs = req.jobs.map(|n| (n as usize).max(1)).unwrap_or(call.jobs);
    let requires = match req.requires.as_deref() {
        Some(v) => prova_core::RequiresMode::parse(v).map_err(|e| format!("requires: {e}"))?,
        None => prova_core::RequiresMode::Skip,
    };
    let mut config =
        crate::engine_config(jobs, &call.dependencies, Some(&call.home), prova_core::progress::null(), &env.clock)
            .with_capabilities(call.capabilities.clone())
            .with_promises_only(req.selection.promises.unwrap_or(false))
            .with_falsify(req.selection.falsify.unwrap_or(false))
            // Thrown switches: the resolution's ([run] ∪ profile) ∪ the call's own — same union the
            // CLI's `-s` performs (docs/design/manifest.md#switches-not-env-capabilities).
            .with_switches(call.switches.iter().cloned().chain(req.selection.switches.clone().unwrap_or_default()))
            .with_due(req.due.unwrap_or(false))
            .with_requires(requires);
    config.selection = selection;

    let mut reporter = FailureCollector::default();
    let summary = run_suites(&suites, &mut reporter, &config).map_err(|e| e.to_string())?;

    // The CLI's empty-selection contract, mirrored: a selection that matched NOTHING is an error,
    // not a green run — it usually means a typo, and a typo must not read as success. Open
    // promises count as matched, exactly as on the CLI.
    let ran = summary.passed + summary.failed + summary.skipped + summary.promised;
    if ran == 0 && !config.selection.is_empty() {
        return Err(format!(
            "selection matched no tests ({} deselected) — usually a typo; loosen the selection \
             or check `list`",
            summary.deselected
        ));
    }

    // Keep the `--last-failed` state in step with CLI runs — the two transports share one loop.
    let failed_paths: Vec<String> = reporter.failures.iter().map(|f| f.path.clone()).collect();
    crate::store_last_failed(&lf_home, &failed_paths);

    let failures: Vec<serde_json::Value> = reporter.failures.iter().map(failure_json).collect();
    let mut result = json!({
        "passed": summary.passed,
        "failed": summary.failed,
        "skipped": summary.skipped,
        "promised": summary.promised,
        "deselected": summary.deselected,
        "reused": summary.reused,
        "duration_ms": summary.duration.as_millis() as u64,
        "failures": failures,
    });
    // The seen account, as the CLI keeps it: a note, never a verdict, so it marks nothing an error.
    let seen = crate::seen::settle(lf_home.as_ref(), &reporter.seen, &crate::journal::new_run_id(), &env.clock);
    if !seen.never_seen_red.is_empty() {
        result["never_seen_red"] = json!(seen.never_seen_red);
    }
    if let Some(n) = seen.adopted_fresh {
        result["seen_adopted"] = json!(n);
    }
    if let Some(n) = note {
        result["note"] = json!(n);
    }
    // As the CLI's exit has it: a test never seen red fails an otherwise green run, unless asked to warn.
    let warn = match req.never_seen_red.as_deref() {
        None | Some("fail") => false,
        Some("warn") => true,
        Some(other) => return Err(format!("never_seen_red: unknown {other:?} (expected \"fail\" or \"warn\")")),
    };
    let falsify = req.selection.falsify.unwrap_or(false);
    let fails = crate::seen::judge(&seen.never_seen_red, falsify, summary.failed == 0, warn) == Some(true);
    if falsify {
        // A falsify call judges mutants: its passes are no test's own, so it names none.
        result.as_object_mut().map(|o| o.remove("never_seen_red"));
    }
    if fails {
        result["never_seen_red_fails"] = json!(
            "each test in never_seen_red was never seen red, so never shown to catch a broken system: give it a \
             `falsified_by` and run with falsify = true, or pass never_seen_red = \"warn\" (learn { topic = \"effect\" })"
        );
    }
    Ok((result, summary.failed > 0 || fails))
}

/// `attest` — reconcile one obligation against the last run's record.
///
/// Marked `isError` whenever the obligation is not attested. An agent skimming tool results reads
/// the error marker long before it reads a field, and "not attested" is exactly the outcome that
/// must not be skimmed past — that is the whole failure mode this atom exists for.
pub(super) fn attest_blocking(env: &McpEnv, req: AttestRequest) -> Result<(serde_json::Value, bool), String> {
    let call = env.resolve_call(None, req.package.as_deref())?;
    let manifest = std::fs::read_to_string(&call.home.manifest)
        .map_err(|e| e.to_string())
        .and_then(|text| crate::manifest::Manifest::parse(&text))?;

    // A bare id resolves when exactly one claim carries it — the same rule as the CLI, so the
    // two surfaces cannot disagree about what an address means. Zero matches falls through
    // untouched (a ticket address has no `#` and no anchor, and must keep working).
    let address = if !req.address.contains('#') {
        let scanned = crate::spec_sources::scan(&call.home, &manifest, &call.dependencies)?;
        let matches = crate::claims::matching_id(&scanned, &req.address);
        match matches.len() {
            1 => matches[0].address.clone(),
            0 => req.address.clone(),
            _ => {
                return Ok((
                    json!({
                        "address": req.address,
                        "attested": false,
                        "verdict": "ambiguous",
                        "candidates": matches.iter().map(|m| m.address.clone()).collect::<Vec<_>>(),
                    }),
                    true,
                ));
            }
        }
    } else {
        req.address.clone()
    };

    let Some(recorded) = crate::record::load(&call.home) else {
        return Ok((
            json!({
                "address": address,
                "attested": false,
                "verdict": "no_evidence",
                "reason": "no run has been recorded for this package — run the suite first",
            }),
            true,
        ));
    };

    let proofs = crate::collect_obligations(&call.home, &manifest, &call.dependencies, &env.clock)?;
    let bindings: Vec<String> = proofs
        .iter()
        .filter(|p| p.covers.iter().any(|c| crate::claims::split_pin(c).0 == address))
        .map(|p| p.path.clone())
        .collect();

    let verdict = crate::record::attest(&recorded, &bindings);
    let attested = verdict.is_attested();
    let body = match &verdict {
        crate::record::Attested::Yes { path } => json!({
            "address": address, "attested": true, "verdict": "attested", "proof": path,
        }),
        crate::record::Attested::Red { path, outcome } => json!({
            "address": address, "attested": false, "verdict": "red", "proof": path,
            "reason": match outcome {
                crate::record::Executed::Failed => "the covering proof ran and failed",
                crate::record::Executed::Promised => "the covering proof is an open promise, red by definition",
                crate::record::Executed::Flaky => "the covering proof is FLAKY: it failed and passed on the same tree, which is a defect, not evidence",
                crate::record::Executed::Passed | crate::record::Executed::Reused => "unreachable",
            },
        }),
        crate::record::Attested::NoEvidence { path, why } => json!({
            "address": address, "attested": false, "verdict": "no_evidence", "proof": path,
            "reason": why,
        }),
        crate::record::Attested::Unbound => json!({
            "address": address, "attested": false, "verdict": "unbound",
            "reason": "no proof declares `covers` for this address",
        }),
    };
    Ok((body, !attested))
}

/// Resolve a call's package and compute its evidence account — the shared front half of the
/// `evidence` and `owed` tools, through the same computation as the CLI verbs.
fn account_blocking(env: &McpEnv, package: Option<&str>) -> Result<prova_core::ledger::Account, String> {
    let call = env.resolve_call(None, package)?;
    let manifest = std::fs::read_to_string(&call.home.manifest)
        .map_err(|e| e.to_string())
        .and_then(|text| crate::manifest::Manifest::parse(&text))?;
    crate::evidence_account(&call.home, &manifest, &call.dependencies, &env.clock)
}

/// `evidence` — the whole account, through the same computation as the CLI verb.
pub(super) fn evidence_blocking(env: &McpEnv, req: EvidenceRequest) -> Result<(serde_json::Value, bool), String> {
    let account = account_blocking(env, req.package.as_deref())?;
    Ok((
        json!({
            "claimed": account.claimed,
            "bound": account.bound,
            "promised": account.promised,
            "attested": account.attested,
            "owed": owed_rows(&account.owed),
        }),
        false,
    ))
}

/// `owed` — the debts alone, same reconciliation, worst-first.
pub(super) fn owed_blocking(env: &McpEnv, req: OwedRequest) -> Result<(serde_json::Value, bool), String> {
    let account = account_blocking(env, req.package.as_deref())?;
    Ok((json!({ "owed": owed_rows(&account.owed) }), false))
}

/// The warm registry's lock, as a tool-call error instead of a server abort: a poisoned mutex
/// means a holder thread panicked, which is THAT call's failure to report — the server itself
/// must keep answering (docs/design/mcp-mode.md: stdin EOF is the only clean shutdown).
fn warm_lock(warm: &WarmRegistry) -> Result<std::sync::MutexGuard<'_, HashMap<String, super::WarmHandle>>, String> {
    warm.lock().map_err(|_| {
        "the warm-topology registry is poisoned (a holder thread panicked) — restart the MCP \
         server; details on its stderr"
            .to_string()
    })
}

/// One JSON shape for a debt row, shared by `evidence` and `owed` so the two cannot drift.
fn owed_rows(owed: &[crate::claims::Owed]) -> Vec<serde_json::Value> {
    owed.iter().map(|o| json!({ "status": o.status.tag(), "subject": o.subject, "detail": o.detail })).collect()
}

pub(super) fn list_blocking(env: &McpEnv, req: SelectionArgs) -> Result<(serde_json::Value, bool), String> {
    let call = env.resolve_call(req.profile.as_deref(), req.package.as_deref())?;

    let mut selection = to_selection(&req);
    if req.last_failed.unwrap_or(false) {
        if let Some(paths) = crate::load_last_failed(&Some(call.home.clone())) {
            selection.nodes.extend(paths);
        }
    }

    let suites = crate::collect_suites(&call.base_dir, &call.declared, &call.proofs, true)?;
    let mut config =
        crate::engine_config(1, &call.dependencies, Some(&call.home), prova_core::progress::null(), &env.clock)
            .with_capabilities(call.capabilities.clone())
            .with_promises_only(req.promises.unwrap_or(false));
    config.selection = selection;

    let mut nodes: Vec<serde_json::Value> = Vec::new();
    for file in suites.iter().flat_map(|s| &s.files) {
        let node_paths = discover_path_with(file, &config).map_err(|e| format!("{}: {e}", file.display()))?;
        nodes.extend(node_paths.into_iter().map(|p| json!({ "path": p })));
    }
    Ok((json!({ "nodes": nodes }), false))
}

pub(super) fn eval_blocking(
    env: &McpEnv,
    code: String,
    package: Option<String>,
    topology: Option<String>,
) -> Result<(serde_json::Value, bool), String> {
    if code.trim().is_empty() {
        return Err("eval: the snippet is empty".into());
    }
    // `eval` deliberately works with NO manifest (the built-ins alone are useful), so it cannot go
    // through `resolve_call`, which requires one. A `package` still targets another suite: resolve
    // its home + plugins so `require(...)` and `prova.root` mean what they mean *there*.
    let (home, plugins) = match package.as_deref() {
        None => {
            let startup = env.snapshot()?;
            (startup.home.clone(), startup.dependencies.clone())
        }
        Some(p) => {
            let call = env.resolve_call(None, Some(p))?;
            (Some(call.home), call.dependencies)
        }
    };
    let mut config = crate::engine_config(1, &plugins, home.as_ref(), prova_core::progress::null(), &env.clock);
    if let Some(name) = &topology {
        // Not held warm by this server: a `prova start`ed holder in the package, or the warm contract's
        // refusal (never a cold provision).
        let (value, _) = crate::cmd_eval::held_value(home.as_ref(), name)
            .map_err(|why| format!("{why}; or call up {{ name = {name:?} }} to hold it in this server"))?;
        config = config.with_attached_topology(name.clone(), value);
    }
    eval_snippet(&code, &config).map(|value| (value, false)).map_err(|e| e.to_string())
}

/// Whether this server holds `topology` warm.
pub(super) fn warm_holds(warm: &WarmRegistry, topology: &str) -> bool {
    warm_lock(warm).is_ok_and(|w| w.get(topology).is_some())
}

// ---------------------------------------------------------------------------------------------
// Warm tool bodies (each runs under `blocking`, talking to a holder thread where needed)
// ---------------------------------------------------------------------------------------------

/// Refuse a warm `up` when a DETACHED holder already has the name
/// (docs/design/agent-ergonomics.md#mcp-up-does-not-see-a-detached-hold). Same rule as the CLI
/// guard, and split out so `up_blocking` stays inside the function-length ratchet.
fn guard_detached_holder(home: &crate::home::Home, name: &str) -> Result<(), String> {
    let existing = match crate::runstate::read(home, name) {
        crate::runstate::Held::Record(rec) => Some(*rec),
        // Fail closed, exactly as the CLI guard does: a record we cannot parse cannot be
        // liveness-checked, so provisioning over it is a guess with a cluster on the line
        // (docs/design/agent-ergonomics.md#unparseable-runstate-record-reads-as-no-hold).
        crate::runstate::Held::Unreadable(why) => {
            return Err(format!(
                "up {name:?}: a run-state record exists for this name but cannot be read, so \
                 whether a holder already has it is unknown. Inspect or remove {}, then retry.\n{why}",
                crate::runstate::path(home, name).display()
            ));
        }
        crate::runstate::Held::Absent => None,
    };
    let Some(rec) = existing else { return Ok(()) };
    if crate::runstate::is_alive(rec.pid) {
        return Err(format!(
            "up {name:?}: already up — a detached holder (pid {}) has it in {}. This server did \
             not provision it, so it is not this server's to reap: tear it down with `prova \
             down {name}` in that package, or run against the live instance with `prova \
             --topology {name}` (a warm `up` cannot adopt a hold it did not create).",
            rec.pid,
            home.dir.display()
        ));
    }
    // The one thing this verb writes to run-state, and it is a reap rather than a claim: the
    // record is a dead holder's litter, and leaving it would keep refusing forever. A warm hold
    // still mints no record of its own (docs/design/mcp-mode.md#held-visible-via-status-not-ps).
    crate::runstate::remove(home, name);
    Ok(())
}

pub(super) fn up_blocking(
    env: &McpEnv,
    warm: &WarmRegistry,
    req: UpRequest,
) -> Result<(serde_json::Value, bool), String> {
    let name = req.name;
    if warm_lock(warm)?.contains_key(&name) {
        return Err(format!(
            "topology {name:?} is already up — `down` it first (a held environment accumulates \
             state; down + up is the reset)"
        ));
    }

    let call = env.resolve_call(req.profile.as_deref(), req.package.as_deref())?;

    // The registration door, and no other (the same rule as CLI `up` — `build_topology_run` in
    // main.rs): the inhabited verbs stand up `[topologies]` registrations ONLY, never a topology
    // scanned out of test files. A test-local declaration is a fixture, not an environment.
    if call.topologies.is_empty() {
        return Err(format!(
            "up {name:?}: no topologies registered — add it to [topologies] in prova.toml, e.g.\n  \
             [topologies]\n  {name} = {{ package = \"<package>\", topology = \"<advertised>\" }}"
        ));
    }
    if !call.topologies.contains_key(&name) {
        let known: Vec<&str> = call.topologies.keys().map(String::as_str).collect();
        return Err(format!("up {name:?}: not in [topologies] (registered: {})", known.join(", ")));
    }

    // The OTHER holder's guard, which this verb used to lack: the warm check above only sees this
    // server's registry, so a name a terminal `prova up` / `prova start` already holds went
    // straight through and provisioned a second instance of the same topology — silently, since
    // neither holder could see the other
    // (docs/design/agent-ergonomics.md#mcp-up-does-not-see-a-detached-hold). Same rule as CLI `up`
    // (`cmd_topo.rs`): a LIVE record refuses, a stale one is litter and gets cleared.
    //
    // Deliberately before the `requires` gate below: if it is already up, whether THIS host could
    // have stood it up is moot — the holder that did had what it needed.
    guard_detached_holder(&call.home, &name)?;

    let mut config =
        crate::engine_config(1, &call.dependencies, Some(&call.home), prova_core::progress::null(), &env.clock)
            .with_capabilities(call.capabilities.clone())
            .with_ports(if req.fixed.unwrap_or(false) { PortMode::Fixed } else { PortMode::Auto });
    let mut requested_requires: Vec<String> = Vec::new();
    for (alias, decl) in &call.topologies {
        let resolved =
            packages::resolve_topology(alias, decl, &call.dependencies).map_err(|e| format!("up {name:?}: {e}"))?;
        let options = crate::topology_options_to_lua(&decl.options);
        config = config.with_topology_registration(alias, &decl.package, resolved.factory, options);
        if alias == &name {
            requested_requires = resolved.requires;
        }
    }
    // The universal `requires` gate: every registration carries its advertisement's environment
    // requirements, checked before anything is provisioned.
    for req_expr in &requested_requires {
        match call.capabilities.expr_status(req_expr) {
            Ok(None) => {}
            Ok(Some(reason)) => {
                return Err(format!("up {name:?}: cannot stand up: it requires {reason}"));
            }
            Err(e) => {
                return Err(format!("up {name:?}: invalid requires {req_expr:?}: {e}"));
            }
        }
    }

    // Warm runs re-read the package's test files; provisioning itself loads none.
    let files = package_test_files(&call)?;

    // Spawn the holder thread; it owns the Lua state for this topology's whole held life.
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let thread_name = name.clone();
    let join = std::thread::Builder::new()
        .name(format!("prova-warm-{name}"))
        .spawn(move || warm_holder(files, thread_name, config, ready_tx, cmd_rx))
        .map_err(|e| format!("cannot spawn the holder thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok(endpoints)) => {
            let resources = endpoints_json(&endpoints);
            warm_lock(warm)?.insert(name.clone(), WarmHandle { endpoints, tx: cmd_tx, join, home: call.home.clone() });
            Ok((json!({ "name": name, "resources": resources }), false))
        }
        Ok(Err(message)) => {
            let _ = join.join(); // the holder already tore down its partial resources
            Err(format!("up {name:?}: {message}"))
        }
        Err(_) => {
            let _ = join.join();
            Err(format!("up {name:?}: the holder thread exited unexpectedly"))
        }
    }
}

pub(super) fn down_blocking(warm: &WarmRegistry, name: &str) -> Result<(serde_json::Value, bool), String> {
    let handle =
        warm_lock(warm)?.remove(name).ok_or_else(|| format!("topology {name:?} is not held (see `status`)"))?;

    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    let sent = handle.tx.send(WarmCmd::Down { reply: reply_tx }).is_ok();
    // Wait for the teardown to actually complete before reporting it down. A dead holder (send or
    // recv failing) still gets joined so nothing leaks, but is reported.
    let confirmed = sent && reply_rx.recv().is_ok();
    let _ = handle.join.join();
    if !confirmed {
        return Err(format!("down {name:?}: the holder thread had already exited; teardown state is unknown"));
    }
    Ok((json!({ "name": name, "down": true }), false))
}

/// `status` — every held topology this call can see, from BOTH holders, plus the packages it
/// actually read, so an empty `held` can never be mistaken for "nothing is up"
/// (docs/design/agent-ergonomics.md#mcp-status-cannot-be-aimed-at-a-package).
///
/// The two holders differ in where their held-ness LIVES, and that is the whole reason `package`
/// exists here:
///
///   * **warm** — this server's own `up`. In memory only; it writes no `running/` record
///     (docs/design/mcp-mode.md#held-visible-via-status-not-ps). Always listed, each naming the
///     package its `up` resolved against: `down { name }` is package-blind, so hiding a warm hold
///     behind a package filter would recreate the wrong answer in mirror image.
///   * **detached** — a terminal `prova up` or a `prova start`. Held-ness is a
///     `<home>/.prova/var/running/<name>.json` record under the PACKAGE it belongs to (see
///     `runstate`), readable by any process on the machine but findable only once a package is
///     named. Hence: the package this call aims at, plus every package this server already holds
///     something for.
///
/// A read, and only a read: a record whose holder is gone is skipped, not deleted. `prova ps` and
/// `prova down` are the reapers.
pub(super) fn status_blocking(
    env: &McpEnv,
    warm: &WarmRegistry,
    req: StatusRequest,
) -> Result<(serde_json::Value, bool), String> {
    let mut held: Vec<serde_json::Value> = Vec::new();
    // The packages whose on-disk records get read, in the order they are reported. `aimed` heads
    // the list so the answer leads with the package the caller asked about.
    let mut consult: Vec<Home> = Vec::new();
    // Two spellings of one package (the aimed path, a warm hold's home) must read its records
    // once, so dedup on the CANONICAL path rather than on how it was written.
    fn push_consult(home: Home, consult: &mut Vec<Home>) {
        let canonical = |h: &Home| h.dir.canonicalize().unwrap_or_else(|_| h.dir.clone());
        let key = canonical(&home);
        if !consult.iter().any(|h| canonical(h) == key) {
            consult.push(home);
        }
    }

    // An explicitly named package that resolves to nothing is an error, exactly as it is for every
    // sibling verb — an aim that missed must never answer as if it had landed.
    match env.locate(req.package.as_deref())? {
        Some(home) => push_consult(home, &mut consult),
        None => {
            if let Some(p) = &req.package {
                return Err(format!("no prova.toml found in {p:?} or any parent"));
            }
        }
    }

    {
        // Recover a poisoned registry: status is a read, and the names are plain data.
        let registry = warm.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut names: Vec<&String> = registry.keys().collect();
        names.sort();
        for name in names {
            let handle = &registry[name];
            held.push(json!({
                "name": name,
                "holder": "server",
                "package": handle.home.dir.display().to_string(),
                "resources": endpoints_json(&handle.endpoints),
            }));
            push_consult(handle.home.clone(), &mut consult);
        }
    }

    let now = crate::runstate::now_secs();
    for home in &consult {
        for rec in crate::runstate::records(home) {
            if !crate::runstate::is_alive(rec.pid) {
                continue;
            }
            let resources: Vec<serde_json::Value> =
                rec.endpoints.iter().map(|e| json!({ "name": e.name, "url": e.url })).collect();
            // `status` distinguishes a topology that is UP from one still coming up. An agent
            // reading this list decides whether to run against it, and "starting" with an empty
            // `resources` is a different answer from "ready" with an empty one.
            held.push(json!({
                "name": rec.name,
                "holder": "detached",
                "status": rec.status.label(),
                "package": home.dir.display().to_string(),
                "pid": rec.pid,
                "uptime_s": now.saturating_sub(rec.started_at),
                "resources": resources,
            }));
        }
    }
    // Stable by name, so a warm hold and a same-named detached one in another package read
    // together — and the warm one, listed first above, stays first.
    held.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));

    let packages: Vec<String> = consult.iter().map(|h| h.dir.display().to_string()).collect();
    let mut result = json!({ "held": held, "packages": packages });
    if consult.is_empty() {
        result["note"] = json!(
            "no package was consulted: this server started outside a package and none was named, \
             so `held` is this server's warm holds only. A detached `prova up`/`prova start` \
             records its hold under the PACKAGE it belongs to — pass `package` (a directory or \
             manifest path) to read one."
        );
    }
    Ok((result, false))
}

/// A warm run: resolve the holder for `topology` (an un-held name is an explicit error — warm runs
/// NEVER provision implicitly) and execute the run on its thread, where the Lua lives.
pub(super) fn warm_run_blocking(
    _env: &McpEnv,
    warm: &WarmRegistry,
    topology: &str,
    req: RunRequest,
) -> Result<(serde_json::Value, bool), String> {
    let (tx, home) =
        warm_lock(warm)?.get(topology).map(|h| (h.tx.clone(), h.home.clone())).ok_or_else(|| not_held(topology))?;

    // The warm holder's engine config is fixed at `up`; per-run spec modes would silently not
    // apply. The burndown loop is a cold loop anyway (implement → recompile → re-run).
    if req.selection.promises.unwrap_or(false) || req.due.unwrap_or(false) {
        return Err("promises/due are not supported on warm runs — omit `topology` to run the \
             spec burndown cold"
            .to_string());
    }

    // The SUBJECT still provisions (the topology never does): the holder's `prova.bin` names the
    // same path, so a rebuild here is what its next spawn runs.
    let _tree = crate::plant::hold_for_run(&home.dir)?;
    provision_for_run(&home)?;

    let mut selection = to_selection(&req.selection);
    // `last_failed` state lives in the held topology's home — the package its `up` resolved —
    // so warm and cold runs on that package share one red set.
    let lf_home = Some(home);
    let mut note: Option<String> = None;
    if req.selection.last_failed.unwrap_or(false) {
        match crate::load_last_failed(&lf_home) {
            Some(paths) if !paths.is_empty() => selection.nodes.extend(paths),
            _ => note = Some("last_failed: no failure state from a previous run here; ran everything".to_string()),
        }
    }

    let had_selection = !selection.is_empty();
    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    tx.send(WarmCmd::Run { selection, reply: reply_tx }).map_err(|_| not_held(topology))?;
    let outcome = reply_rx.recv().map_err(|_| not_held(topology))??;

    // The CLI's empty-selection contract, mirrored (see `run_blocking`). No spec term here: warm
    // runs refuse promises/due outright, so a promised count cannot arise.
    if outcome.passed + outcome.failed + outcome.skipped == 0 && had_selection {
        return Err(format!(
            "selection matched no tests ({} deselected) — usually a typo; loosen the selection \
             or check `list`",
            outcome.deselected
        ));
    }

    // Keep the `--last-failed` state in step with cold runs — every transport shares one loop.
    let failed_paths: Vec<String> = outcome.failures.iter().map(|f| f.path.clone()).collect();
    crate::store_last_failed(&lf_home, &failed_paths);

    let failures: Vec<serde_json::Value> = outcome.failures.iter().map(failure_json).collect();
    let mut result = json!({
        "passed": outcome.passed,
        "failed": outcome.failed,
        "skipped": outcome.skipped,
        "deselected": outcome.deselected,
        "duration_ms": outcome.duration_ms,
        "failures": failures,
        "topology": topology,
    });
    if let Some(n) = note {
        result["note"] = json!(n);
    }
    Ok((result, outcome.failed > 0))
}

pub(super) fn warm_eval_blocking(
    warm: &WarmRegistry,
    topology: &str,
    code: String,
) -> Result<(serde_json::Value, bool), String> {
    if code.trim().is_empty() {
        return Err("eval: the snippet is empty".into());
    }
    let (tx, home) =
        warm_lock(warm)?.get(topology).map(|h| (h.tx.clone(), h.home.clone())).ok_or_else(|| not_held(topology))?;
    // A snippet reads the held topology's package as a run does, so a live plant there refuses it by name.
    let _tree = crate::plant::hold_for_run(&home.dir)?;

    let (reply_tx, reply_rx) = std::sync::mpsc::channel();
    tx.send(WarmCmd::Eval { code, reply: reply_tx }).map_err(|_| not_held(topology))?;
    let value = reply_rx.recv().map_err(|_| not_held(topology))??;
    Ok((value, false))
}

/// The explicit not-held error the warm contract demands (no silent cold provisioning).
fn not_held(topology: &str) -> String {
    format!(
        "topology {topology:?} is not held — call up {{ name = {topology:?} }} first \
         (warm run/eval never provision implicitly)"
    )
}

/// `capabilities` tool body — the capability report as JSON, the twin of `prova capabilities`.
///
/// The built-in vocabulary, PLUS whatever this package declares in `[capabilities]`, resolved
/// through the same `project_vocabulary` the CLI verb calls. Both halves matter to an agent: a
/// package may override what a built-in name means (docs/design/capabilities.md), and a host-only
/// report would then confidently answer the wrong question — `docker` met per the daemon while the
/// project's `docker` is something else entirely.
///
/// Reading one source with the CLI verb is what keeps the two from disagreeing on which capabilities
/// exist or whether each is met — leaving only rendering (JSON vs. text) to differ.
pub(super) fn capabilities_blocking(env: &McpEnv) -> Result<(serde_json::Value, bool), String> {
    // A package is optional here: without one this is the host report, exactly as before.
    let (caps, origins) = match env.locate(None) {
        Ok(Some(home)) => match std::fs::read_to_string(&home.manifest)
            .map_err(|e| e.to_string())
            .and_then(|t| crate::manifest::Manifest::parse(&t))
        {
            Ok(m) => crate::capabilities::project_vocabulary(&home, &m, &env.clock),
            Err(_) => (prova_core::Capabilities::default(), Vec::new()),
        },
        _ => (prova_core::Capabilities::default(), Vec::new()),
    };
    let declared: std::collections::BTreeMap<String, String> = origins.into_iter().collect();
    // Declared names first, then the built-ins that are not already covered by one — so an
    // overridden name appears once, carrying the fact that it was overridden.
    let names: Vec<String> = caps
        .declared_names()
        .into_iter()
        .map(|(name, _)| name)
        .chain(prova_core::builtin_capability_names().iter().map(|n| n.to_string()))
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    let rows: Vec<serde_json::Value> = names
        .into_iter()
        .filter(|name| seen.insert(name.clone()))
        .map(|name| {
            let mut row = match caps.expr_status(&name) {
                Ok(None) => json!({ "name": name, "met": true }),
                Ok(Some(reason)) => json!({ "name": name, "met": false, "reason": reason }),
                Err(e) => json!({ "name": name, "met": false, "reason": e }),
            };
            if let (Some(obj), Some(origin)) = (row.as_object_mut(), declared.get(&name)) {
                obj.insert("declared".to_string(), json!(origin));
            }
            row
        })
        .collect();
    Ok((json!({ "capabilities": rows }), false))
}

/// `specs` tool body — the specs lane (claims + backlog items) as JSON, the twin of `prova specs`.
/// Reads the same source as the CLI verb (`spec_sources::scan`: local and package sources), so the two
/// cannot disagree on what is anchored. `state` narrows to one side of the duality.
pub(super) fn specs_blocking(env: &McpEnv, req: SpecsRequest) -> Result<(serde_json::Value, bool), String> {
    let call = env.resolve_call(None, req.package.as_deref())?;
    let manifest = std::fs::read_to_string(&call.home.manifest)
        .map_err(|e| e.to_string())
        .and_then(|t| crate::manifest::Manifest::parse(&t))?;
    // The state vocabulary derives from the lane registry — the tool twin of the CLI flags,
    // so the two surfaces cannot drift (alignment invariant 4).
    let lane = prova_core::lanes::SPECS;
    let want = match req.state.as_deref() {
        None => None,
        Some(value) => Some(match lane.parse_state(value)? {
            s if s == lane.active => crate::claims::Kind::Claim,
            _ => crate::claims::Kind::Backlog,
        }),
    };
    // The one reader the CLI's `prova specs` uses: package sources' claims too (H m/82058).
    let scanned = crate::spec_sources::scan(&call.home, &manifest, &call.dependencies)?;
    let rows: Vec<serde_json::Value> = scanned
        .iter()
        .filter(|c| match want {
            Some(k) => c.kind == k,
            None => true,
        })
        .map(|c| {
            let state = match c.kind {
                crate::claims::Kind::Claim => "claim",
                crate::claims::Kind::Backlog => "backlog",
            };
            let mut v = json!({
                "state": state,
                "address": c.address,
                "file": c.file.display().to_string(),
                "line": c.line,
            });
            if let Some(d) = c.recorded() {
                v["recorded"] = json!(d);
            }
            if let Some(d) = c.due() {
                v["due"] = json!(d);
            }
            if !c.props.is_empty() {
                v["props"] = json!(c.props);
            }
            v
        })
        .collect();
    Ok((json!({ "specs": rows }), false))
}

/// `capture` tool body — the specs lane's capture write, performed as the taught procedure
/// (docs/design/mcp-mode.md#backlog-capture-is-a-taught-procedure). The guardrails and the
/// rescan-verified write live in `cmd_specs::capture_anchor`, shared verbatim with the CLI's
/// `prova specs capture` — one verified write, two spellings
/// (docs/design/mcp-mode.md#cli-mcp-verb-parity).
pub(super) fn capture_blocking(env: &McpEnv, req: CaptureRequest) -> Result<(serde_json::Value, bool), String> {
    let call = env.resolve_call(None, req.package.as_deref())?;
    let manifest = std::fs::read_to_string(&call.home.manifest)
        .map_err(|e| e.to_string())
        .and_then(|t| crate::manifest::Manifest::parse(&t))?;
    let landed =
        crate::cmd_specs::capture_anchor(&call.home.dir, &manifest, &req.state, &req.id, &req.prose, &req.file)?;
    Ok((
        json!({ "captured": {
            "state": landed.kind.keyword(),
            "address": landed.address,
            "file": landed.file.display().to_string(),
            "line": landed.line,
        }}),
        false,
    ))
}

/// `reminders` tool body — the attention account as JSON, the twin of `prova reminders`: every
/// declared `prova.remind` with the state the last run recorded overlaid (due / watching /
/// unevaluated / pending). Same declared+recorded overlay the CLI's `list_reminders` renders.
/// `isError` when any is DUE — mirroring the CLI verb's non-zero exit on a due reminder.
pub(super) fn reminders_blocking(env: &McpEnv, req: RemindersRequest) -> Result<(serde_json::Value, bool), String> {
    // The lane's state filter (docs/design/reminders.md#reminders-state-filters), derived from
    // the lane registry like every surface: due/watching are the lane states; pending/unevaluated
    // are evaluation outcomes, visible only in the full report.
    let lane = prova_core::lanes::REMINDERS;
    let state = match req.state.as_deref() {
        None => None,
        Some(value) => Some(lane.parse_state(value)?.to_string()),
    };
    let call = env.resolve_call(None, req.package.as_deref())?;
    let suites = crate::collect_suites(&call.base_dir, &call.declared, &call.proofs, true)?;
    let mut config =
        crate::engine_config(1, &call.dependencies, Some(&call.home), prova_core::progress::null(), &env.clock)
            .with_capabilities(call.capabilities.clone());
    // The same selection axes the CLI verb takes, filtered where the CLI filters (in
    // collect_reminders), so the two surfaces cannot drift on what a narrowed lane shows.
    config.selection = prova_core::Selection {
        keywords: req.keywords.unwrap_or_default(),
        keyword_excludes: req.keyword_excludes.unwrap_or_default(),
        tags: req.tags.unwrap_or_default(),
        tag_excludes: req.tag_excludes.unwrap_or_default(),
        nodes: req.nodes.unwrap_or_default(),
        // Reminders cover nothing, so a non-empty covering narrows this lane to nothing — the
        // same answer the CLI gives; the axis is spoken so the grammar cannot fork.
        covering: req.covering.unwrap_or_default(),
        lane_tags: Vec::new(),
        lane_tag_excludes: Vec::new(),
    };
    let declared = prova_core::collect_reminders(&suites, &config);
    let recorded = crate::record::load(&call.home).map(|r| r.reminders).unwrap_or_default();
    let states: std::collections::BTreeMap<&str, &crate::record::ReminderEntry> =
        recorded.iter().map(|e| (e.name.as_str(), e)).collect();
    let mut any_due = false;
    let rows: Vec<serde_json::Value> = declared
        .iter()
        .filter_map(|d| {
            let row = match states.get(d.name.as_str()) {
                Some(e) if e.state == "due" => {
                    json!({ "name": d.name, "state": "due", "message": d.message, "why": e.why })
                }
                Some(e) if e.state == "unevaluated" => {
                    json!({ "name": d.name, "state": "unevaluated", "message": d.message, "why": e.why })
                }
                Some(_) => json!({ "name": d.name, "state": "watching", "message": d.message }),
                None => json!({ "name": d.name, "state": "pending", "message": d.message }),
            };
            // The narrowed report answers only for what it lists: rows outside the asked state
            // drop, and `any_due` below counts LISTED rows, so `state: "watching"` is never an
            // error even while something else is due.
            if state.as_deref().is_some_and(|w| w != row["state"]) {
                return None;
            }
            if row["state"] == "due" {
                any_due = true;
            }
            Some(row)
        })
        .collect();
    Ok((json!({ "reminders": rows }), any_due))
}

/// `switches` tool body — the opt-in classes as JSON, the twin of `prova switches`: the census
/// from collection (shared `collect_switch_census`), the thrown-by column from the manifest
/// (docs/design/manifest.md#switches-are-discoverable).
pub(super) fn switches_blocking(env: &McpEnv, req: SwitchesRequest) -> Result<(serde_json::Value, bool), String> {
    let call = env.resolve_call(None, req.package.as_deref())?;
    let suites = crate::collect_suites(&call.base_dir, &call.declared, &call.proofs, true)?;
    let config =
        crate::engine_config(1, &call.dependencies, Some(&call.home), prova_core::progress::null(), &env.clock)
            .with_capabilities(call.capabilities.clone());
    let census = prova_core::collect_switch_census(&suites, &config);
    let mut throwers: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    if let Ok(text) = std::fs::read_to_string(&call.home.manifest) {
        if let Ok(m) = crate::manifest::Manifest::parse(&text) {
            for s in &m.run.switches {
                throwers.entry(s.clone()).or_default().push("[run]".to_string());
            }
            for (name, profile) in &m.profiles {
                for s in &profile.switches {
                    throwers.entry(s.clone()).or_default().push(format!("profile:{name}"));
                }
            }
        }
    }
    let rows: Vec<serde_json::Value> = census
        .iter()
        .map(|(class, gated)| {
            json!({
                "class": class,
                "gated": gated,
                "thrown_by": throwers.get(class).cloned().unwrap_or_default(),
            })
        })
        .collect();
    Ok((json!({ "switches": rows }), false))
}

/// `packages` tool body — registry search as JSON, the twin of `prova packages <query>`. Shares
/// `registry::search_entries` (hence load_all + matches) with the CLI verb, so both surfaces return
/// the same hits. `query` is an optional substring over name + description + keywords; omit to list
/// every entry. `add`/`info` stay CLI-side — they write the manifest.
pub(super) fn packages_blocking(env: &McpEnv, req: PackagesRequest) -> Result<(serde_json::Value, bool), String> {
    let (entries, _warnings) = crate::registry::search_entries(&env.layout, req.query.as_deref())?;
    let rows: Vec<serde_json::Value> = entries
        .iter()
        .map(|e| {
            json!({
                "name": e.name,
                "registry": e.registry,
                "repo": e.repo,
                "description": e.description,
                "keywords": e.keywords,
                "latest": e.latest,
                "namespaces": e.namespaces,
                "topologies": e.topologies,
                "shapes": e.shapes,
                "requires": e.requires,
            })
        })
        .collect();
    Ok((json!({ "packages": rows }), false))
}
