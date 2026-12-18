//! The run's conclusion (split from `dispatch` for size): the record, the topology-attach decree,
//! baselines, the empty-selection error, the attention section, snapshot reconciliation, the flake
//! verdict, the skip cliffs, and the exit code.

use super::*;

/// Everything after the suites ran: the record, the topology-attach decree, baselines, the
/// empty-selection error, the attention section, snapshot reconciliation, and the exit code.
#[allow(clippy::too_many_arguments)]
pub(super) fn conclude_run(
    cli: &Cli,
    home: &Option<Home>,
    suites: &[prova_core::Suite],
    config: &prova_core::RunConfig,
    mut summary: prova_core::Summary,
    mut reporter: FailureRecorder,
    accounts: Accounts,
    // The manifest's run environment: its `heed`, the lane's `budget` and the `[cliffs]` window.
    env: &ManifestRun,
    from_manifest: bool,
    is_console: bool,
    journal_plan: Option<&JournalPlan>,
) -> ExitCode {
    // A plant's runs (its vacuous rows, its baseline) are never the clean tree's last failures.
    if cli.plant.is_none() {
        store_last_failed(home, &reporter.failed);
    }
    // The engine's summary knows one run; the flake check knows this tree's history.
    reporter.flakes.settle_deputed();
    reporter.flakes.apply(&mut summary);
    // Read before the record takes the failures: a run whose every failure the host caused
    // (`prova.infra`) exits 2, so a gate can tell "rerun" from "fix" without opening the log.
    let infra = infra_only(&summary, &reporter.failures);

    // Drain this run's measurements once, up front: they feed the attention account (a
    // reminder condition can read them — the pre-authorship surface of the same claim a
    // ratchet gates), the record (history), and the guarded baseline writer below.
    let mut measurements = drain(&accounts.measurements);
    // The run's wall time joins the account as an ordinary measurement
    // (docs/design/reminders.md#duration-drift-is-attention): a reminder watches its drift, a
    // ratchet can gate it, and banking it is the same deliberate `--update-baseline` act as any
    // metric — in its own `timings` set, so the machine-varying number is a visible, separable
    // file. Recorded, never enforced: slowness is attention, not death.
    measurements.push(prova_core::Measurement {
        name: "run.duration_ms".to_string(),
        value: summary.duration.as_millis() as f64,
        direction: prova_core::Direction::LowerIsBetter,
        set: "timings".to_string(),
    });
    // What contention cost this run (docs/design/agent-ergonomics.md#narrate-lock-waits): the wall
    // time it spent STALLED on a cross-instance lock — the amount that would come back if the
    // holder elsewhere went away. Banked on every run, including as a zero, because a metric that
    // is absent when nothing happened cannot be told from one that was never measured, and a
    // baseline cannot hold it. Narration explains a single run; this is what a reminder watches
    // drift on as concurrent agents make contention the norm.
    measurements.push(prova_core::Measurement {
        name: "run.lock_wait_ms".to_string(),
        value: prova_core::locks::take_stalled().as_millis() as f64,
        direction: prova_core::Direction::LowerIsBetter,
        set: "timings".to_string(),
    });

    // The reports line, in the recap's spirit and for the same reason as `switched off:` — an
    // artifact nobody knows exists is one nobody reads. Peeked BEFORE the record drains the
    // account, console only, and silent when nothing published: a run that produces no artifact
    // should say nothing rather than say "none".
    if is_console {
        let published = accounts.reports.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !published.is_empty() {
            let names = published.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ");
            prova_core::outln!("reports: {names} — read with `prova reports <name>`");
        }
    }

    // A resumed run is not a full one for the attention account: its reused tests took no
    // measurements and emitted no outcomes, so a condition would read a partial ledger.
    let full_run = from_manifest
        && config.selection.is_empty()
        && !cli.falsify
        && cli.plant.is_none()
        && !cli.promises_only
        && config.reuse.is_empty();
    let (reminders, cliffs_unread, seen) = store_run_record(
        cli,
        home,
        suites,
        config,
        &summary,
        &mut reporter,
        &accounts,
        full_run,
        &measurements,
        journal_plan,
    );

    // `--topology NAME` insisted on attaching — a suite that never declared the topology
    // ran against nothing held, which is exactly what the flag exists to prevent.
    if let Some(want) = &cli.require_topology {
        let bound =
            accounts.attached.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().any(|n| n == want);
        if !bound {
            prova_core::errln!(
                "prova: --topology {want:?}: the suite never declared it (prova.topology({want:?}, …)) — nothing ran against the held instance"
            );
            return crate::exit::config();
        }
    }

    // `--update-baseline`: move the committed baselines toward this run's observed values,
    // through the guard and the steady-state policy (first-sights establish; bare tightens only
    // goal-carrying metrics; =names moves exactly those; loosening is never an option here).
    if let Some(selection) = &cli.update_baseline {
        match home.as_ref() {
            Some(h) => {
                prova_core::baselines::update(&h.dir, &measurements, selection).print();
            }
            None => prova_core::errln!("prova: --update-baseline: no project home; nothing to write"),
        }
    }

    // Open promises COUNT as matched: `--node "<a promised test>"` selected and ran that
    // node — its body being expectedly red is the promise mechanism, not an empty
    // selection. Field-reported: the error fired after a PROMISED node was plainly shown.
    let ran = summary.passed + summary.failed + summary.skipped + summary.promised + summary.flaky;
    if ran == 0 && !config.selection.is_empty() && !cli.allow_empty {
        report_empty_selection(&config.selection, summary.deselected);
        return crate::exit::config();
    }

    if let Some(not_now) = not_now() {
        return not_now;
    }

    // The attention section, after the evidence summary — console only, and only when
    // freshly evaluated (a carried-forward account was already reported by the run that
    // evaluated it; re-printing it here would date-stamp stale news as this run's).
    if is_console && full_run {
        print_reminders(&reminders);
        // Proofs skipped in every run for the window: attention, like a DUE reminder, never a red.
        crate::cliffs::print_for(home.as_ref(), env.skipped_after, cliffs_unread);
    }

    // Reconcile unreferenced snapshots (only when tracking was enabled on a full run).
    let orphaned = reconcile_unreferenced(accounts.snapshots.as_ref(), &cli.unreferenced);

    // DUE is non-fatal by default — the world moving is not a defect in the change under
    // test. A context that promised attention fails on the DUE reminders it heeds: `heed` in
    // the manifest / a profile, plus this invocation's `--heed`, unioned. Selective heed
    // (`heed = ["line-counts"]`, `--heed=clippy`) gates only the matching DUE reminders.
    let effective_heed = env.heed.clone().merge(cli.heed.clone());
    let heeded_due = reminders.iter().filter(|e| e.is_due() && effective_heed.heeds(e)).count();
    if heeded_due > 0 {
        let plural = if heeded_due == 1 { "" } else { "s" };
        prova_core::errln!(
            "prova: {heeded_due} heeded reminder{plural} due — this context heeds the \
             attention account (heed / --heed); see `prova reminders`"
        );
        return ExitCode::FAILURE;
    }

    // The lane's time budget (docs/design/manifest.md#lane-time-budgets): the manifest states
    // the bar this composition promises, so exceeding it is red even all-green — a
    // conduct-carrying proof in the wrong lane is caught at placement time, not discovered at
    // usage time. Suite wall time only: the subject provision and collection are not the lane's
    // composition.
    if let Some(budget) = env.budget {
        if summary.duration > budget {
            prova_core::errln!(
                "prova: lane over budget — the suite ran {:.1?} against a {:.1?} budget \
                 (`budget` in the manifest). A heavy proof in the wrong lane? Switches gate the \
                 heavy legs (`prova learn switches`), and a conduct belongs behind one.",
                summary.duration,
                budget
            );
            return ExitCode::FAILURE;
        }
    }

    verdict_exit(cli, &summary, cli.unreferenced == "warn" && orphaned, infra, &seen)
}

/// The run's own exit, once nothing earlier (an empty selection, a heeded reminder, the budget) ended
/// it: green is 0 (a flake, or a test never seen red, fails it by default), an infra-only run is 2, any other red is 1.
fn verdict_exit(
    cli: &Cli,
    summary: &prova_core::Summary,
    orphan_red: bool,
    infra: Option<Vec<(String, String)>>,
    seen: &prova_core::seen::Plan,
) -> ExitCode {
    let green = summary.is_success() && !orphan_red;
    // A test never seen red fails a run that is otherwise green (crate::seen::conclude), and is a note on a red one.
    if crate::seen::conclude(seen, cli.falsify || cli.plant.is_some(), green, cli.never_seen_red_warn) {
        return ExitCode::FAILURE;
    }
    if green {
        // A flake is a defect, never "load": by default it fails an otherwise green run.
        crate::flakes::exit_for(&summary.flakes, cli.flakes_warn.unwrap_or(false))
    } else if let Some(causes) = infra.filter(|_| !orphan_red) {
        let n = causes.len();
        prova_core::errln!(
            "prova: infra: rerun. {n} failure{} the host caused, none the change's (exit 2):",
            if n == 1 { "" } else { "s" }
        );
        for (path, cause) in causes {
            prova_core::errln!("  {path}: {cause}");
        }
        crate::exit::host()
    } else {
        ExitCode::FAILURE
    }
}

/// Each failure's path and first line, when every failure of this run is infra (`prova.infra`, typed
/// by its error) and nothing flaked: then the host, not the change, is why it isn't green. `None` for
/// a run with any other red, a flake, or a failure the record holds no words for (a count the
/// failures don't explain stays red: unexplained is never the host's).
fn infra_only(
    summary: &prova_core::Summary,
    failures: &std::collections::BTreeMap<String, prova_core::ledger::Failure>,
) -> Option<Vec<(String, String)>> {
    let infra: Vec<(String, String)> = failures
        .iter()
        .filter(|(_, f)| f.cause.as_deref() == Some(prova_core::ledger::CAUSE_INFRA))
        .map(|(path, f)| {
            let first = f.message.lines().next().unwrap_or_default().trim();
            (path.clone(), first.strip_prefix("infra: ").unwrap_or(first).to_string())
        })
        .collect();
    (summary.failed > 0 && summary.flaky == 0 && infra.len() == summary.failed && infra.len() == failures.len())
        .then_some(infra)
}

/// Horai refused a build admission to the disk: the environment wasn't ready, so whatever failed
/// after it says nothing about the change. No verdict, never red: exit 75 (EX_TEMPFAIL), which a
/// gate (Herald) reads as "try again later", never a bounce.
fn not_now() -> Option<ExitCode> {
    prova_core::admission_refused().then(|| {
        prova_core::errln!(
            "prova: not now — horai refused a build admission (exit {}); this run has no verdict",
            prova_core::HORAI_NOT_NOW
        );
        ExitCode::from(prova_core::HORAI_NOT_NOW as u8)
    })
}

/// Evaluate the attention account and store the run record (var/ always; `--record` also).
#[allow(clippy::too_many_arguments)]
fn store_run_record(
    cli: &Cli,
    home: &Option<Home>,
    suites: &[prova_core::Suite],
    config: &prova_core::RunConfig,
    summary: &prova_core::Summary,
    reporter: &mut FailureRecorder,
    accounts: &Accounts,
    full_run: bool,
    measurements: &[prova_core::Measurement],
    journal_plan: Option<&JournalPlan>,
) -> (Vec<record::ReminderEntry>, Option<String>, prova_core::seen::Plan) {
    // The attention account (docs/design/reminders.md): conditions evaluate HERE — during
    // the run, in a phase after the proofs — and only against a FULL manifest run, the same
    // soundness rule as --unreferenced (a selection, --promises, or --falsify produces a
    // partial account, and a partial `failed == 0` would fire ledger conditions early).
    // Any other run carries the previous record's rows forward, so a `-k` run can never
    // wipe the account; a full run with no declarations writes it empty (deleted reminders
    // must vanish).
    let reminders: Vec<record::ReminderEntry> = match &home {
        Some(h) if full_run => {
            if summary.reminders_declared > 0 {
                evaluate_run_reminders(h, suites, config, summary, measurements, &cli.packages, &cli.clock)
            } else {
                Vec::new()
            }
        }
        Some(h) => record::load(h).map(|r| r.reminders).unwrap_or_default(),
        None => Vec::new(),
    };

    let settled = journaling::settle(cli, config, journal_plan, home, reporter, summary);
    // The flake ledger: append-only, never truncated — the one account of "red in run A, green in
    // run B on the same tree" that outlives both runs' records.
    // A not-now run has no flakes: what failed was the environment, never the proof.
    let flakes = if prova_core::admission_refused() { Vec::new() } else { reporter.flakes.events.clone() };
    crate::flakes::append_ledger(home.as_ref(), &flakes, &cli.clock);
    // The seen account (crate::seen): which leaves have ever failed by their own assertion. A note, never a verdict.
    let judging_mutants = cli.falsify || cli.plant.is_some();
    let seen = crate::seen::settle(home.as_ref(), &reporter.seen, judging_mutants, &settled.run_id, &cli.clock);
    crate::seen::say_adopted(&seen);
    crate::seen::say_first_green(&seen);
    // The record's output is bounded as a whole, not only per case (D m/21985).
    let mut deputed = record::deputed_rows(&drain(&accounts.deputed));
    let mut local_renders = drain(&accounts.local_renders);
    local_renders.sort();
    local_renders.dedup();
    let deputed_output_unkept = prova_core::ledger::bound_deputed_output(&mut deputed);
    // Each claim's verdict, from the leaves that spoke for it by tag and what the record says each came to (R m/83596).
    let claims = prova_core::ledger::claim_verdicts(&reporter.claims, &settled.executed, &reporter.failures);
    let rec = record::Record {
        // 4: `reused_inputs` (input-keyed reuse). 3: `run_id`, `tree`, `reused_from` and the
        // `"reused"` executed value (docs/plans/resume.md). 2: the open-promise value is
        // `"promised"` (was `"spec"` in schema 1; `alias = "spec"` still reads an old record).
        // 5: the `"flaky"` executed value, `summary.flaky`, `verdict` and `flakes`.
        schema: 5,
        version: env!("CARGO_PKG_VERSION").to_string(),
        binary: record::binary_fingerprint(),
        run_id: settled.run_id,
        // A run that rendered a local checkout proved code no one pushed: it names no tree, so no
        // join, resume or reuse keyed on the tree can take its passes for the pushed tree's.
        tree: if local_renders.is_empty() { settled.tree } else { None },
        commit: if local_renders.is_empty() { home.as_ref().and_then(|h| crate::tree::commit(&h.dir)) } else { None },
        reused_from: settled.reused_from,
        reused_inputs: settled.reused_inputs,
        // Explicit paths narrow a run too, so its record says so: an empty
        // selection reads as the whole lane.
        selection: spell_selection(config).into_iter().chain(cli.explicit_paths.iter().cloned()).collect(),
        duration_ms: summary.duration.as_millis() as u64,
        summary: record::Counts {
            passed: summary.passed,
            failed: summary.failed,
            skipped: summary.skipped,
            promised: summary.promised,
            deselected: summary.deselected,
            reused: summary.reused,
            reused_inputs: summary.reused_inputs.len(),
            flaky: summary.flaky,
        },
        verdict: if prova_core::admission_refused() {
            "not-now".to_string()
        } else {
            prova_core::ledger::verdict(summary.failed, summary.flaky).to_string()
        },
        flakes,
        executed: settled.executed,
        failures: std::mem::take(&mut reporter.failures),
        executed_ms: std::mem::take(&mut reporter.executed_ms),
        skipped: std::mem::take(&mut reporter.skipped),
        deselected: summary.deselected_paths.clone(),
        switched_off: summary
            .switched_off_paths
            .iter()
            .map(|(path, switch)| record::SwitchedOff { path: path.clone(), switch: switch.clone() })
            .collect(),
        reminders: reminders.clone(),
        deputed,
        deputed_narrowed: !config.selection.is_empty(),
        deputed_elsewhere: settled.deputed_elsewhere,
        deputed_output_unkept,
        build_dir: reporter.build_dir.clone(),
        // A plant's runs are stamped together, once it is over (crate::plant::stamp).
        plant: None,
        claims,
        claims_narrowed: !config.selection.is_empty(),
        claims_not_run: Some(summary.claims_held_back.clone()),
        pulled_in: summary.pulled_in_paths.clone(),
        measurements: record::measurement_rows(measurements),
        reports: record::report_rows(&drain(&accounts.reports)),
        attached: accounts.attached.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
        dependency_overrides: accounts.dependency_overrides.clone(),
        local_renders,
        never_seen_red: seen.never_seen_red.clone(),
        seen_adopted: seen.adopted_fresh,
        first_green: seen.first_green.clone(),
    };
    record::store(home, &rec, cli.record_to.as_deref(), &cli.clock);
    // The skip-cliff fold (crate::cliffs): a plant's or a falsify's rows are not the tree's own, and a
    // not-now run judged nothing.
    // Why this run's cliffs go unsaid, handed to the run's end by value (never a process static, which a
    // second run in one process would read as its own, L m/64037).
    let cliffs_unread = home
        .as_ref()
        .filter(|_| cli.plant.is_none() && !cli.falsify && !prova_core::admission_refused())
        .and_then(|h| crate::cliffs::observe(h, &rec));
    (reminders, cliffs_unread, seen)
}
