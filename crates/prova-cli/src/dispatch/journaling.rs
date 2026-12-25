//! The run journal, `--resume` and `--reuse`, planned from the invocation (docs/plans/resume.md).
//!
//! Reading and writing the journal belong to `crate::journal`. This is the half that needs the flag
//! struct: what key a run is filed under, whether it keeps a journal at all, what a resume may carry
//! forward, and what the run record takes from the journal at the end.

use super::*;

use std::collections::BTreeMap;

/// What this run journals, and what `--resume` lets it carry forward.
pub(super) struct JournalPlan {
    header: journal::Header,
    /// The absolute `[resume] roots` the fingerprint covers — kept to confirm it at the end.
    roots: Vec<std::path::PathBuf>,
    /// The offered passes: file-qualified path → the run that executed it. Empty without `--resume`.
    reuse: BTreeMap<String, String>,
    /// Of those, how many deputed cases each adopted in that run.
    adopted: BTreeMap<String, u64>,
    /// What earlier runs on this tree and binary recorded as failing — the flake check's history,
    /// loaded with or without `--resume`, BEFORE this run's journal replaces the previous one.
    history: crate::flakes::History,
    /// Whether this run keeps a journal. A narrowed run (-k, paths and the like) keeps none, so no resume
    /// ever lends from it, yet it still records its tree, fingerprinted at the start and confirmed at the end
    /// (a red run made with -k once named no tree, so its break could not be told from the fix).
    journaled: bool,
}

/// The flake check this run streams through (crate::flakes): keyed on the plan's tree and history,
/// or — with no tree to key history on (a narrowed run, no VCS) — on nothing, where the deputy's own
/// flake marks still count.
///
/// A planted run (`--patch`) keeps no journal and borrows no history: its tree is the planted one
/// (`<clean>+plant:<sha>`), so a flake it finds (the deputy's own retry) is filed under that tree and
/// can never pair with a run of the clean tree (crate::flakes).
pub(super) fn flake_watch(
    plan: Option<&JournalPlan>,
    cli: &Cli,
    deputed: &prova_core::DeputedRegistry,
) -> crate::flakes::Watch {
    let planted = cli.plant.as_ref().map(|p| p.tree.clone());
    let (history, run_id, tree, binary) = match plan {
        Some(p) if p.journaled => {
            (p.history.clone(), p.header.run_id.clone(), Some(p.header.tree.clone()), p.header.binary.clone())
        }
        // A narrowed run's tree is its record's, never the flake watch's: it borrows no history, as before.
        Some(p) => (Default::default(), p.header.run_id.clone(), None, p.header.binary.clone()),
        None => (Default::default(), journal::new_run_id(), planted, record::binary_fingerprint()),
    };
    crate::flakes::Watch::new(history, run_id, tree, binary, cli.resume, Some(deputed.clone()))
}

/// A run with no tree to journal is still named, by its flake watch, on its record: the engine names its attachment
/// directory by the same id, so a record's attachments sit under its own run. A journaled run is named already.
pub(super) fn name_untreed_run(config: &mut prova_core::RunConfig, flakes: &crate::flakes::Watch) {
    if config.run_id.is_none() {
        config.run_id = Some(flakes.run_id.clone());
    }
}

/// The failures earlier runs recorded over `tree` by `binary`: the previous journal of this lane (a
/// leaf's verdicts), and the previous run record (the deputed account, whatever lane wrote it). A
/// journal whose tree moved during its run belongs to no single tree and lends nothing.
///
/// A run whose deputy could not execute a case (an `infra` case: ergon:E/prova-infra-never-a-flake) judged on
/// evidence that never ran, so it lends nothing: neither its deputed failures nor, when the journal is that same
/// run's, the leaves that failed through it. Its failures pairing with the next run's passes would call one
/// vanished build directory a hundred flakes (herald 091bc3e and 1db5a83, 2026-11-24).
fn flake_history(home: &Home, key: &[String], tree: &str, binary: &str) -> crate::flakes::History {
    let previous = record::load(home);
    let unran = previous.as_ref().filter(|r| crate::flakes::History::never_ran(r)).map(|r| r.run_id.clone());
    let leaves = journal::load(home, key)
        .filter(|j| j.header.tree == tree && j.header.binary == binary && j.end != Some(None))
        .filter(|j| unran.as_deref() != Some(j.header.run_id.as_str()))
        .map(|j| j.failures())
        .unwrap_or_default();
    let deputed = previous
        .filter(|_| unran.is_none())
        .map(|r| crate::flakes::History::deputed_from(&r, tree, binary))
        .unwrap_or_default();
    crate::flakes::History { leaves, deputed }
}

/// Narrowed by the CLI, as opposed to the lane's own baked tags, which ARE the lane.
fn cli_narrowed(cli: &Cli, config: &prova_core::RunConfig) -> bool {
    let s = &config.selection;
    !(s.keywords.is_empty()
        && s.keyword_excludes.is_empty()
        && s.tags.is_empty()
        && s.tag_excludes.is_empty()
        && s.nodes.is_empty()
        && s.covering.is_empty())
        || config.promises_only
        || config.proofs_only
        || config.falsify
        || !cli.explicit_paths.is_empty()
}

/// The invocation key a journal is filed under and a resume must match: the lane and its baked
/// tags, the manifest, the thrown switches, ad-hoc packages, and the flags that change a verdict.
fn journal_key(cli: &Cli, config: &prova_core::RunConfig) -> Vec<String> {
    let mut key = vec![format!("profile={}", cli.profile.as_deref().unwrap_or("default"))];
    if let Some(m) = &cli.manifest_path {
        key.push(format!("manifest={m}"));
    }
    key.extend(config.selection.lane_tags.iter().map(|t| format!("lane-tag={t}")));
    key.extend(config.selection.lane_tag_excludes.iter().map(|t| format!("lane-tag=!{t}")));
    key.extend(config.switches.iter().map(|s| format!("switch={s}")));
    key.extend(cli.packages.iter().map(|p| format!("package={p}")));
    if config.due {
        key.push("--due".into());
    }
    if cli.update_snapshots {
        key.push("--update-snapshots".into());
    }
    key
}

/// A `--resume` refusal that is the caller's: flags that contradict it, or no package (78, E m/14323).
fn refuse<T>(why: impl std::fmt::Display) -> Result<T, ExitCode> {
    prova_core::errln!("prova: --resume: {why}");
    Err(crate::exit::config())
}

/// A `--resume` refusal that is the runtime's: the tracked tree couldn't be read (2).
fn refuse_state<T>(why: impl std::fmt::Display) -> Result<T, ExitCode> {
    prova_core::errln!("prova: --resume: {why}");
    Err(crate::exit::host())
}

/// A `--resume` the journal can't lend (nothing journaled, the tree or prova changed since): the caller's ask not
/// fitting the state, so 78, never a 2 a caller would pace and retry for a run that can never succeed (E m/14356).
fn nothing_to_resume<T>(why: impl std::fmt::Display) -> Result<T, ExitCode> {
    prova_core::errln!("prova: --resume: nothing to resume ({why}); run without --resume");
    Err(crate::exit::config())
}

/// Plan the journal every UNNARROWED run keeps and, under `--resume`, hand the engine the passes it
/// may carry forward (`config.reuse`). A resume that cannot be honoured REFUSES (exit 2), naming
/// why: one that silently ran the whole lane would hold its caller for the full suite while it
/// believed it was resuming.
pub(super) fn plan_journal(
    cli: &Cli,
    home: &Option<Home>,
    config: &mut prova_core::RunConfig,
    env: &crate::suites::ManifestRun,
) -> Result<Option<JournalPlan>, ExitCode> {
    let resume_roots = &env.resume_roots;
    plan_input_reuse(cli, home, config, env)?;
    plan_conduct_cache(cli, home, config, env);
    if cli.list || cli.switches_list || cli.reminders_list || cli.backfill {
        return Ok(None);
    }
    if cli_narrowed(cli, config) || cli.plant.is_some() {
        if cli.resume {
            return refuse(
                "a resume carries a whole LANE forward, and -k/--tags/--node/--covering/\
                 --last-failed/--falsify/--promises/--proofs or explicit paths narrow it — drop \
                 them, or use --last-failed for an inner loop that attests nothing",
            );
        }
        // A plant's run records the plant's own tree (`settle`), and keeps no journal: nothing resumes from it.
        if let Some(p) = &cli.plant {
            prova_core::errln!("prova: a run under plant {}: it records the tree {}", p.id, p.tree);
            return Ok(None);
        }
        return Ok(narrowed_plan(cli, home, config, resume_roots));
    }
    if archetect_local() {
        if cli.resume {
            return refuse("--archetect-local (ARCHETECT_LOCAL) renders checkouts no one pushed: a run under it neither resumes nor lends");
        }
        untreed("--archetect-local renders checkouts no one pushed, so it keeps no journal");
        return Ok(None);
    }
    if cli.resume && cli.update_baseline.is_some() {
        return refuse(
            "--update-baseline banks this run's measurements, and a reused test took none — bank \
             from a run without --resume",
        );
    }
    let Some(h) = home.as_ref() else {
        if cli.resume {
            return refuse("there is no package home, so no journal to resume from");
        }
        return Ok(None);
    };
    let roots: Vec<std::path::PathBuf> = resume_roots.iter().map(|r| h.dir.join(r)).collect();
    let tree = match crate::tree::fingerprint_with(h, &roots) {
        Ok(t) => t,
        Err(why) if cli.resume => return refuse_state(why),
        Err(why) => {
            untreed(&format!("its tree couldn't be fingerprinted: {why}"));
            return Ok(None);
        }
    };
    let key = journal_key(cli, config);
    let binary = record::binary_fingerprint();
    let (reuse, adopted, resumed_from) = if cli.resume {
        let (reuse, prior) = carried(h, &key, &tree, &binary)?;
        (reuse, prior.adopted(), Some(prior.header.run_id))
    } else {
        (BTreeMap::new(), BTreeMap::new(), None)
    };
    let history = flake_history(h, &key, &tree, &binary);
    let run_id = journal::new_run_id();
    *config = std::mem::take(config).with_reuse(reuse.clone()).with_run_identity(run_id.clone(), resumed_from);
    Ok(Some(JournalPlan {
        header: journal::Header {
            schema: 1,
            run_id,
            key,
            tree,
            binary,
            started_at: humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(),
        },
        roots,
        reuse,
        adopted,
        history,
        journaled: true,
    }))
}

/// A narrowed run's plan: its tree, fingerprinted now and confirmed at the end ([`settle`]), and no journal, so no
/// resume or flake history ever reads it. With no package home or no tree to read, it records none, said once.
fn narrowed_plan(
    cli: &Cli,
    home: &Option<Home>,
    config: &mut prova_core::RunConfig,
    resume_roots: &[String],
) -> Option<JournalPlan> {
    let h = home.as_ref()?;
    let roots: Vec<std::path::PathBuf> = resume_roots.iter().map(|r| h.dir.join(r)).collect();
    let tree = match crate::tree::fingerprint_with(h, &roots) {
        Ok(tree) => tree,
        Err(why) => {
            untreed(&format!("its tree couldn't be fingerprinted: {why}"));
            return None;
        }
    };
    let run_id = journal::new_run_id();
    *config = std::mem::take(config).with_run_identity(run_id.clone(), None);
    Some(JournalPlan {
        header: journal::Header {
            schema: 1,
            run_id,
            key: journal_key(cli, config),
            tree,
            binary: record::binary_fingerprint(),
            started_at: humantime::format_rfc3339_seconds(std::time::SystemTime::now()).to_string(),
        },
        roots,
        reuse: BTreeMap::new(),
        adopted: Default::default(),
        history: crate::flakes::History::default(),
        journaled: false,
    })
}

/// Where module adapters file all-green accounts: beside the reuse store, at the override root under
/// `PROVA_VAR_DIR`, so a fresh checkout is served what a lane's run filed.
pub(crate) fn conduct_store(home: &Home) -> std::path::PathBuf {
    match crate::var::override_root() {
        Ok(Some(root)) => root.join("conducts"),
        _ => crate::var::path(home).join("conducts"),
    }
}

/// Hand the engine the conduct cache (docs/plans/module-proofs.md#3-cache-the-conduct-never-the-proof):
/// served unless `--uncached`; filing refused, saying why, on a run whose conducts are not the conduct
/// a later run asks about. No package home: no cache, so every adapter conducts and files nothing.
fn plan_conduct_cache(
    cli: &Cli,
    home: &Option<Home>,
    config: &mut prova_core::RunConfig,
    env: &crate::suites::ManifestRun,
) {
    let Some(h) = home.as_ref() else { return };
    let unfileable = if config.falsify {
        Some("--falsify executes mutants, not the module's tests")
    } else if !env.dependency_overrides.is_empty() {
        Some("--dep conducts against a dependency version the key cannot see")
    } else if cli.update_baseline.is_some() {
        Some("--update-baseline banks this run's measurements")
    } else if cli.update_snapshots {
        Some("-u rewrites expectations, so its conducts are not the tree's")
    } else {
        None
    };
    *config = std::mem::take(config).with_conduct_cache(Some(prova_core::conduct_cache::ConductCache {
        store: conduct_store(h),
        fresh: conduct_fresh(cli),
        unfileable: unfileable.map(str::to_owned),
    }));
}

/// Whether every conduct runs in full, served nothing: `--uncached`, and every planted run, whose
/// conducts must run under the plant (a served account is the clean tree's, so a plant judged by one
/// would read every module green and every row vacuous).
pub(super) fn conduct_fresh(cli: &Cli) -> bool {
    cli.uncached || cli.plant.is_some()
}

/// A `--reuse` refusal that is the caller's: flags that make a reused pass dishonest, or no package (78).
fn refuse_reuse<T>(why: impl std::fmt::Display) -> Result<T, ExitCode> {
    prova_core::errln!("prova: --reuse: {why}");
    Err(crate::exit::config())
}

/// Hand the engine the input-reuse store (`config.input_reuse`): on every run that can honestly FILE
/// a pass, so a plain gate seeds the store, and with `carry` under `--reuse`. A `--reuse` that would
/// be dishonest refuses (exit 2) instead of quietly executing everything.
fn plan_input_reuse(
    cli: &Cli,
    home: &Option<Home>,
    config: &mut prova_core::RunConfig,
    env: &crate::suites::ManifestRun,
) -> Result<(), ExitCode> {
    if cli.list || cli.switches_list || cli.reminders_list || cli.backfill {
        return Ok(());
    }
    // A pass under these is not the pass a later run asks about: a falsify "pass" is a killed
    // mutant, a `--dep` pass judged another dependency version than the inputs can see, and a
    // banked baseline is a measurement a carried leaf never took.
    let dishonest = if cli.plant.is_some() {
        Some("a plant's runs execute every row they judge")
    } else if config.falsify {
        Some("a falsify pass is a killed mutant, not the leaf's verdict — falsify executes everything")
    } else if !env.dependency_overrides.is_empty() {
        Some("--dep judges against a dependency version no declared input can see — run without it")
    } else if cli.update_baseline.is_some() {
        Some("--update-baseline banks this run's measurements, and a reused test took none")
    } else if archetect_local() {
        Some("--archetect-local (ARCHETECT_LOCAL) renders checkouts no one pushed, which no declared input can see")
    } else {
        None
    };
    if let Some(why) = dishonest {
        return if cli.reuse { refuse_reuse(why) } else { Ok(()) };
    }
    let Some(h) = home.as_ref() else {
        if cli.reuse {
            return refuse_reuse("there is no package home, so no store of passes to reuse from");
        }
        return Ok(());
    };
    if cli.update_snapshots && !cli.reuse {
        return Ok(()); // a pass that rewrote its own expectation is not filed
    }
    let store = crate::var::store(h);
    let dir = store.home_of(prova_core::StateKind::Reuse);
    if cli.reuse && std::fs::create_dir_all(&dir).is_err() {
        prova_core::errln!("prova: --reuse: the store {} cannot be created", dir.display());
        return Err(crate::exit::host());
    }
    // The package's state as `[state]` asks: its files, and its verdicts also owed to a service it names.
    let store: std::sync::Arc<dyn prova_core::StateStore> = std::sync::Arc::from(crate::var::state(h, config.clock()));
    let text = std::fs::read_to_string(&h.manifest).unwrap_or_default();
    let take_from = crate::manifest::StateSection::of_manifest_text(&text).take_verdicts_from;
    let reuse = prova_core::reuse::InputReuse { store, carry: cli.reuse, take_from };
    *config = std::mem::take(config).with_input_reuse(Some(reuse));
    Ok(())
}

/// The passes the previous run of this key lends a resume, and that run's journal — or the refusal that
/// says why it lends none: nothing journaled, the tree changed since or during it, or prova itself
/// changed.
fn carried(
    home: &Home,
    key: &[String],
    tree: &str,
    binary: &str,
) -> Result<(BTreeMap<String, String>, journal::Journal), ExitCode> {
    let Some(prior) = journal::load(home, key) else {
        return nothing_to_resume(format!(
            "no earlier run of this lane ({}) is journaled here — run it once without --resume",
            key.join(" ")
        ));
    };
    let who = format!("run {} (started {})", prior.header.run_id, prior.header.started_at);
    if prior.header.tree != tree {
        return nothing_to_resume(format!(
            "the tracked tree changed since {who} — a verdict is reused only over the identical \
             bytes. Run the lane, or --last-failed for an inner loop that attests nothing"
        ));
    }
    if !prior.local.is_empty() {
        return nothing_to_resume(format!(
            "{who} rendered local checkouts ({}), code no one pushed, so it lends nothing — run the lane",
            prior.local.join(", ")
        ));
    }
    if prior.end == Some(None) {
        return nothing_to_resume(format!(
            "the tracked tree changed DURING {who}, so its verdicts belong to no single tree"
        ));
    }
    if prior.header.binary != binary {
        return nothing_to_resume(format!(
            "prova itself changed since {who} (binary {} → {binary}) — a verdict is reused only \
             from the same prova",
            prior.header.binary
        ));
    }
    let reuse = prior.passes();
    let killed = if prior.end.is_none() { ", which never finished," } else { "" };
    prova_core::errln!(
        "prova: --resume: {} pass{} carried forward from {who}{killed} over the same tree; \
         executing the rest",
        reuse.len(),
        if reuse.len() == 1 { "" } else { "es" }
    );
    Ok((reuse, prior))
}

/// Open the journal a planned run keeps. The offered passes go in first, so a run killed before its
/// end still lends them to the next resume; a leaf that executes after all (an executing leaf
/// depended on it) is journaled again when it settles, and the later row is the one a reader
/// believes.
pub(super) fn open_journal(
    plan: Option<&JournalPlan>,
    home: &Option<Home>,
    local: &prova_core::LocalRenderRegistry,
) -> Option<journal::Writer> {
    let (plan, h) = (plan.filter(|p| p.journaled)?, home.as_ref()?);
    let mut writer = journal::Writer::create(h, &plan.header).watching_local(local.clone());
    for (path, from) in &plan.reuse {
        writer.row(journal::Row {
            path: path.clone(),
            outcome: "reused".into(),
            from: Some(from.clone()),
            first_failure: None,
            cause: None,
            adopted: plan.adopted.get(path).copied().unwrap_or(0),
        });
    }
    Some(writer)
}

/// What the run record takes from the journal once the run is over.
pub(super) struct Settled {
    pub(super) run_id: String,
    pub(super) tree: Option<String>,
    pub(super) executed: BTreeMap<String, record::Executed>,
    pub(super) reused_from: BTreeMap<String, String>,
    /// The reused leaves `--reuse` carried, each with the input key it matched.
    pub(super) reused_inputs: BTreeMap<String, String>,
    /// Where the deputed cases of each carried leaf that adopted some are.
    pub(super) deputed_elsewhere: BTreeMap<String, prova_core::ledger::DeputedElsewhere>,
}

/// Close the journal and settle the record's account of it.
///
/// The tree is confirmed at the END as well: a record whose tree moved during the run belongs to no
/// single tree, so it carries none, and no resume will ever lend its passes. What the engine
/// actually held back is spelled `reused`, never `passed`.
pub(super) fn settle(
    cli: &Cli,
    config: &prova_core::RunConfig,
    plan: Option<&JournalPlan>,
    home: &Option<Home>,
    reporter: &mut FailureRecorder,
    summary: &prova_core::Summary,
) -> Settled {
    let tree = plan.and_then(|plan| {
        let after = home.as_ref().and_then(|h| crate::tree::fingerprint_with(h, &plan.roots).ok());
        if after.as_deref() == Some(plan.header.tree.as_str()) {
            Some(plan.header.tree.clone())
        } else {
            prova_core::errln!(
                "prova: the tracked tree changed during this run — its verdicts belong to no single \
                 tree, so it cannot be resumed from"
            );
            None
        }
    });
    // A run horai refused ("not now") judged nothing, so like a run whose tree moved its verdicts
    // belong to no tree: ended without one, it never lends a failure to the next run's flake watch,
    // and a refused attempt can never pair with a later pass to make a flake (L, 2026-11-11).
    let tree = tree.filter(|_| !prova_core::admission_refused());
    // A `local = true` render, known only once it ran, proved code no one pushed: the journal ends
    // with no tree, so no resume lends its passes, and none is filed for --reuse (H m/81652).
    let local = !config.local_render_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty();
    if local && tree.is_some() {
        untreed("it rendered local checkouts (`local = true`), which no one pushed");
    }
    let tree = tree.filter(|_| !local);
    // A planted run's tree is the clean tree's fingerprint plus the patch's digest (crate::plant): never
    // the clean tree's own, so it is no reuse key for --resume, --reuse or the flake ledger.
    let tree = match &cli.plant {
        Some(p) if !prova_core::admission_refused() => Some(p.tree.clone()),
        _ => tree,
    };
    if let Some(writer) = reporter.journal.as_mut() {
        writer.end(tree.clone());
    }
    let mut executed = std::mem::take(&mut reporter.executed);
    let mut reused_from = BTreeMap::new();
    let mut reused_inputs = BTreeMap::new();
    let mut adopted = BTreeMap::new();
    for path in &summary.reused_paths {
        executed.insert(path.clone(), record::Executed::Reused);
        if let Some(from) = summary.reused_inputs.get(path) {
            reused_from.insert(path.clone(), from.clone());
            let key = summary.input_keys.get(path).cloned().unwrap_or_default();
            let filed =
                config.input_reuse.as_ref().and_then(|ir| prova_core::reuse::lookup(ir.store.as_ref(), &key, path));
            adopted.insert(path.clone(), filed.filter(|e| e.run_id == *from).map_or(0, |e| e.adopted));
            reused_inputs.insert(path.clone(), key);
        } else if let Some(from) = plan.and_then(|p| p.reuse.get(path)) {
            reused_from.insert(path.clone(), from.clone());
            adopted.insert(path.clone(), plan.and_then(|p| p.adopted.get(path)).copied().unwrap_or(0));
        }
    }
    let deputed_elsewhere = adopted
        .into_iter()
        .filter(|(_, cases)| *cases > 0)
        .filter_map(|(path, cases)| {
            let run = reused_from.get(&path)?.clone();
            Some((path, prova_core::ledger::DeputedElsewhere { run, cases }))
        })
        .collect();
    let run_id = plan.map(|p| p.header.run_id.clone()).unwrap_or_else(|| reporter.flakes.run_id.clone());
    file_input_passes(cli, config, summary, &executed, (&run_id, &reporter.flakes));
    write_verdicts(cli, config, summary, (&executed, &reporter.executed_ms), (&run_id, tree.as_deref()));
    say_touched(summary);
    Settled { run_id, tree, executed, reused_from, reused_inputs, deputed_elsewhere }
}

/// Under `--touched`, say in one line what the change's paths made of the run: how many tests met
/// them, how many ran regardless, and how many it left (each named in the record's deselected), or
/// why every test ran. A narrow green is never read as a whole one.
fn say_touched(summary: &prova_core::Summary) {
    let Some(t) = summary.touched.as_ref() else { return };
    if t.outside > 0 {
        prova_core::errln!(
            "prova: --touched: {} path(s) outside the package root, judged only by what a link from inside reaches",
            t.outside
        );
    }
    match &t.whole {
        Some(why) => prova_core::errln!("prova: --touched: {why}: every selected test runs"),
        None => prova_core::errln!(
            "prova: --touched: {} met the paths, {} ran regardless (undeclared, live, naming a variable or cargo:dep-info), {} left (named among the record's deselected)",
            t.met,
            t.regardless,
            t.left
        ),
    }
}

/// File this run's EXECUTED passes of input-declaring leaves (docs/plans/resume.md#phase-2), and
/// under `--reuse` say in one line how much it carried. Only `Executed::Passed` is filed: a failure,
/// and a pass this run merely carried, never are.
fn file_input_passes(
    cli: &Cli,
    config: &prova_core::RunConfig,
    summary: &prova_core::Summary,
    executed: &BTreeMap<String, record::Executed>,
    (run_id, watch): (&str, &crate::flakes::Watch),
) {
    let Some(ir) = config.input_reuse.as_ref() else { return };
    if cli.reuse {
        prova_core::errln!(
            "prova: --reuse: {} of {} input-declared leaves carried forward (inputs unchanged)",
            summary.reused_inputs.len(),
            summary.input_keys.len()
        );
    }
    if cli.update_snapshots {
        return;
    }
    if !config.local_render_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty() {
        return; // it rendered unpushed checkouts: no later run may carry its passes (H m/81652)
    }
    // Each pass with how many deputed cases it adopted, read before the run record drains that account.
    let passed: BTreeMap<String, u64> = executed
        .iter()
        .filter(|(_, e)| **e == record::Executed::Passed)
        .map(|(p, _)| (p.clone(), watch.adopted_by(p)))
        .collect();
    // When the run began, handed to the dep-info expansion (rule 3): its duration back from now,
    // a second earlier for the clock's grain, so a file touched during the run never reads as older.
    let now = config.clock().now_wall().to_system_time();
    let run_began = now.checked_sub(summary.duration + std::time::Duration::from_secs(1)).unwrap_or(now);
    if let Err(e) = prova_core::reuse::file_passes(
        ir.store.as_ref(),
        config.project_dir(),
        &summary.input_keys,
        &passed,
        run_id,
        (run_began, summary.dep_info_elsewhere.as_deref()),
        now,
    ) {
        let at = ir.store.location(prova_core::StateKind::Reuse);
        prova_core::errln!("prova: --reuse store {at} could not be written ({e}); passes not filed");
    }
}

/// The repository's name as the conductor says it (`PROVA_REPO`), else the package directory's.
const REPO_ENV: &str = "PROVA_REPO";
/// The stage the conductor says the run is (`PROVA_STAGE`: local, sweep, gate or release), else local.
const STAGE_ENV: &str = "PROVA_STAGE";

/// Append one verdict per keyed leaf this run settled to the store's verdicts
/// (prova_core::verdict::of_run). Written only where a pass is filed for `--reuse`: a run with a
/// tree, not planted, not updating snapshots and rendering nothing unpushed. The repo and stage are
/// said by the conductor, never inferred; a stage this build can't read writes none and says why,
/// never a record that names the wrong one.
fn write_verdicts(
    cli: &Cli,
    config: &prova_core::RunConfig,
    summary: &prova_core::Summary,
    (executed, executed_ms): (&BTreeMap<String, record::Executed>, &BTreeMap<String, u64>),
    (run_id, tree): (&str, Option<&str>),
) {
    let Some(ir) = config.input_reuse.as_ref() else { return };
    let Some(tree) = tree else { return };
    if cli.update_snapshots || config.planted || summary.input_keys.is_empty() {
        return;
    }
    if !config.local_render_registry().lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty() {
        return;
    }
    let stage = match std::env::var(STAGE_ENV).ok().as_deref().map(str::trim) {
        None | Some("" | "local") => prova_core::verdict::Stage::Local,
        Some("sweep") => prova_core::verdict::Stage::Sweep,
        Some("gate") => prova_core::verdict::Stage::Gate,
        Some("release") => prova_core::verdict::Stage::Release,
        Some(other) => {
            prova_core::errln!(
                "prova: {STAGE_ENV}={other:?} is no stage (local, sweep, gate or release): this run's verdicts are not written"
            );
            return;
        }
    };
    let dir_name = config
        .project_dir()
        .and_then(std::path::Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let repo = std::env::var(REPO_ENV).ok().filter(|r| !r.trim().is_empty()).unwrap_or(dir_name);
    let now = config.clock().now_wall().to_system_time();
    let began = now.checked_sub(summary.duration).unwrap_or(now);
    let started = humantime::format_rfc3339_seconds(began).to_string();
    let at = prova_core::verdict::RunAt {
        repo: &repo,
        stage,
        job: run_id,
        host: prova_core::run_id::host_name(),
        tree,
        started: &started,
    };
    let verdicts = prova_core::verdict::of_run(
        &at,
        &summary.input_keys,
        executed,
        executed_ms,
        (&summary.reused_inputs, &summary.unanswered_inputs),
    );
    for v in &verdicts {
        if let Err(e) = prova_core::verdict::append(ir.store.as_ref(), v) {
            let at = ir.store.location(prova_core::StateKind::Verdicts);
            prova_core::errln!("prova: verdicts {at} could not be written ({e}); the rest are not written");
            return;
        }
    }
}

/// Whether the run asked archetect for local checkouts for every render (`--archetect-local` sets
/// it), read as archetect reads it.
fn archetect_local() -> bool {
    std::env::var("ARCHETECT_LOCAL").is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

/// Said once on stderr when a run will record no tree, with why: a reader of the run (Themis's red
/// run, a resume) finds no tree, and the run's own output names the reason, never a silent drop.
fn untreed(why: &str) {
    prova_core::errln!("prova: this run records no tree: {why}");
}
