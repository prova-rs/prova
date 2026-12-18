//! Reminders, `prova attest`, and the evidence account.

use super::*;

pub(crate) fn reminders_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    for arg in &args {
        if arg == "-h" || arg == "--help" {
            prova_core::outln!(
                "usage: prova reminders [--due | --watching] [-k PATTERN] [--tags TAGS] [--node NAME]\n\
                 \x20      prova reminders burndown       drive DUE reminders to green (a run with --heed)\n\n\
                 Lists every declared `prova.remind`, with the state the last run recorded overlaid:\n\
                 DUE (attention owed — with the condition's why and the instruction), WATCHING\n\
                 (armed, the world holds still), UNEVALUATED (could not run, with the reason), or\n\
                 — (declared, no run has evaluated it yet).\n\n\
                 `--due` / `--watching` narrow to one state; the narrowed report answers only for\n\
                 what it lists, so `--watching` exits 0 even while something else is due. Selectors\n\
                 narrow like every lane: `-k` over name and declaring file, `--node` the exact name,\n\
                 `--tags` the reminder's tags, `!` excludes — composing with the state filters.\n\n\
                 Collects the suite but executes nothing — so it works BEFORE any run (listing what\n\
                 is declared) and shows live states AFTER one. Exits non-zero when a DUE is listed."
            );
            return ExitCode::SUCCESS;
        }
    }
    // Driver: `prova reminders burndown` drives DUE reminders to green — a run with `--heed`, so due
    // reminders fail loud (a run is the only thing that freshly evaluates conditions). Consistent
    // with `prova tests burndown`: a red→green worklist that delegates to the run engine.
    if let Some((first, rest)) = args.split_first() {
        if first == "burndown" {
            let mut full = vec!["--heed".to_string()];
            full.extend(rest.iter().cloned());
            return run(full, clock);
        }
    }
    // States are adjectives on the lane (docs/design/reminders.md#reminders-state-filters). The
    // spellings are rewritten to internal flags before forwarding because the run parser already
    // owns `--due` for something else entirely (promises falling due by decree).
    let lane = prova_core::lanes::REMINDERS;
    let mut state: Option<&'static str> = None;
    let mut rest: Vec<String> = Vec::new();
    for arg in args {
        match lane.fold_state_flag(&mut state, &arg) {
            Ok(true) => {}
            Ok(false) => rest.push(arg),
            Err(e) => {
                prova_core::errln!("prova: reminders: {e}");
                return crate::exit::config();
            }
        }
    }
    // Report: route through the run machinery to collect declared reminders (loading the suite, like
    // `--list`, without executing), then overlay the recorded state. One command, before and after.
    let mut full = vec!["--reminders-list".to_string()];
    if let Some(want) = state {
        full.push(format!("--reminders-{want}"));
    }
    full.extend(rest);
    run(full, clock)
}

/// Render the attention account as a listing: every declared reminder, with the last run's recorded
/// state overlaid, or `—` when no run has evaluated it yet. The same rows before and after a run —
/// a run only fills in the state. Exits non-zero only on a recorded DUE.
pub(crate) fn list_reminders(
    declared: &[prova_core::ReminderListing],
    recorded: &[record::ReminderEntry],
    state: Option<&str>,
) -> ExitCode {
    if declared.is_empty() {
        prova_core::outln!(
            "prova: no reminders declared — add `prova.remind(name, {{ when = … }}, message)` to a \
             proof (`prova learn reminders`)"
        );
        return ExitCode::SUCCESS;
    }
    let states: std::collections::BTreeMap<&str, &record::ReminderEntry> =
        recorded.iter().map(|e| (e.name.as_str(), e)).collect();

    // Worst-first: DUE, UNEVALUATED, WATCHING, then the never-run rows last.
    let rank = |d: &prova_core::ReminderListing| match states.get(d.name.as_str()).map(|e| e.state.as_str()) {
        Some("due") => 0,
        Some("unevaluated") => 1,
        Some(_) => 2,
        None => 3,
    };
    let mut order: Vec<&prova_core::ReminderListing> = declared.iter().collect();
    // `--due` / `--watching` narrow to one lane state; the narrowed report speaks only for what it
    // lists (docs/design/reminders.md#reminders-state-filters), so pending/unevaluated rows appear
    // only in the full report and the exit code follows the shown rows.
    if let Some(want) = state {
        order.retain(|d| states.get(d.name.as_str()).is_some_and(|e| e.state == want));
        if order.is_empty() {
            match want {
                "due" => prova_core::outln!("prova: nothing due — the world holds still"),
                _ => prova_core::outln!("prova: nothing watching"),
            }
            return ExitCode::SUCCESS;
        }
    }
    order.sort_by_key(|d| rank(d));

    let (mut due, mut watching, mut unevaluated, mut pending) = (0, 0, 0, 0);
    for d in order {
        match states.get(d.name.as_str()) {
            Some(e) if e.state == "due" => {
                due += 1;
                match &e.why {
                    Some(w) => prova_core::outln!("  {:<12} {} — {w}", "DUE", d.name),
                    None => prova_core::outln!("  {:<12} {}", "DUE", d.name),
                }
                prova_core::outln!("               ↳ {}", d.message);
            }
            Some(e) if e.state == "unevaluated" => {
                unevaluated += 1;
                prova_core::outln!(
                    "  {:<12} {} — {}",
                    "UNEVALUATED",
                    d.name,
                    e.why.as_deref().unwrap_or("could not evaluate")
                );
            }
            Some(_) => {
                watching += 1;
                prova_core::outln!("  {:<12} {}", "WATCHING", d.name);
            }
            None => {
                pending += 1;
                prova_core::outln!("  {:<12} {}", "—", d.name);
            }
        }
    }
    prova_core::outln!();
    match state {
        Some(want) => prova_core::outln!("  {} {want} of {} declared", due + watching, declared.len()),
        None => {
            prova_core::outln!(
                "  {} declared · {due} due, {unevaluated} unevaluated, {watching} watching",
                declared.len()
            );
            if pending > 0 {
                prova_core::outln!("  {pending} not yet evaluated — run `prova` for live status");
            }
        }
    }
    if due > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// `prova attest <address>` — did the proof covering this obligation actually execute?
///
/// The question `prova owed` cannot answer. `owed` is static: it reconciles anchors against
/// `covers` bindings and reports that an obligation *has* a proof. Whether that proof ever RAN is a
/// fact about a run, and it is the fact an agent gets wrong — a suite that exits 0 having skipped
/// the only proof for a claim reports covered, honestly, and is wrong.
///
/// Exit 1 when the obligation is not attested; exit 78 for a usage error. The distinction matters in
/// CI: a missing argument is a broken pipeline, an unattested claim is a real finding.
/// What a GATED claim does to `attest`'s exit (docs/plans/attest-gated-claims.md): it fails, by
/// default, or this one run accepts it (`--gated=warn`), saying GATED out loud either way. A per-run
/// word, never a setting: whether to accept it is the job's decision, made where the job is defined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum GatedPolicy {
    #[default]
    Fail,
    Warn,
}

impl GatedPolicy {
    pub(crate) fn parse(value: &str) -> Result<Self, String> {
        match value {
            "fail" => Ok(GatedPolicy::Fail),
            "warn" => Ok(GatedPolicy::Warn),
            other => Err(format!(
                "--gated takes fail (the default: a claim not run here fails) or warn (this run accepts it), not {other:?}"
            )),
        }
    }

    fn accepts(self) -> bool {
        self == GatedPolicy::Warn
    }
}

/// The line under a gate that GATED failed: how to accept it, once.
fn gated_hint(policy: GatedPolicy, gated: usize) {
    if gated > 0 && !policy.accepts() {
        prova_core::outln!(
            "  GATED fails by default: a run that can run it attests it, or accept it for this run with --gated=warn"
        );
    }
}

/// The tally line, and the exit: every claim attested, or accepted as gated under `--gated=warn`.
fn tally(attested: usize, gated: usize, of: usize, policy: GatedPolicy) -> ExitCode {
    if gated > 0 {
        prova_core::outln!("\n  {attested} of {of} attested, {gated} gated (not run here)");
    } else {
        prova_core::outln!("\n  {attested} of {of} attested");
    }
    gated_hint(policy, gated);
    let accepted = if policy.accepts() { gated } else { 0 };
    if attested + accepted == of {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `prova attest`'s arguments: the address, if any, every `--record` path, whether `--format json` was asked
/// for, and the GATED policy. `Err` carries the exit for `--help` (success) or a usage error (config).
struct AttestArgs {
    address: Option<String>,
    record_paths: Vec<PathBuf>,
    json: bool,
    gated: GatedPolicy,
}

fn attest_args(args: Vec<String>) -> Result<AttestArgs, ExitCode> {
    let mut address: Option<String> = None;
    let mut record_paths: Vec<PathBuf> = Vec::new();
    let mut json = false;
    let mut gated = GatedPolicy::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if let Some(asked) = crate::format_flag(&arg, &mut args, "attest") {
            json = asked?;
            continue;
        }
        let value = match arg.strip_prefix("--gated=") {
            Some(v) => Some(v.to_string()),
            None if arg == "--gated" => Some(args.next().unwrap_or_default()),
            None => None,
        };
        if let Some(value) = value {
            gated = GatedPolicy::parse(&value).map_err(|e| {
                prova_core::errln!("prova: attest: {e}");
                crate::exit::config()
            })?;
            continue;
        }
        if let Some(path) = arg.strip_prefix("--record=") {
            record_paths.push(PathBuf::from(path));
            continue;
        }
        if arg == "--record" {
            match args.next() {
                Some(path) => record_paths.push(PathBuf::from(path)),
                None => {
                    prova_core::errln!(
                        "prova: attest: --record needs a path (a record a run emitted with `--record <path>`)"
                    );
                    return Err(crate::exit::config());
                }
            }
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova attest [<doc.md#claim-id> | <claim-id>] [--record <path>]... [--format json] [--gated=fail|warn]\n\n\
                     Reports whether the proof covering an obligation actually executed in the last\n\
                     recorded run. A skipped, deselected or absent proof attests nothing.\n\n\
                     A bare claim id resolves when exactly one claim carries it; an ambiguous id\n\
                     lists the candidates. With no address at all: reconcile EVERY anchored claim\n\
                     and exit non-zero unless each one is attested — the CI gate.\n\n\
                     --record <path> (repeatable) reads the records runs emitted with `--record`, one\n\
                     per CI job, instead of the last run: a proof that ran in any of them is evidence,\n\
                     red in any wins, an infra case is neither, and every record must share one tree.\n\n\
                     --format json answers one address as {{ address, attested, verdict, proof?, reason? }},\n\
                     the MCP `attest` tool's shape, with the same exit.\n\n\
                     GATED: a claim whose only missing proofs this host held back (a `requires` it\n\
                     answered no to, a switch not thrown). It fails by default; --gated=warn accepts\n\
                     it for this run, still saying GATED. Over --record, only a proof gated in every\n\
                     record is GATED."
                );
                return Err(ExitCode::SUCCESS);
            }
            other if !other.starts_with('-') && address.is_none() => {
                address = Some(other.to_string());
            }
            other => {
                prova_core::errln!(
                    "prova: attest: unexpected argument {other:?}\nusage: prova attest [<doc.md#claim-id>]"
                );
                return Err(crate::exit::config());
            }
        }
    }
    Ok(AttestArgs { address, record_paths, json, gated })
}

pub(crate) fn attest_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let AttestArgs { address, record_paths, json, gated } = match attest_args(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    // JSON answers one claim address. The gate over every claim, a deputed case and named records
    // are console answers: said so, with where the whole account's JSON lives.
    if json
        && (address.is_none()
            || !record_paths.is_empty()
            || address.as_deref().is_some_and(|a| a.starts_with("junit:")))
    {
        prova_core::errln!(
            "prova: attest: --format json answers one claim address (`prova attest <doc.md#id> --format json`); \
             the whole account as JSON is `prova evidence --format json`"
        );
        return crate::exit::config();
    }

    let home = match resolve_home(None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    // `&[]`: the attest/evidence verbs carry no `-P` of their own; the RUN's layering is threaded
    // through `evaluate_run_reminders` instead, where the invocation actually has it.
    let (manifest, packages_resolved) = match resolve_for_obligations(&home, &[], clock) {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    // Named records: the gate's evidence is exactly what the command line names — never the last run
    // mixed in silently, never a record quietly dropped (docs/plans/attest-across-records.md).
    if !record_paths.is_empty() {
        return match load_named_records(&record_paths) {
            Ok(records) => attest_over_records(&home, &manifest, &packages_resolved, address, &records, gated, clock),
            Err(code) => code,
        };
    }

    // No address: the pipeline's question. Reconcile the whole account into one exit code.
    let Some(address) = address else {
        return attest_all(&home, &manifest, &packages_resolved, gated, clock);
    };

    if let Some(rest) = address.strip_prefix("junit:") {
        return attest_deputed(&home, &address, rest);
    }
    let address = match resolve_claim_address(&home, &manifest, &packages_resolved, address, json) {
        Ok(a) => a,
        Err(code) => return code,
    };

    // No record at all is the absence of evidence, not the absence of a problem. Treating it as
    // fine would make the atom opt-out by simply never running anything.
    let Some(recorded) = record::load(&home) else {
        if json {
            prova_core::outln!("{}", no_record_json(&address));
            return ExitCode::FAILURE;
        }
        prova_core::outln!("prova: attest {address}");
        prova_core::outln!("  ↳ no run has been recorded here — run the suite first (`prova`)");
        return ExitCode::FAILURE;
    };
    if let Err(code) = refuse_local(&recorded, &address) {
        return code;
    }

    let proofs = match collect_obligations(&home, &manifest, &packages_resolved, clock) {
        Ok(p) => p,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    };

    // A binding may carry a pin (`path#id@digest`); the pin records which prose was accepted, not
    // which proof ran, so it plays no part in matching here.
    let bindings: Vec<String> = proofs
        .iter()
        .filter(|p| p.covers.iter().any(|c| claims::split_pin(c).0 == address))
        .map(|p| p.path.clone())
        .collect();

    let verdict = record::attest(&recorded, &bindings);
    let accepted = verdict.is_attested() || (gated.accepts() && matches!(verdict, record::Attested::Gated { .. }));
    if json {
        prova_core::outln!("{}", verdict_json(&address, &verdict));
    } else {
        print_verdict(&address, &recorded, &verdict, gated);
    }
    if accepted {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// One address's verdict, said: attested (ran, or reused and on which warrant), or why not.
fn print_verdict(address: &str, recorded: &record::Record, verdict: &record::Attested, gated: GatedPolicy) {
    prova_core::outln!("prova: attest {address}");
    match verdict {
        record::Attested::Yes { path } => match recorded.reused_from.get(path) {
            // Said as what happened: the pass was carried forward, not executed in this record's
            // run — and on which warrant, since "its declared inputs" is not "the identical tree".
            Some(origin) if recorded.reused_inputs.contains_key(path) => prova_core::outln!(
                "  ↳ attested — {path} passed in run {origin}, reused because its declared inputs \
                 are unchanged"
            ),
            Some(origin) => {
                prova_core::outln!("  ↳ attested — {path} passed in run {origin}, reused over the identical tree")
            }
            None => prova_core::outln!("  ↳ attested — {path} ran and passed"),
        },
        record::Attested::Red { path, outcome } => {
            let what = match outcome {
                record::Executed::Failed => "failed",
                record::Executed::Promised => "is an open promise, red by definition",
                record::Executed::Flaky => {
                    "is FLAKY — it failed and passed on the same tree, a defect rather than evidence"
                }
                record::Executed::Passed | record::Executed::Reused => {
                    unreachable!("a passing proof attests, reused or executed")
                }
            };
            prova_core::outln!("  ↳ NOT attested — {path} {what}");
        }
        record::Attested::NoEvidence { path, why } => {
            prova_core::outln!("  ↳ NOT attested — {path} did not execute in the recorded run");
            prova_core::outln!("    ({why})");
        }
        record::Attested::Gated { path, why } => {
            prova_core::outln!("  ↳ GATED — {path} was not run here ({why})");
            if gated.accepts() {
                prova_core::outln!("    (accepted for this run by --gated=warn: it is not attested)");
            } else {
                gated_hint(gated, 1);
            }
        }
        record::Attested::Unbound => {
            prova_core::outln!("  ↳ NOT attested — no proof declares `covers = \"{address}\"`");
            prova_core::outln!("    (`prova owed` lists every obligation and its binding)");
        }
    }
}

/// One address's verdict as JSON: the shape the MCP `attest` tool returns, from the one mapping both
/// faces call, so the CLI and the tool cannot disagree about what a verdict is called.
pub(crate) fn verdict_json(address: &str, verdict: &record::Attested) -> serde_json::Value {
    use serde_json::json;
    match verdict {
        record::Attested::Yes { path } => json!({
            "address": address, "attested": true, "verdict": "attested", "proof": path,
        }),
        record::Attested::Red { path, outcome } => json!({
            "address": address, "attested": false, "verdict": "red", "proof": path,
            "reason": match outcome {
                record::Executed::Failed => "the covering proof ran and failed",
                record::Executed::Promised => "the covering proof is an open promise, red by definition",
                record::Executed::Flaky => "the covering proof is FLAKY: it failed and passed on the same tree, which is a defect, not evidence",
                record::Executed::Passed | record::Executed::Reused => "unreachable",
            },
        }),
        record::Attested::NoEvidence { path, why } => json!({
            "address": address, "attested": false, "verdict": "no_evidence", "proof": path,
            "reason": why,
        }),
        record::Attested::Gated { path, why } => json!({
            "address": address, "attested": false, "verdict": "gated", "proof": path,
            "reason": format!("not run here: {why}"),
        }),
        record::Attested::Unbound => json!({
            "address": address, "attested": false, "verdict": "unbound",
            "reason": "no proof declares `covers` for this address",
        }),
    }
}

/// No run recorded: the absence of evidence, as JSON (the MCP `attest` tool's answer too).
pub(crate) fn no_record_json(address: &str) -> serde_json::Value {
    serde_json::json!({
        "address": address,
        "attested": false,
        "verdict": "no_evidence",
        "reason": "no run has been recorded for this package — run the suite first",
    })
}

/// A deputed address (`junit:<suite>#<name>`) asks about a case another verifier produced
/// (docs/design/verifiers.md): did it execute and pass in the recorded run? Answered from the
/// record's deputed rows — same contract as every other address, red/skipped/absent attest
/// nothing.
fn attest_deputed(home: &home::Home, address: &str, rest: &str) -> ExitCode {
    let (suite, name) = match rest.split_once('#') {
        Some(pair) => pair,
        None => {
            prova_core::errln!("prova: a deputed address is junit:<suite>#<case>, got {address:?}");
            return crate::exit::config();
        }
    };
    let Some(recorded) = record::load(home) else {
        prova_core::outln!("prova: attest {address}");
        prova_core::outln!("  ↳ no run has been recorded here — run the suite first (`prova`)");
        return ExitCode::FAILURE;
    };
    if let Err(code) = refuse_local(&recorded, address) {
        return code;
    }
    prova_core::outln!("prova: attest {address}");
    let row = recorded.deputed.iter().find(|d| d.verifier == "junit" && d.suite == suite && d.name == name);
    match row {
        Some(d) if d.outcome == "passed" => {
            prova_core::outln!("  ↳ attested — the deputed case ran and passed (from {})", d.file);
            ExitCode::SUCCESS
        }
        Some(d) => {
            match &d.message {
                Some(m) => prova_core::outln!("  ↳ NOT attested — the deputed case {}: {m}", d.outcome),
                None => prova_core::outln!("  ↳ NOT attested — the deputed case {}", d.outcome),
            }
            ExitCode::FAILURE
        }
        None => {
            if recorded.deputed_narrowed {
                prova_core::outln!(
                    "  ↳ NOT attested — no ingested case matches ({} deputed rows, and the \
                     recorded run was NARROWED: the case may simply not have been conducted — \
                     run unnarrowed to attest the full account)",
                    recorded.deputed.len()
                );
            } else {
                prova_core::outln!(
                    "  ↳ NOT attested — no ingested case matches ({} deputed rows in the record)",
                    recorded.deputed.len()
                );
            }
            // A resumed run adopts nothing for a leaf it carried: the case may be in the run that did.
            for (leaf, at) in &recorded.deputed_elsewhere {
                prova_core::outln!("    ({leaf} was carried: run {} holds the {} cases it adopted)", at.run, at.cases);
            }
            ExitCode::FAILURE
        }
    }
}

/// A bare id resolves when exactly one claim carries it. The full address stays canonical —
/// an agent has it in its buffer — but ids are the memorable half, and a human should not
/// have to copy/paste a path to ask about one claim. Zero matches falls through untouched:
/// a ticket address (`covers = "PROJ-123"`) has no `#` and no anchor, and must keep working.
fn resolve_claim_address(
    home: &home::Home,
    manifest: &Manifest,
    packages_resolved: &packages::ResolvedPackages,
    address: String,
    json: bool,
) -> Result<String, ExitCode> {
    if address.contains('#') {
        return Ok(address);
    }
    // Every claim the package answers for, its package sources' too: a bare `go-vet` that only a
    // package source carries resolves to `<package>:<path>#go-vet`, on every face (H m/82058).
    let scanned = match crate::spec_sources::scan(home, manifest, packages_resolved) {
        Ok(c) => c,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return Err(e.code());
        }
    };
    let matches = claims::matching_id(&scanned, &address);
    match matches.len() {
        1 => Ok(matches[0].address.clone()),
        0 if json => {
            prova_core::outln!(
                "{}",
                serde_json::json!({
                    "address": address, "attested": false, "verdict": "unbound",
                    "reason": format!("no claim has the id `{address}` (`prova specs --claims` lists every claim)"),
                })
            );
            Err(ExitCode::FAILURE)
        }
        n if json => {
            prova_core::outln!(
                "{}",
                serde_json::json!({
                    "address": address, "attested": false, "verdict": "ambiguous",
                    "candidates": matches.iter().map(|m| m.address.clone()).collect::<Vec<_>>(),
                    "reason": format!("{n} claims carry this id: name one by its full address"),
                })
            );
            Err(crate::exit::config())
        }
        0 => {
            prova_core::outln!("prova: attest {address}");
            prova_core::outln!("  ↳ NOT attested — no claim has the id `{address}`");
            prova_core::outln!("    (`prova specs --claims` lists every claim, by address)");
            Err(ExitCode::FAILURE)
        }
        n => {
            prova_core::outln!("prova: attest {address}");
            prova_core::outln!("  ambiguous — {n} claims match:");
            for m in matches {
                prova_core::outln!("    {}", m.address);
            }
            Err(crate::exit::config())
        }
    }
}

/// Resolve a package the way a RUN resolves it, for the verbs that only read obligations
/// (`owed`, `attest`). One door, so the ledger can never disagree with the suite about what a
/// package is — the divergence that made both verbs crash on any package with local plugins.
///
/// `require_proofs = false`: these verbs read whatever proofs exist and have nothing to select, so
/// a plugins-only manifest is legitimate here where it would be a config error for a run.
pub(crate) fn resolve_for_obligations(
    home: &home::Home,
    cli_packages: &[String],
    clock: &prova_clock::Clock,
) -> Result<(Manifest, packages::ResolvedPackages), ExitCode> {
    let manifest = read_manifest(home)?;
    let layout = match XdgSystemLayout::new() {
        Ok(l) => l,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return Err(crate::exit::host());
        }
    };
    let mut run = resolve_from_manifest(home, None, None, None, None, &layout, false, false, false, &[], clock)?;
    // The obligation readers EXECUTE proof files to collect their `covers`, so they must resolve
    // the same package set the run did — `-P name=source` included
    // (docs/design/agent-ergonomics.md#reminder-reconcile-ignores-adhoc-packages). Resolving the
    // manifest's declared source instead makes one invocation give two answers: a file that
    // collected and passed against the ad-hoc package dies here on a function only that package has.
    crate::layer_cli_packages(cli_packages, &layout, &run.sources, &mut run.dependencies)?;
    Ok((manifest, run.dependencies))
}

/// The attention-account pass at the end of a run (docs/design/reminders.md): build the account
/// this run earned, evaluate every `prova.remind` condition against it, and return the record rows.
///
/// The account's `owed` is the ledger's remainder exactly as `prova owed` counts it — open
/// promises, unproven claims, dangling covers — and deliberately NOT reminders: a condition must
/// never observe reminder state (one pass, no fixpoint). If the ledger cannot be reconciled the
/// pass is skipped with a note and the previous rows carry forward — a wrong `owed` would fire
/// ledger conditions falsely, which is worse than firing late.
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate_run_reminders(
    home: &home::Home,
    suites: &[prova_core::Suite],
    config: &prova_core::RunConfig,
    summary: &prova_core::Summary,
    measurements: &[prova_core::Measurement],
    // The run's own `-P` layering, carried here so reconciliation sees the run's package set.
    cli_packages: &[String],
    clock: &prova_clock::Clock,
) -> Vec<record::ReminderEntry> {
    // One scan feeds both the owed count and the spec items a draw-down condition reads — the
    // anchors are already in hand, so exposing their properties costs nothing extra.
    let reconciled = (|| -> Result<(usize, Vec<prova_core::SpecItem>), String> {
        let (manifest, packages_resolved) = resolve_for_obligations(home, cli_packages, clock)
            .map_err(|_| "could not resolve the package".to_string())?;
        let claims = crate::spec_sources::scan(home, &manifest, &packages_resolved)?;
        let proofs = collect_obligations(home, &manifest, &packages_resolved, clock)?;
        let owed = claims::reconcile(&claims, &proofs).len();
        let specs = claims
            .iter()
            .map(|c| prova_core::SpecItem {
                address: c.address.clone(),
                kind: match c.kind {
                    claims::Kind::Backlog => "backlog",
                    claims::Kind::Claim => "claim",
                }
                .to_string(),
                props: c.props.clone(),
            })
            .collect();
        Ok((owed, specs))
    })();
    let (owed, specs) = match reconciled {
        Ok(pair) => pair,
        Err(e) => {
            prova_core::errln!("prova: reminders not evaluated — could not reconcile the ledger: {e}");
            return record::load(home).map(|r| r.reminders).unwrap_or_default();
        }
    };
    let account = prova_core::ReminderAccount {
        passed: summary.passed,
        failed: summary.failed,
        skipped: summary.skipped,
        promised: summary.promised,
        owed,
        specs,
        measurements: measurements.iter().map(|m| (m.name.clone(), m.value)).collect(),
        duration_ms: summary.duration.as_millis() as f64,
        baselines: prova_core::baselines::load_all(&home.dir),
    };
    record::reminder_entries(&prova_core::evaluate_reminders(suites, config, &account))
}

/// Print the attention section after the run summary — console format only (JSON/TAP streams are
/// the evidence account and never carry reminders). WATCHING is silence, by design; DUE prints
/// loud with the condition's why and the instruction; UNEVALUATED prints its reason, because a
/// watcher that could not look must stay visibly disarmed.
pub(crate) fn print_reminders(entries: &[record::ReminderEntry]) {
    let due: Vec<_> = entries.iter().filter(|e| e.state == "due").collect();
    let unevaluated: Vec<_> = entries.iter().filter(|e| e.state == "unevaluated").collect();
    if due.is_empty() && unevaluated.is_empty() {
        return;
    }
    prova_core::outln!();
    for e in &due {
        match &e.why {
            Some(w) => prova_core::outln!("  DUE  {} — {w}", e.name),
            None => prova_core::outln!("  DUE  {}", e.name),
        }
        prova_core::outln!("       ↳ {}", e.message);
    }
    for e in &unevaluated {
        prova_core::outln!("  UNEVALUATED  {} — {}", e.name, e.why.as_deref().unwrap_or("could not evaluate"));
    }
    prova_core::outln!();
    let plural = if due.len() == 1 { "" } else { "s" };
    let mut line = format!("  {} reminder{plural} due", due.len());
    if !unevaluated.is_empty() {
        line.push_str(&format!(", {} unevaluated", unevaluated.len()));
    }
    prova_core::outln!("{line}");
}

/// How the run was narrowed, spelled the way it was asked for.
///
/// An empty list is the load-bearing case: only a record with no selection at all can speak for the
/// whole suite. Anything else is a statement about a subset, and the record has to carry enough for
/// a reader to see which one.
pub(crate) fn spell_selection(config: &prova_core::RunConfig) -> Vec<String> {
    let sel = &config.selection;
    let mut out = Vec::new();
    out.extend(sel.keywords.iter().map(|k| format!("-k {k}")));
    out.extend(sel.keyword_excludes.iter().map(|k| format!("-k !{k}")));
    out.extend(sel.tags.iter().map(|t| format!("--tags {t}")));
    out.extend(sel.tag_excludes.iter().map(|t| format!("--tags !{t}")));
    out.extend(sel.nodes.iter().map(|n| format!("--node {n}")));
    if config.promises_only {
        out.push("--promises".to_string());
    }
    if config.falsify {
        out.push("--falsify".to_string());
    }
    out
}

/// `prova attest` with no address — every anchored claim, one exit code.
///
/// The developer's question is one address; the pipeline's question is "is everything this
/// project claims actually evidenced", and it has to be a single exit code or CI cannot gate on
/// it. Any claim that is unbound, or whose covering proof did not execute and pass in the
/// recorded run, fails the gate. A package with no claims exits 0 with a stated reason — a
/// pipeline wiring the gate before declaring `[specs]` should learn it is gating nothing, and a
/// package that never opted in must not fail for it.
pub(crate) fn attest_all(
    home: &home::Home,
    manifest: &Manifest,
    packages_resolved: &packages::ResolvedPackages,
    gated_policy: GatedPolicy,
    clock: &prova_clock::Clock,
) -> ExitCode {
    let scanned = match crate::spec_sources::scan(home, manifest, packages_resolved) {
        Ok(c) => c,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return e.code();
        }
    };
    // The CI gate is a gate on claims. Backlog items are unbound by definition and muted from every
    // other reckoning — gating on them here would turn "I parked a bug in this doc" into a red
    // pipeline, which is the opposite of the point.
    let claims: Vec<&claims::Claim> = scanned.iter().filter(|c| c.kind == claims::Kind::Claim).collect();
    if claims.is_empty() {
        prova_core::outln!(
            "prova: attest — no claims declared here (no `[specs]` docs, or no `<!-- claim: id -->` anchors); nothing to gate on"
        );
        return ExitCode::SUCCESS;
    }
    let Some(recorded) = record::load(home) else {
        prova_core::outln!("prova: attest — no run has been recorded here; run the suite first (`prova`)");
        prova_core::outln!("  {} claim(s) declared, none attested", claims.len());
        return ExitCode::FAILURE;
    };
    if let Err(code) = refuse_local(&recorded, "—") {
        return code;
    }
    let proofs = match collect_obligations(home, manifest, packages_resolved, clock) {
        Ok(p) => p,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    };

    let mut attested = 0usize;
    let mut gated = 0usize;
    prova_core::outln!("prova: attest — {} claim(s)", claims.len());
    for claim in &claims {
        let bindings: Vec<String> = proofs
            .iter()
            .filter(|p| p.covers.iter().any(|c| claims::split_pin(c).0 == claim.address))
            .map(|p| p.path.clone())
            .collect();
        let verdict = record::attest(&recorded, &bindings);
        match &verdict {
            record::Attested::Yes { path } => {
                attested += 1;
                prova_core::outln!("  ATTESTED  {}  — {path}", claim.address);
            }
            record::Attested::Red { path, .. } => {
                prova_core::outln!("  NOT       {}  — {path} did not pass", claim.address);
            }
            record::Attested::NoEvidence { path, why } => {
                prova_core::outln!("  NOT       {}  — {path} did not execute ({why})", claim.address);
            }
            record::Attested::Gated { path, why } => {
                gated += 1;
                prova_core::outln!("  GATED     {}  — {path} was not run here ({why})", claim.address);
            }
            record::Attested::Unbound => {
                prova_core::outln!("  NOT       {}  — no proof declares `covers` for it", claim.address);
            }
        }
    }
    tally(attested, gated, claims.len(), gated_policy)
}

/// Read every record `--record` named, refusing (config) on one that can't be read and on records of
/// different trees: a job that failed to emit its record must not shrink the evidence, and a pass on
/// another tree is not evidence for this one.
/// A run that rendered local checkouts (`prova --local`, `local = true`) proved code on one machine
/// that no one pushed: it is never evidence. Refused by name, with the sources it rendered locally.
fn refuse_local(recorded: &prova_core::ledger::Record, address: &str) -> Result<(), ExitCode> {
    if recorded.local_renders.is_empty() {
        return Ok(());
    }
    prova_core::outln!("prova: attest {address}");
    prova_core::outln!(
        "  ↳ run {} rendered local checkouts ({}): it proves code on this machine that no one pushed, so it is not evidence",
        recorded.run_id,
        recorded.local_renders.join(", ")
    );
    prova_core::outln!("  run the suite again without `--archetect-local` or `local = true`, then attest");
    Err(crate::exit::config())
}

fn load_named_records(paths: &[PathBuf]) -> Result<Vec<prova_core::ledger::Record>, ExitCode> {
    let mut records = Vec::new();
    for path in paths {
        match prova_core::ledger::read_record(path) {
            Ok(r) => records.push(r),
            Err(e) => {
                prova_core::outln!("prova: attest — {e}");
                prova_core::outln!("  a named record that can't be read is refused, not skipped: a job that failed to emit its record must not shrink the evidence");
                return Err(crate::exit::config());
            }
        }
    }
    for r in &records {
        refuse_local(r, "—")?;
    }
    if let Err(e) = prova_core::ledger::one_tree(&records) {
        prova_core::outln!("prova: attest — {e}");
        prova_core::outln!(
            "  records are joined only over one tree: a pass on another tree is not evidence for this one"
        );
        return Err(crate::exit::config());
    }
    Ok(records)
}

/// The claim addresses `attest --record` answers for: the one addressed, or every anchored claim.
/// `Ok(empty)` means no claims are declared, which is said and exits 0, as `attest_all` does.
fn joint_addresses(
    home: &home::Home,
    manifest: &Manifest,
    packages_resolved: &packages::ResolvedPackages,
    address: Option<String>,
) -> Result<Vec<String>, ExitCode> {
    match address {
        Some(a) if a.starts_with("junit:") => {
            prova_core::outln!(
                "prova: attest — a deputed address (junit:…) reads the last run only; --record joins claims"
            );
            Err(crate::exit::config())
        }
        Some(a) => resolve_claim_address(home, manifest, packages_resolved, a, false).map(|a| vec![a]),
        None => {
            let scanned = crate::spec_sources::scan(home, manifest, packages_resolved).map_err(|e| {
                prova_core::errln!("prova: {e}");
                e.code()
            })?;
            Ok(scanned.iter().filter(|c| c.kind == claims::Kind::Claim).map(|c| c.address.clone()).collect())
        }
    }
}

/// `prova attest [--address] --record <path>...`: the claims (all of them, or the one addressed) over
/// several records, joined by `ledger::attest_over`. One line per claim, naming the run that speaks.
fn attest_over_records(
    home: &home::Home,
    manifest: &Manifest,
    packages_resolved: &packages::ResolvedPackages,
    address: Option<String>,
    records: &[prova_core::ledger::Record],
    gated_policy: GatedPolicy,
    clock: &prova_clock::Clock,
) -> ExitCode {
    use prova_core::ledger::JointAttested;
    let addresses = match joint_addresses(home, manifest, packages_resolved, address) {
        Ok(a) => a,
        Err(code) => return code,
    };
    if addresses.is_empty() {
        prova_core::outln!(
            "prova: attest — no claims declared here (no `[specs]` docs, or no `<!-- claim: id -->` anchors); nothing to gate on"
        );
        return ExitCode::SUCCESS;
    }
    let proofs = match collect_obligations(home, manifest, packages_resolved, clock) {
        Ok(p) => p,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    };
    prova_core::outln!("prova: attest — {} claim(s) over {} record(s)", addresses.len(), records.len());
    let mut attested = 0usize;
    let mut gated = 0usize;
    for address in &addresses {
        let bindings: Vec<String> = proofs
            .iter()
            .filter(|p| p.covers.iter().any(|c| claims::split_pin(c).0 == *address))
            .map(|p| p.path.clone())
            .collect();
        match prova_core::ledger::attest_over(records, &bindings) {
            JointAttested::Yes { path, run } => {
                attested += 1;
                prova_core::outln!("  ATTESTED  {address}  — {path} ({run})");
            }
            JointAttested::Red { path, outcome, run, passed_in } => {
                let what = match outcome {
                    prova_core::ledger::Executed::Promised => "is an open promise",
                    prova_core::ledger::Executed::Flaky => "is flaky",
                    _ => "failed",
                };
                match passed_in {
                    Some(ok) => prova_core::outln!("  NOT       {address}  — {path} passed in {ok}, {what} in {run}"),
                    None => prova_core::outln!("  NOT       {address}  — {path} {what} in {run}"),
                }
            }
            JointAttested::NoEvidence { path, why } => {
                prova_core::outln!("  NOT       {address}  — {path} did not execute ({why})");
            }
            JointAttested::Gated { path, why } => {
                gated += 1;
                prova_core::outln!("  GATED     {address}  — {path} was run in no record ({why})");
            }
            JointAttested::Unbound => {
                prova_core::outln!("  NOT       {address}  — no proof declares `covers` for it");
            }
        }
    }
    tally(attested, gated, addresses.len(), gated_policy)
}

/// Resolve the project's inputs and compute the account in `prova_core::ledger`,
/// so the arithmetic is shared by the CLI, MCP, and any embedding host that depends on the core crate.
pub(crate) fn evidence_account(
    home: &home::Home,
    manifest: &Manifest,
    packages_resolved: &packages::ResolvedPackages,
    clock: &prova_clock::Clock,
) -> Result<prova_core::ledger::Account, String> {
    // A report, so a malformed anchor is a MALFORMED debt, never a refusal of the whole account.
    let (claims, malformed) = crate::spec_sources::scan_reporting(home, manifest, packages_resolved)?;
    let proofs = collect_obligations(home, manifest, packages_resolved, clock)?;
    // Tolerant on purpose, and `.ok()` is the whole of it: a missing record and an unreadable one
    // both mean "no evidence of a run", which the account already renders as an absence rather than
    // a zero. Propagating the error instead would make `prova evidence` fail outright on a corrupt
    // record — wrong for a verb whose contract is to report rather than gate, and inconsistent with
    // the DEPUTED section below, which reads the same file through `record::load` and tolerates it.
    let recorded = record::load(home);
    let mut account = prova_core::ledger::account(&claims, &proofs, recorded.as_ref());
    account.owed.splice(0..0, malformed);
    Ok(account)
}

/// `prova evidence` — the whole account: every stage of the obligation lifecycle with its count,
/// then the debts. The command the lifecycle was missing: `owed` shows only what is owed and
/// `attest` answers one address, so no verb could say where a project stands.
///
/// A report, never a gate — exit 0 belongs to the query family's contract, and the gate is
/// `prova attest`. Executes no proof body, like every query verb.
/// The console rendering of the account: the four-state header, the deputed and attention
/// sections (each absent entirely when nothing was adopted or declared, so a package that opted
/// into neither pays no output), and the owed tally.
fn print_evidence_console(home: &home::Home, account: prova_core::ledger::Account) {
    prova_core::outln!("prova: evidence for {}", home.dir.display());
    prova_core::outln!();
    prova_core::outln!("  CLAIMED   {:>4}   anchored claims in the declared docs", account.claimed);
    prova_core::outln!("  BOUND     {:>4}   covered by at least one proof", account.bound);
    prova_core::outln!("  PROMISED  {:>4}   proofs authored ahead of implementation", account.promised);
    match account.attested {
        Some(n) => prova_core::outln!("  ATTESTED  {:>4}   covering proof executed and passed in the recorded run", n),
        None => prova_core::outln!("  ATTESTED     —   no run recorded — run the suite first (`prova`)"),
    }

    // The deputed account (docs/design/verifiers.md): verdicts other verifiers produced,
    // conducted and adopted this run — counts only; `prova attest junit:<suite>#<name>` asks
    // about one. Absent entirely when nothing was ingested.
    let deputed = record::load(home).map(|r| r.deputed).unwrap_or_default();
    if !deputed.is_empty() {
        let red = deputed.iter().filter(|d| d.outcome == "failed" || d.outcome == "error").count();
        prova_core::outln!();
        let narrowed = record::load(home).map(|r| r.deputed_narrowed).unwrap_or(false);
        prova_core::outln!(
            "  DEPUTED   {:>4}   cases adopted from other verifiers ({} red){}",
            deputed.len(),
            red,
            if narrowed { " — NARROWED run: a partial account" } else { "" }
        );
    }

    // The attention account rides along (docs/design/reminders.md): all three states, from the
    // record — `evidence` is a query verb and evaluates nothing. Absent entirely when the package
    // declares no reminders, so a package that adopted nothing pays no output for it.
    let reminders = record::load(home).map(|r| r.reminders).unwrap_or_default();
    if !reminders.is_empty() {
        let count = |s: &str| reminders.iter().filter(|e| e.state == s).count();
        prova_core::outln!();
        prova_core::outln!("  DUE       {:>4}   reminders owed attention (`prova reminders`)", count("due"));
        prova_core::outln!("  WATCHING  {:>4}   reminders armed — checked, the world holds still", count("watching"));
        let unevaluated = count("unevaluated");
        if unevaluated > 0 {
            prova_core::outln!("  UNEVAL    {:>4}   reminder conditions that could not run", unevaluated);
        }
    }

    let owed = account.owed;
    if owed.is_empty() {
        prova_core::outln!("\n  nothing owed");
    } else {
        use std::collections::BTreeMap;
        let mut by_status: BTreeMap<&'static str, usize> = BTreeMap::new();
        for o in &owed {
            *by_status.entry(o.status.tag()).or_default() += 1;
        }
        prova_core::outln!("\nowed:");
        for (tag, count) in by_status {
            prova_core::outln!("  {tag:<9} {count:>4}");
        }
        prova_core::outln!("  (`prova owed` lists each one; `prova attest` gates on the account)");
    }
}

pub(crate) fn evidence_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let mut force_json = false;

    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if let Some(v) = value_flag(&arg, &mut it, &["--format"]) {
            match v.as_str() {
                "json" => force_json = true,
                "console" => {}
                other => {
                    prova_core::errln!("prova evidence: unknown format {other:?} (expected console|json)");
                    return crate::exit::config();
                }
            }
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova evidence [--format json]\n\n\
                     The whole account: CLAIMED / BOUND / PROMISED / ATTESTED with counts, then\n\
                     what is owed. `prova owed` lists each debt; `prova attest` gates on the account.\n\n\
                     --format json     emit the account as JSON (default: console)"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                prova_core::errln!(
                    "prova: evidence: unexpected argument {other:?}\nusage: prova evidence [--format json]"
                );
                return crate::exit::config();
            }
        }
    }
    let home = match resolve_home(None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let (manifest, packages_resolved) = match resolve_for_obligations(&home, &[], clock) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let account = match evidence_account(&home, &manifest, &packages_resolved, clock) {
        Ok(a) => a,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    };

    if force_json {
        match serde_json::to_string(&account) {
            Ok(text) => prova_core::outln!("{text}"),
            Err(e) => {
                prova_core::errln!("prova: evidence: cannot serialize account: {e}");
                return ExitCode::FAILURE;
            }
        }
        return ExitCode::SUCCESS;
    }

    print_evidence_console(&home, account);
    ExitCode::SUCCESS
}

/// Collect every proof's `spec`/`covers` WITHOUT running anything. Reconciling prose against
/// proofs is a static question: it must not need a green suite, a docker daemon, or a broker.
///
/// **Takes the package's resolved plugins**, because collection LOADS every proof file and a proof
/// is entitled to `require("<a-local-plugin>")`. Building a bare `RunConfig` here — a second,
/// thinner slice of manifest resolution than a run uses — meant the first such `require` took the
/// whole ledger down with a Lua traceback. Every real package has local plugins, so `owed` and
/// `attest` were unusable on exactly the projects they are for.
pub(crate) fn collect_obligations(
    home: &home::Home,
    manifest: &Manifest,
    packages_resolved: &packages::ResolvedPackages,
    clock: &prova_clock::Clock,
) -> Result<Vec<prova_core::ProofObligation>, String> {
    let resolved = manifest.resolve(None)?;
    let config = engine_config(1, packages_resolved, Some(home), prova_core::progress::null(), clock);
    let mut out = Vec::new();
    for dir in find_proof_dirs(&home.dir, &resolved.proofs) {
        let suites = discover_suites(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for suite in suites {
            let found = prova_core::obligations_for_suite(suite.setup.as_deref(), &suite.files, &config)
                .map_err(|e| e.to_string())?;
            out.extend(found);
        }
    }
    // A dependency package's own proofs keep plain `covers`, qualified here by the package that
    // declared them, unless the address is one of this package's own claims.
    // Read as the report verbs read it: a malformed anchor is its own MALFORMED row and every other
    // claim still counts, while a doc that can't be read is said, never taken as no own claims: an
    // empty set would qualify every package-declared cover, and a helper-made consumer test would
    // dangle with nothing saying why (H m/82058).
    let local = crate::spec_sources::scan_own_reporting(home, manifest)
        .map(|(cs, _malformed)| cs.into_iter().map(|c| c.address).collect())
        .map_err(|e| format!("this package's own claims: {e}"))?;
    crate::spec_sources::qualify(&mut out, &local);
    Ok(out)
}

/// Every proof file in the package — what `--pin` rewrites.
pub(crate) fn proof_files(home: &home::Home, manifest: &Manifest) -> Result<Vec<PathBuf>, String> {
    let resolved = manifest.resolve(None)?;
    let mut out = Vec::new();
    for dir in find_proof_dirs(&home.dir, &resolved.proofs) {
        let suites = discover_suites(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for suite in suites {
            out.extend(suite.files);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The record's selection provenance: an EMPTY spelling is the load-bearing case (only an
    /// unselected run speaks for the whole suite); everything else names its subset in replayable
    /// flag form, exclusions included.
    #[test]
    fn spell_selection_names_the_subset_or_stays_empty() {
        let mut config = prova_core::RunConfig::default();
        assert!(spell_selection(&config).is_empty(), "a full run spells as nothing");
        config.selection.keywords.push("orders".into());
        config.selection.tag_excludes.push("slow".into());
        config.selection.nodes.push("a › b".into());
        let spelled = spell_selection(&config);
        assert_eq!(spelled, vec!["-k orders", "--tags !slow", "--node a › b"]);
    }

    /// The attest grammar settles before any package resolution: help exits 0, and anything
    /// beyond one bare address is refused with usage.
    #[test]
    fn attest_grammar_refuses_extra_arguments() {
        let code = |c: ExitCode| format!("{c:?}");
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            code(attest_subcommand(argv(&["--help"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::SUCCESS)
        );
        assert_eq!(
            code(attest_subcommand(argv(&["--bogus"]), &prova_clock::ManualClock::new().clock())),
            code(crate::exit::config())
        );
        assert_eq!(
            code(attest_subcommand(argv(&["one", "two"]), &prova_clock::ManualClock::new().clock())),
            code(crate::exit::config())
        );
    }

    /// A minimal package in a tempdir: a manifest with a docs spec source, one anchored claim
    /// (`never-preempt`), and the given proof-file body — the shared scaffold of every
    /// package-walking test in this module.
    fn scaffold_package(tag: &str, proof_body: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("prova-{tag}-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::create_dir_all(dir.join("proofs")).unwrap();
        std::fs::write(
            dir.join("prova.toml"),
            "[run]\nproofs = [\"proofs\"]\n\n[[specs.source]]\ntype = \"directory\"\npath = \"docs\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("docs/design.md"),
            "<!-- claim: never-preempt -->\nThe broker never preempts a lease.\n",
        )
        .unwrap();
        std::fs::write(dir.join("proofs/ledger_test.lua"), proof_body).unwrap();
        dir
    }

    /// `prova attest` against a recorded package, every verdict exercised. ONE test so cwd
    /// changes once (nextest is process-per-test; every other test here uses absolute paths).
    #[test]
    fn attest_walks_a_recorded_package() {
        let _cwd = crate::CwdGuard::hold();
        let code = |c: ExitCode| format!("{c:?}");
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let dir = scaffold_package(
            "attest",
            r#"
prova.test("covers the claim", { covers = "docs/design.md#never-preempt" }, function(t)
  t:expect(true):is_true()
end)
"#,
        );
        std::env::set_current_dir(&dir).unwrap();
        let home = home::find(&dir).unwrap().expect("the tempdir package has a manifest");

        // Absence of evidence is not absence of a problem: no record fails the attestation.
        assert_eq!(
            code(attest_subcommand(argv(&["never-preempt"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::FAILURE)
        );

        let store = |executed: record::Executed, skip: bool| {
            let mut record = prova_core::ledger::Record {
                schema: 1,
                version: "0.0.0-test".into(),
                binary: "test".into(),
                run_id: String::new(),
                tree: None,
                commit: None,
                reused_from: std::collections::BTreeMap::new(),
                reused_inputs: std::collections::BTreeMap::new(),
                selection: vec![],
                duration_ms: 1,
                summary: record::Counts::default(),
                executed: std::collections::BTreeMap::new(),
                failures: std::collections::BTreeMap::new(),
                skipped: vec![],
                deselected: vec![],
                measurements: vec![],
                attached: vec![],
                dependency_overrides: Vec::new(),
                local_renders: Vec::new(),
                never_seen_red: Vec::new(),
                seen_adopted: None,
                first_green: Vec::new(),
                reports: Vec::new(),
                reminders: vec![],
                deputed_narrowed: false,
                deputed_elsewhere: std::collections::BTreeMap::new(),
                deputed_output_unkept: 0,
                build_dir: None,
                plant: None,
                claims: Default::default(),
                claims_narrowed: false,
                claims_not_run: None,
                pulled_in: Vec::new(),
                switched_off: Vec::new(),
                verdict: String::new(),
                flakes: Vec::new(),
                deputed: vec![record::DeputedRow {
                    verifier: "junit".into(),
                    suite: "SuiteA".into(),
                    name: "case_1".into(),
                    outcome: "passed".into(),
                    message: None,
                    time_ms: None,
                    file: "junit.xml".into(),
                    reused_from: None,
                    flaky_from: None,
                    output: None,
                }],
            };
            let path = "ledger_test › covers the claim".to_string();
            if skip {
                record.skipped.push(record::Skipped {
                    path,
                    reason: "requires docker (docker: not on PATH)".into(),
                    requires: None,
                });
            } else {
                record.executed.insert(path, executed);
            }
            record::store(&Some(home.clone()), &record, None, &prova_clock::ManualClock::new().clock());
        };

        // A passing run attests, through the bare id and the full address alike.
        store(record::Executed::Passed, false);
        assert_eq!(
            code(attest_subcommand(argv(&["never-preempt"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::SUCCESS)
        );
        assert_eq!(
            code(attest_subcommand(argv(&["docs/design.md#never-preempt"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::SUCCESS)
        );
        // Unbound addresses fail: an unclaimed anchor, and a ticket spelling (no `#`, no anchor —
        // resolution falls through untouched by design).
        assert_eq!(
            code(attest_subcommand(argv(&["docs/design.md#ghost"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::FAILURE)
        );
        assert_eq!(
            code(attest_subcommand(argv(&["PROJ-123"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::FAILURE)
        );

        // Red and no-evidence outcomes attest nothing.
        store(record::Executed::Promised, false);
        assert_eq!(
            code(attest_subcommand(argv(&["never-preempt"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::FAILURE)
        );
        store(record::Executed::Passed, true); // skipped for want of docker
        assert_eq!(
            code(attest_subcommand(argv(&["never-preempt"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::FAILURE)
        );

        // Deputed addresses answer from the record's deputed rows; malformed spellings are usage.
        store(record::Executed::Passed, false);
        assert_eq!(
            code(attest_subcommand(argv(&["junit:SuiteA#case_1"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::SUCCESS)
        );
        assert_eq!(
            code(attest_subcommand(argv(&["junit:SuiteA#ghost"]), &prova_clock::ManualClock::new().clock())),
            code(ExitCode::FAILURE)
        );
        assert_eq!(
            code(attest_subcommand(argv(&["junit:no-hash"]), &prova_clock::ManualClock::new().clock())),
            code(crate::exit::config())
        );

        // A bare id carried by two anchors is ambiguous — exit 2, candidates listed.
        std::fs::write(dir.join("docs/other.md"), "<!-- claim: never-preempt -->\nA second anchor with the same id.\n")
            .unwrap();
        assert_eq!(
            code(attest_subcommand(argv(&["never-preempt"]), &prova_clock::ManualClock::new().clock())),
            code(crate::exit::config())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A whole package in a tempdir, reconciled end to end: one anchored claim covered by a
    /// settled proof, one open promise — the account counts every lifecycle stage, and with no
    /// run recorded, ATTESTED is None (a stated fact), never a zero.
    #[test]
    fn evidence_account_reconciles_a_real_package() {
        let dir = scaffold_package(
            "evidence",
            r#"
prova.test("covers the claim", { covers = "docs/design.md#never-preempt" }, function(t)
  t:expect(true):is_true()
end)
prova.test("promised work", { promises = "unit-test fixture" }, function(t)
  t:expect(false):is_true()
end)
"#,
        );

        let home = home::find(&dir).unwrap().expect("the tempdir package has a manifest");
        let (manifest, packages_resolved) =
            resolve_for_obligations(&home, &[], &prova_clock::ManualClock::new().clock())
                .map_err(|_| "resolve failed")
                .unwrap();
        let account =
            evidence_account(&home, &manifest, &packages_resolved, &prova_clock::ManualClock::new().clock()).unwrap();

        assert_eq!(account.claimed, 1);
        assert_eq!(account.bound, 1, "the covering proof binds the claim");
        assert_eq!(account.promised, 1, "the open promise is owed");
        assert_eq!(account.attested, None, "no record — a stated fact, never a zero");
        assert!(
            account.owed.iter().any(|o| o.subject.contains("promised work")),
            "the open promise appears in the owed rows: {:?}",
            account.owed
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
