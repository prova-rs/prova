//! Execution: drive the plan's leaves (tests, flows) through the Lua state and
//! collect NodeResults into the run summary.

use super::*;

pub(super) struct NodeResult {
    pub(super) path: String,
    /// What the test advised (`t:advise`): reported as `Event::Advised` before its `NodeFinished`.
    pub(super) advice: Vec<prova_expect::Advice>,
    /// What the test wrote with `ctx:log`: reported as `Event::Logged` before its `NodeFinished`.
    pub(super) logs: Vec<String>,
    /// What the test attached (`t:attach`): each name and its copy's path, reported as `Event::Attached`.
    pub(super) attachments: Vec<(String, String)>,
    pub(super) outcome: Outcome,
    pub(super) duration: Duration,
    pub(super) assertions: usize,
    /// One of the body's own assertions failed (docs/design/agent-ergonomics.md#never-seen-red): the leaf was seen
    /// red. Read before a falsify inversion, so a body that went red under its falsifier counts; never for a
    /// failure the body did not assert (a load or runtime error, a hang, an infra cause, a falsifier that raised).
    pub(super) asserted_red: bool,
    pub(super) message: Option<String>,
    /// Source location of the declaration (file path + 1-based line), when the leaf has file
    /// backing — threaded into `Event::NodeFinished` for reporters.
    pub(super) file: Option<String>,
    pub(super) line: Option<u32>,
    /// True for a `⟶ teardown` leaf.
    ///
    /// Reported exactly like any other node — but it **never gates**. A cleanup that raised is not
    /// the work failing: the body already passed. So it must not cascade-skip a flow's later steps,
    /// and must not skip a `depends_on` dependent, either of which would report a defect in code
    /// that is fine. It is reported *because it happened*, not because the work failed. The flag
    /// makes that structural rather than positional — the first proof written here caught the
    /// alternative (keying on "any failed result") skipping a flow's remaining steps.
    pub(super) teardown: bool,
    /// The leaf's effective tags, reported on its `NodeFinished` (D m/80582). Empty for a teardown row.
    pub(super) tags: Vec<String>,
    /// The spec flag's reason for an `Outcome::Promised` result (set by the inversion, threaded into
    /// `Event::NodeFinished::promise_reason`). `None` for every other outcome.
    pub(super) promises: Option<String>,
    /// The infra cause's line when the body ended on `prova.infra(msg)`'s typed error, read from the
    /// error's type, never from its text (D m/11771). `None` for every other outcome.
    pub(super) cause: Option<crate::ledger::Infra>,
}

/// The spec outcome inversion, applied to a promises-flagged leaf's results after it ran
/// (docs/plans/api-freeze.md §5). Teardown results are exempt — they report cleanup, not the work.
///
/// - Any work result **failed** → the leaf is an **open promise**: each failure becomes
///   `Outcome::Promised` (CI green) — unless `strict` (driver mode), where open promises stay failures.
/// - No failures and ≥1 pass → the spec is **honored**: each pass becomes a *failure* demanding
///   graduation — convert the flag to `proves = "<context>"` (preferred: the reason lives on in
///   the test) or remove it — so an implementation cannot land still flagged `spec`.
/// - All skipped → untouched: an unmet `requires` wins over spec (nothing was observed).
pub(super) fn apply_spec_inversion(results: &mut [NodeResult], reason: &str, strict: bool) {
    let failed = results.iter().any(|r| !r.teardown && r.outcome == Outcome::Failed);
    if failed {
        if !strict {
            for r in results.iter_mut().filter(|r| !r.teardown && r.outcome == Outcome::Failed) {
                r.outcome = Outcome::Promised;
                r.promises = Some(reason.to_string());
            }
        }
        return;
    }
    // The graduation fix is copy-pasteable: the promise's (always non-empty) reason becomes the
    // proves context. Graduation is a tense change — promises → proves — and the message carries
    // the exact replacement so keeping a promise and recording it land in one edit.
    let fix = format!("proves = {reason:?}");
    for r in results.iter_mut().filter(|r| !r.teardown && r.outcome == Outcome::Passed) {
        r.outcome = Outcome::Failed;
        r.message = Some(format!("promise kept — change `promises` to {fix} (keep the context) or remove the flag"));
    }
}

/// Snapshot context for one test: where its `.snap` files live and how they're keyed. `None`
/// when the source file has no recorded path (e.g. a topology run), which makes
/// `matches_snapshot` error rather than guess.
fn snapshot_ctx_for(state: &RunState, item: &PlanItem) -> Option<SnapshotCtx> {
    let dir = state.snapshot_dir(item.file)?;
    let stem = state
        .file_paths
        .get(item.file)
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or("tests")
        .to_string();
    Some(SnapshotCtx {
        dir,
        stem,
        key_base: slugify(&item.path),
        update: state.update_snapshots,
        counter: 0,
        registry: state.snapshot_registry.clone(),
    })
}

/// Invert an outcome under falsification: going red is the proof succeeding. A body that
/// survives its own mutation asserts nothing about the system — it is vacuous, and reporting it
/// green would let it keep counting as evidence forever. A falsifier that itself raised is a
/// failure of the mutation, not of the proof, and says so.
fn invert_for_falsify(
    outcome: Outcome,
    message: Option<String>,
    falsifier_error: Option<String>,
) -> (Outcome, Option<String>) {
    match falsifier_error {
        Some(err) => (Outcome::Failed, Some(err)),
        None => match outcome {
            Outcome::Failed => (Outcome::Passed, None),
            Outcome::Passed => (
                Outcome::Failed,
                Some(
                    "vacuous — the body still passed with its falsifier applied, so it is not \
                     asserting what the mutation breaks. Sharpen the assertion, or fix the \
                     falsifier to break what the proof actually checks."
                        .to_string(),
                ),
            ),
            // A skip observed nothing, so there is nothing to invert.
            other => (other, message),
        },
    }
}

/// Whether this run's falsification is about `item`: a leaf that is here only as a dependency runs as on any run, so
/// it gates its dependents and is never itself the thing inverted (docs/design/lifecycle.md#falsify-judges-the-selected).
fn falsify_judges(item: &PlanItem, state: &RunState) -> bool {
    state.falsify && !item.dependency_only
}

/// The falsification pass: break the system FIRST, then run the body against the wreckage. A
/// falsifier that itself raises is a failure of the mutation, not of the proof, and says so —
/// otherwise a broken falsifier would masquerade as a body that correctly went red.
async fn run_falsifier(item: &PlanItem, state: &Rc<RunState>, ctx_ud: &mlua::AnyUserData) -> Option<String> {
    if !falsify_judges(item, state) || state.planted {
        return None;
    }
    match &item.falsifier {
        Some(f) => match f.call_async::<()>(ctx_ud.clone()).await {
            Ok(()) => None,
            Err(e) => Some(format!("falsifier raised before the body ran: {e}")),
        },
        None => None,
    }
}

/// Which bound fired, so the message can name the right one.
///
/// Two bounds, two sentences: "it took too long" and "it stopped showing signs of life" send an
/// author to different places, and collapsing them into one timeout message is what made a hang
/// indistinguishable from slow work.
pub(super) enum Exceeded {
    /// The wall clock — `timeout`, or the run-scoped `--timeout` cap that overrode it.
    Wall(std::time::Duration),
    /// The liveness bound — `idle_timeout`, or falsify's default.
    Idle(std::time::Duration),
}

impl Exceeded {
    /// The failure message. Under falsify a bound that fires is `VACUOUS-HANG` — kin to *vacuous*
    /// because both mean the falsifier told you nothing, one by surviving and one by never
    /// answering (docs/design/lifecycle.md#falsify-bounds-a-hanging-mutant).
    pub(super) fn message(&self, falsify: bool) -> String {
        let (what, budget) = match self {
            Exceeded::Wall(b) => ("timed out after", b),
            Exceeded::Idle(b) => ("no progress for", b),
        };
        if falsify {
            format!(
                "VACUOUS-HANG — the body did not FAIL under its falsifier, it never returned \
                 ({what} {budget:?}). A mutation that removes a terminating condition hangs instead \
                 of failing, so this is not a surviving mutation and not a falsification either: \
                 there is no verdict to invert. Bound the body (`timeout` / `idle_timeout`), or fix \
                 the falsifier to break what the proof checks rather than what ends it."
            )
        } else {
            format!("{what} {budget:?}")
        }
    }
}

/// Falsify's default liveness bound, applied when the author declared none.
///
/// Default-ON under falsify only, and that asymmetry is the whole argument: the unmutated body is
/// known to assert (it passed, or falsifying it would be pointless), so "no assertion for this
/// long" is a sound wedge signal for the MUTATED run specifically. Claiming the same on the
/// ordinary path would be a far bigger claim about every proof in every tree, and is not made.
///
/// Generous on purpose. This bound exists to turn an infinite hang into a verdict, not to police
/// duration — `timeout` is the option for that — so it should only ever fire on a body that has
/// genuinely stopped.
const FALSIFY_IDLE_DEFAULT: std::time::Duration = std::time::Duration::from_secs(30);

/// A plant's default wall bound, applied when neither `--timeout` nor the leaf's own `timeout` bounds it (house rule
/// 4: every wait has a bound, and the bound is an event). Falsify's idle bound is off under a plant, since a planted
/// conduct (a nextest module) asserts nothing for minutes while it builds and runs, so the wall is what turns a planted
/// hang into VACUOUS-HANG. Generous, because it exists only to end a hang, never to police a slow conduct: past it, a
/// plant is a hang by name, never an unbounded wait.
const PLANT_WALL_DEFAULT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// How often liveness is sampled. Small relative to any sane bound, so the reported budget is the
/// author's number rather than the tick's.
const LIVENESS_TICK: std::time::Duration = std::time::Duration::from_millis(100);

/// The wall and idle bounds a leaf runs under, from the run's cap and the leaf's own (`cap`, `timeout`,
/// `idle_timeout`) and the run's mode (`falsify`, `planted`). Pure. Under falsify an undeclared idle bound defaults
/// on; under a plant it doesn't, and an undeclared wall takes [`PLANT_WALL_DEFAULT`], so a planted run is never
/// unbounded.
fn bounds(
    (cap, timeout, idle_timeout): (
        Option<std::time::Duration>,
        Option<std::time::Duration>,
        Option<std::time::Duration>,
    ),
    (falsify, planted): (bool, bool),
) -> (Option<std::time::Duration>, Option<std::time::Duration>) {
    let wall = cap.or(timeout).or(planted.then_some(PLANT_WALL_DEFAULT));
    let idle = idle_timeout.or((falsify && !planted).then_some(FALSIFY_IDLE_DEFAULT));
    (wall, idle)
}

/// Drive the body under both bounds, returning `Err` with whichever fired first.
///
/// The wall clock is `--timeout` if the run set one, else the unit's own `timeout`. The cap
/// OVERRIDES rather than taking the minimum: the flag's job is to rescue a run whose declared
/// bounds are the problem.
///
/// Liveness is sampled rather than pushed because the signal is a counter the body owns: prova
/// captures no test output (Lua `print` goes straight to stdout), so **assertions are the progress
/// signal** — the test-layer analogue of bytes on a pipe. That is narrower than `shell.run`'s
/// bytes-and-CPU reader, and it is why `idle_timeout` is opt-in on the ordinary path: a body doing
/// real work without asserting looks identical to a wedged one from here.
async fn drive_bounded(
    call: impl std::future::Future<Output = mlua::Result<()>>,
    item: &PlanItem,
    state: &Rc<RunState>,
    run: &RunHandle,
) -> Result<mlua::Result<()>, Exceeded> {
    let (wall, idle) =
        bounds((state.timeout_cap, item.timeout, item.idle_timeout), (falsify_judges(item, state), state.planted));

    let leaf = qualify_leaf_path(&item.path, state.file_paths.get(item.file).map(std::path::PathBuf::as_path));
    let call = super::row_bound::within(wall, (leaf, state.file_path_str(item.file)), &state.clock, call);
    if wall.is_none() && idle.is_none() {
        return Ok(call.await);
    }

    let call = std::pin::pin!(call);
    let mut call = call;
    let started = tokio::time::Instant::now();
    let mut last_progress = started;
    let mut seen = lock(run).assertions;

    loop {
        let tick = tokio::time::sleep(LIVENESS_TICK);
        tokio::select! {
            r = &mut call => return Ok(r),
            _ = tick => {
                let now = tokio::time::Instant::now();
                let assertions = lock(run).assertions;
                if assertions != seen {
                    // Progress is life: an assertion landed, so the body is working, however slow.
                    seen = assertions;
                    last_progress = now;
                }
                if let Some(budget) = idle {
                    if now.duration_since(last_progress) >= budget {
                        return Err(Exceeded::Idle(budget));
                    }
                }
                if let Some(budget) = wall {
                    if now.duration_since(started) >= budget {
                        return Err(Exceeded::Wall(budget));
                    }
                }
            }
        }
    }
}

/// What one failure's `ctx:on_failure` handlers may take together: a fresh 60 s, outside the test's own bound, so a
/// test that fails near its bound still has the time to explain itself, and one its bound stopped the same. A handler
/// still running when it ends is cut off and said, and the test's teardown still runs. A proof shortens it with
/// `PROVA_PROOF_ON_FAILURE_BOUND_MS` (never lengthens it), so a cut-off is proven without a minute's wait.
fn on_failure_bound() -> Duration {
    const BOUND: Duration = Duration::from_secs(60);
    let proof = std::env::var("PROVA_PROOF_ON_FAILURE_BOUND_MS").ok().and_then(|v| v.parse::<u64>().ok());
    proof.map_or(BOUND, |ms| Duration::from_millis(ms).min(BOUND))
}

/// Call every `ctx:on_failure` handler a failing test sees, innermost scope first (test, flow, file, suite), each with
/// the test's own context, all within one `budget` ([`on_failure_bound`]). A handler that raises, or is still running
/// when the budget ends, is said as a line on the test's log; neither changes the verdict.
pub(super) async fn on_failure(ctx_ud: &mlua::AnyUserData, run: &RunHandle, budget: Duration) {
    let handlers: Vec<Function> = match ctx_ud.borrow::<Ctx>() {
        Ok(ctx) => [
            Some(ctx.test_scope.clone()),
            ctx.flow_scope.clone(),
            Some(ctx.file_scope.clone()),
            Some(ctx.state.suite.clone()),
        ]
        .into_iter()
        .flatten()
        .flat_map(|scope| scope.borrow().on_failure.clone())
        .collect(),
        Err(_) => return,
    };
    let deadline = tokio::time::Instant::now() + budget;
    let cut_off = |n: usize| {
        format!(
            "ctx:on_failure handler {n} cut off: this failure's {:.1}s for diagnostics ran out",
            budget.as_secs_f64()
        )
    };
    for (n, f) in handlers.into_iter().enumerate().map(|(i, f)| (i + 1, f)) {
        // A spent budget starts no handler: `timeout_at` polls its future once first, so a quick one would still run.
        let said = if tokio::time::Instant::now() >= deadline {
            cut_off(n)
        } else {
            match tokio::time::timeout_at(deadline, f.call_async::<()>(ctx_ud.clone())).await {
                Ok(Ok(())) => continue,
                Ok(Err(e)) => format!("ctx:on_failure handler {n} raised: {e}"),
                Err(_) => cut_off(n),
            }
        };
        lock(run).logs.push(said);
    }
}

/// What a body that ran to its end came to, read from its run record.
struct Settled {
    outcome: Outcome,
    message: Option<String>,
    assertions: usize,
    advice: Vec<prova_expect::Advice>,
    /// One of its own assertions failed: `failure` is set only by a failed assertion (a matcher, or `expect_all`'s
    /// collected ones), never by a raise.
    own_assertion_failed: bool,
}

fn settled(run: &RunHandle, result: &mlua::Result<()>) -> Settled {
    let r = lock(run);
    let (outcome, message) = if r.skip.is_some() {
        (Outcome::Skipped, r.skip.clone())
    } else if let Err(err) = result {
        (Outcome::Failed, Some(r.failure.clone().unwrap_or_else(|| err.to_string())))
    } else {
        (Outcome::Passed, None)
    };
    let own_assertion_failed = outcome == Outcome::Failed && r.failure.is_some();
    Settled { outcome, message, assertions: r.assertions, advice: r.advice.clone(), own_assertion_failed }
}

/// A test that failed before its body could end (no context, or a bound fired): red with `message`, keeping what
/// its record holds so far, its assertions and its `ctx:log` lines (a test that hung is when they matter most).
fn failed_early(
    item: &PlanItem,
    file: Option<String>,
    message: String,
    duration: Duration,
    run: &RunHandle,
) -> NodeResult {
    let r = lock(run);
    NodeResult {
        advice: Vec::new(),
        logs: r.logs.lines(),
        attachments: r.attachments.clone(),
        path: item.path.clone(),
        tags: item.tags.clone(),
        outcome: Outcome::Failed,
        duration,
        assertions: r.assertions,
        asserted_red: false,
        message: Some(message),
        file,
        line: item.line,
        teardown: false,
        promises: None,
        cause: None,
    }
}

/// Returns the test's own node, plus a `⟶ teardown` node per teardown failure (usually none).
pub(super) async fn run_one(
    lua: &Lua,
    item: &PlanItem,
    state: &Rc<RunState>,
    flow_scope: Option<Rc<RefCell<ScopeState>>>,
) -> Vec<NodeResult> {
    let run = new_run();
    lock(&run).snapshot = snapshot_ctx_for(state, item);
    let test_scope = Rc::new(RefCell::new(ScopeState::default()));
    // The case is delivered both as `t.case` and as the body's second argument, so `fn(t, case)`
    // and `fn(t)` (ignoring the trailing nil) both work.
    let case_arg = item.case.clone().unwrap_or(Value::Nil);
    let ctx = Ctx {
        run: run.clone(),
        state: state.clone(),
        test_scope: test_scope.clone(),
        file_scope: state.file_scope(item.file),
        flow_scope,
        own_scope: ScopeKind::Test,
        case: item.case.clone(),
        topology: false,
        file: Some(item.file),
        fixture: None,
        leaf: Some(item.path.clone()),
    };
    let ctx_ud = match lua.create_userdata(ctx) {
        Ok(ud) => ud,
        // No context, no test: report the failure as this node's result instead of panicking
        // the whole worker — the one honest outcome a broken allocation has.
        Err(e) => {
            let message = format!("cannot create the test context: {e}");
            return vec![failed_early(item, state.file_path_str(item.file), message, std::time::Duration::ZERO, &run)];
        }
    };

    let file = state.file_path_str(item.file);
    let start = state.clock.now_mono();

    let falsifier_error = run_falsifier(item, state, &ctx_ud).await;

    let call = item.body.call_async::<()>((ctx_ud.clone(), case_arg));

    let result = match drive_bounded(call, item, state, &run).await {
        Ok(r) => r,
        Err(exceeded) => {
            // A wedged test is when its diagnostics matter most; a hanging mutant needs none.
            if !falsify_judges(item, state) {
                on_failure(&ctx_ud, &run, on_failure_bound()).await;
            }
            // Teardown still runs after a bound fires — and a wedged test is exactly when a
            // cleanup is most likely to raise, so its errors are reported rather than dropped.
            let errors = teardown_scope(&test_scope).await;
            let message = exceeded.message(falsify_judges(item, state));
            let mut out =
                vec![failed_early(item, file.clone(), message, state.clock.now_mono().saturating_since(start), &run)];
            out.extend(teardown_results(&item.path, errors, file.as_deref(), item.line));
            // RETURNED HERE, never falling through to `invert_for_falsify`
            // (docs/design/lifecycle.md#falsify-bounds-a-hanging-mutant). Under falsify a red body
            // inverts to green, so routing a hang through the ordinary path would turn every
            // non-terminating mutant into the strongest possible green — one that means nothing.
            // The early return used to be the only thing preventing that, incidentally and
            // undocumented; it is now the stated contract, with a proof on it.
            return out;
        }
    };
    let duration = state.clock.now_mono().saturating_since(start);

    let Settled { outcome, message, assertions, advice, own_assertion_failed } = settled(&run, &result);

    let falsifying = falsify_judges(item, state) && (state.planted || item.falsifier.is_some());
    let typed = result.as_ref().err().and_then(super::setup::infra_cause);
    // A failure prova didn't type, whose own message says a disk was full, is the host's: the line opens it.
    let own = message.as_deref().filter(|_| typed.is_none() && outcome == Outcome::Failed);
    let full = own.and_then(crate::disk_full::line);
    let (message, infra) = match (full, message) {
        (Some(line), Some(message)) => {
            let kind = Some(crate::ledger::INFRA_DISK_FULL.to_owned());
            (Some(format!("infra: {line}\n{message}")), Some(crate::ledger::Infra { line, kind }))
        }
        (_, message) => (message, typed),
    };
    // A plant that breaks what the row needs to run (a tool that can't read the workspace), or an environment
    // that went down beside it, turned nothing red: the row failed for a cause that isn't its assertion, so it is
    // never inverted, and its cause stands (E m/55865).
    let unjudged = state.planted && infra.is_some() && outcome == Outcome::Failed;
    // Seen red: the body's own assertion failed, for no cause outside it, with a falsifier that applied cleanly.
    let asserted_red = own_assertion_failed && infra.is_none() && falsifier_error.is_none();
    let inverts = falsifying && !unjudged;
    let (outcome, message) =
        if inverts { invert_for_falsify(outcome, message, falsifier_error) } else { (outcome, message) };
    let cause = infra.filter(|_| outcome == Outcome::Failed && !inverts);
    if outcome == Outcome::Failed && !falsifying {
        on_failure(&ctx_ud, &run, on_failure_bound()).await;
    }
    let (logs, attachments) = {
        let r = lock(&run);
        (r.logs.lines(), r.attachments.clone())
    };

    let errors = teardown_scope(&test_scope).await;

    let mut out = vec![NodeResult {
        path: item.path.clone(),
        tags: item.tags.clone(),
        advice,
        logs,
        attachments,
        outcome,
        duration,
        assertions,
        asserted_red,
        message,
        file: file.clone(),
        line: item.line,
        teardown: false,
        promises: None,
        cause,
    }];
    out.extend(teardown_results(&item.path, errors, file.as_deref(), item.line));
    out
}

/// A flow is one unit: its steps run serially, in order, on one worker, sharing a `flow`-scope
/// instance. Once a step fails, the remaining steps **cascade-skip** (skip, not fail) with the
/// failing step named. A self-`skip` does not cascade — skip is not failure. The flow scope tears
/// down after the last step (each step's `test` scope having already torn down per-step).
pub(super) async fn run_flow(lua: &Lua, steps: &[PlanItem], state: &Rc<RunState>) -> Vec<NodeResult> {
    let flow_scope = Rc::new(RefCell::new(ScopeState::default()));
    let mut results = Vec::with_capacity(steps.len());
    let mut cascade: Option<String> = None;
    // Under falsify, a step past the last named one only meets the defect a named step already met; an unnamed
    // step between two named ones is the later one's setup, so it runs.
    let last_judged = steps.iter().rposition(|s| falsify_judges(s, state));

    for (i, step) in steps.iter().enumerate() {
        if last_judged.is_some_and(|last| i > last) && step.dependency_only && cascade.is_none() {
            cascade = Some("skipped: falsify judges the flow up to the last step it names".to_string());
        }
        if let Some(reason) = &cascade {
            results.push(NodeResult {
                advice: Vec::new(),
                logs: Vec::new(),
                attachments: Vec::new(),
                path: step.path.clone(),
                tags: step.tags.clone(),
                outcome: Outcome::Skipped,
                duration: Duration::ZERO,
                assertions: 0,
                asserted_red: false,
                message: Some(reason.clone()),
                file: state.file_path_str(step.file),
                line: step.line,
                teardown: false,
                promises: None,
                cause: None,
            });
            continue;
        }
        let step_results = run_one(lua, step, state, Some(flow_scope.clone())).await;
        super::setup::flush_console(lua);
        if step_results.iter().any(|r| !r.teardown && r.outcome == Outcome::Failed) {
            let failed = step_name(&step.path);
            cascade = Some(format!("skipped: earlier step {failed:?} failed"));
        }
        results.extend(step_results);
    }

    let errors = teardown_scope(&flow_scope).await;
    let label = steps.first().map(|s| flow_label(&s.path)).unwrap_or("flow").to_string();
    let file = steps.first().and_then(|s| state.file_path_str(s.file));
    results.extend(teardown_results(&label, errors, file.as_deref(), None));
    results
}

/// A flow's own name — the step path minus its trailing step segment.
pub(super) fn flow_label(step_path: &str) -> &str {
    match step_path.rfind(" › ") {
        Some(i) => &step_path[..i],
        None => step_path,
    }
}

/// The last path segment — the step's own name, for the cascade-skip message.
pub(super) fn step_name(path: &str) -> &str {
    path.rsplit(" › ").next().unwrap_or(path)
}

pub(super) async fn run_unit(lua: &Lua, unit: &PlanUnit, state: &Rc<RunState>) -> Vec<NodeResult> {
    let results = match unit {
        PlanUnit::Test(item) => run_one(lua, item, state, None).await,
        PlanUnit::Flow { steps } => run_flow(lua, steps, state).await,
    };
    // What the unit's rows left on a line without its newline is written with them, not with the next.
    super::setup::flush_console(lua);
    results
}

/// The unit-level outcome used for dependency gating: a unit failed if any of its leaf results
/// failed; else passed if any passed; else it was entirely skipped.
pub(super) fn unit_outcome(results: &[NodeResult]) -> Outcome {
    // Teardown leaves are excluded: `depends_on` gates on whether the unit's *work* passed, and a
    // dependent's premise ("the upstream did its job") still holds when only a cleanup raised.
    // Gating on it would cascade-skip a whole subgraph over a leaked container.
    //
    // An open promise (`Outcome::Promised`) gates like a failure: the upstream did NOT do its job — its
    // implementation doesn't exist yet — so a dependent's premise cannot hold. Only the *report*
    // treats an open promise gently; the DAG does not.
    let work = || results.iter().filter(|r| !r.teardown);
    if work().any(|r| matches!(r.outcome, Outcome::Failed | Outcome::Promised)) {
        Outcome::Failed
    } else if work().any(|r| r.outcome == Outcome::Passed) {
        Outcome::Passed
    } else {
        Outcome::Skipped
    }
}

/// Build skipped results for a unit that never ran (a dependency did not pass) — one per reported
/// path (a flow reports one skip per step), so the report stays consistent with a unit that ran.
pub(super) fn skip_leaf(unit: &PlanUnit, reason: &str, state: &RunState) -> Vec<NodeResult> {
    unit.items()
        .into_iter()
        .map(|item| NodeResult {
            advice: Vec::new(),
            logs: Vec::new(),
            attachments: Vec::new(),
            path: item.path.clone(),
            tags: item.tags.clone(),
            outcome: Outcome::Skipped,
            duration: Duration::ZERO,
            assertions: 0,
            asserted_red: false,
            message: Some(reason.to_string()),
            file: state.file_path_str(item.file),
            line: item.line,
            teardown: false,
            promises: None,
            cause: None,
        })
        .collect()
}

/// Build infra-failed results for a unit whose `requires` this host does not meet, under
/// `--requires=strict`: one per reported path, as [`skip_leaf`] makes, each naming the requirement
/// and the node, typed `infra` of kind [`crate::ledger::INFRA_REQUIRES_UNMET`] so a gate holds the
/// head on the host rather than bouncing its author.
pub(super) fn requires_unmet_leaf(unit: &PlanUnit, unmet: &str, state: &RunState) -> Vec<NodeResult> {
    infra_leaf(unit, state, crate::ledger::INFRA_REQUIRES_UNMET, |path| {
        format!("{unmet} for {path:?} (strict: a gate never skips a requirement)")
    })
}

/// Infra-failed results for a unit, one per reported path as [`skip_leaf`] makes, each typed `infra` of `kind` with
/// the line `line` says for its path: the host's failure, never the change's, so a gate holds the head.
fn infra_leaf(unit: &PlanUnit, state: &RunState, kind: &str, line: impl Fn(&str) -> String) -> Vec<NodeResult> {
    unit.items()
        .into_iter()
        .map(|item| {
            let line = line(&item.path);
            NodeResult {
                advice: Vec::new(),
                logs: Vec::new(),
                attachments: Vec::new(),
                path: item.path.clone(),
                tags: item.tags.clone(),
                outcome: Outcome::Failed,
                duration: Duration::ZERO,
                assertions: 0,
                asserted_red: false,
                message: Some(format!("infra: {line}")),
                file: state.file_path_str(item.file),
                line: item.line,
                teardown: false,
                promises: None,
                cause: Some(crate::ledger::Infra { line, kind: Some(kind.to_string()) }),
            }
        })
        .collect()
}

/// A skipped leaf's results. When this host answered no to its `requires` and that is why it skips (a precondition
/// skip), each reported path's `RequiresUnmet` goes first, before its `NodeFinished`.
fn emit_skipped(reporter: &mut dyn Reporter, summary: &mut Summary, leaf: &Leaf, results: &[NodeResult]) {
    if let (Some(requires), Some(_)) = (&leaf.gated_by, &leaf.precondition_skip) {
        for r in results {
            reporter.event(&Event::RequiresUnmet { path: &r.path, requires });
        }
    }
    emit_finished(reporter, summary, results);
}

pub(super) fn emit_finished(reporter: &mut dyn Reporter, summary: &mut Summary, results: &[NodeResult]) {
    for result in results {
        summary.tally(result.outcome);
        for a in &result.advice {
            reporter.event(&Event::Advised { path: &result.path, family: &a.family, was: a.was, now: a.now });
        }
        if !result.logs.is_empty() {
            reporter.event(&Event::Logged { path: &result.path, lines: &result.logs });
        }
        for (name, file) in &result.attachments {
            reporter.event(&Event::Attached { path: &result.path, name, file });
        }
        reporter.event(&Event::NodeFinished {
            path: &result.path,
            outcome: result.outcome,
            duration: result.duration,
            assertions: result.assertions,
            asserted_red: result.asserted_red,
            message: result.message.as_deref(),
            file: result.file.as_deref(),
            line: result.line,
            promise_reason: result.promises.as_deref(),
            infra: result.cause.as_ref(),
            tags: &result.tags,
        });
    }
}

/// A readers-writer accounting table over lock tokens — the within-run half of `locks`. Per
/// token it tracks how many shared (reader) and exclusive (writer) holds are live. A reader may
/// acquire when there is no writer; a writer only when there is neither. Acquisition is
/// all-or-nothing per leaf (nothing is held until everything can be), so no leaf ever
/// holds-and-waits — hence no deadlock.
///
/// The cross-instance half: every non-run-scoped token is ALSO held as a file lock — `LOCK_SH`
/// for readers, `LOCK_EX` for writers, `flock(2)` so the kernel releases it the instant the
/// process dies (crash-safe, no daemon, no stale-lock reaping). Package scope keys the file
/// under the package's `var/locks/`, so every prova instance at this home shares one namespace
/// — `-j`, a second agent, CI on the same box; machine scope keys it under the OS temp dir so
/// the rule spans repos. One process holds ONE descriptor per token while any of its leaves
/// hold the token; the in-run table arbitrates between this run's own leaves.
#[derive(Default)]
pub(super) struct ResourceTable {
    pub(super) holders: HashMap<String, (u32, u32)>, // token -> (shared, exclusive)
    /// The cross-instance holds: token -> (hold, leaves holding it here). Dropping the `Hold`
    /// releases the flock and takes this process's holder record with it.
    files: HashMap<String, (crate::locks::Hold, u32)>,
    /// Tokens whose lock file could not even be opened — degraded to run-scoped, warned ONCE
    /// (visible, never silent: a cross-instance rule that quietly stopped holding is the
    /// loophole this mechanism exists to close).
    degraded: std::collections::HashSet<String>,
}

impl ResourceTable {
    fn can_acquire(&self, reqs: &[ResourceReq]) -> bool {
        reqs.iter().all(|r| {
            let (shared, exclusive) = self.holders.get(&r.token).copied().unwrap_or((0, 0));
            if r.shared {
                exclusive == 0
            } else {
                shared == 0 && exclusive == 0
            }
        })
    }

    /// The whole gate, all-or-nothing: the in-run table first, then a non-blocking `flock` per
    /// token this process does not already hold. Any refusal rolls back the descriptors taken
    /// this attempt and reports false — the leaf stays queued and the scheduler tries again on
    /// the next tick, so a hold in another prova instance simply delays the leaf, never fails it.
    fn try_acquire(&mut self, reqs: &[ResourceReq], project_dir: Option<&std::path::Path>) -> bool {
        if !self.can_acquire(reqs) {
            return false;
        }
        let mut taken: Vec<String> = Vec::new();
        for r in reqs {
            if self.files.contains_key(&r.token) || self.degraded.contains(&r.token) {
                continue; // this process already holds the flock (mode arbitration is the table's)
            }
            match crate::locks::try_hold(&r.token, r.shared, r.machine, project_dir) {
                Ok(Some(held)) => {
                    self.files.insert(r.token.clone(), (held, 0));
                    taken.push(r.token.clone());
                }
                Ok(None) if crate::locks::lock_path(&r.token, r.machine, project_dir).is_none() => {
                    // A reserved run-scoped token — the in-run table alone arbitrates it.
                }
                Ok(None) => {
                    // Held by another prova instance — roll back this attempt entirely.
                    for tok in taken {
                        self.files.remove(&tok);
                    }
                    return false;
                }
                Err(e) => {
                    crate::errln!(
                        "prova: lock {:?}: {e} — holding within this run only (visible \
                         degradation, never silent)",
                        r.token
                    );
                    self.degraded.insert(r.token.clone());
                }
            }
        }
        for r in reqs {
            let entry = self.holders.entry(r.token.clone()).or_insert((0, 0));
            if r.shared {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
            if let Some(hold) = self.files.get_mut(&r.token) {
                hold.1 += 1;
            }
        }
        true
    }

    fn release(&mut self, reqs: &[ResourceReq]) {
        for r in reqs {
            if let Some(entry) = self.holders.get_mut(&r.token) {
                if r.shared {
                    entry.0 = entry.0.saturating_sub(1);
                } else {
                    entry.1 = entry.1.saturating_sub(1);
                }
            }
            if let Some(hold) = self.files.get_mut(&r.token) {
                hold.1 = hold.1.saturating_sub(1);
                if hold.1 == 0 {
                    self.files.remove(&r.token); // drop the descriptor — the kernel releases the flock
                }
            }
        }
    }
}

/// The idle-but-blocked tick: with nothing in flight, is some leaf runnable except for a lock?
/// True means sleep-and-retry — and with nothing running, no leaf of THIS run can be holding
/// anything, so the refusal is another prova instance's hold and the round is a genuine stall
/// (docs/design/agent-ergonomics.md#narrate-lock-waits). The per-leaf `Kind::Waiting` activity
/// below is what says so on screen; this only decides whether to keep waiting and bill the round.
fn stalled_on_lock(leaves: &[Leaf], started: &[bool], outcome: &[Option<Outcome>]) -> bool {
    (0..leaves.len()).any(|i| {
        !started[i] && outcome[i].is_none() && leaves[i].deps.iter().all(|&d| outcome[d] == Some(Outcome::Passed))
    })
}

/// Refuse, BEFORE scheduling, a run that could only deadlock
/// (docs/design/agent-ergonomics.md#a-lock-wrapper-can-wait-on-its-own-parent).
///
/// An ancestor holding a token for reading while a leaf here needs to write it is a guaranteed
/// deadlock — the holder is waiting for us — and neither acquire-time exit is honest about it:
/// returning "unavailable" queues the leaf forever, and returning an error lands in
/// `ResourceTable`'s degradation arm, which runs the leaf with in-run-only locking and silently
/// drops the exclusion the author asked for. Saying so up front neither hangs nor lies.
fn ancestor_upgrade_refusal(leaves: &[Leaf], config: &RunConfig) -> Option<String> {
    leaves.iter().flat_map(|leaf| leaf.reqs.iter()).find_map(|r| {
        crate::locks::ancestor_upgrade_refusal(&r.token, r.shared, r.machine, config.project_dir.as_deref())
    })
}

/// Say that this leaf is queued on a lock, once, and let the activity report the duration when it
/// finally acquires (docs/design/agent-ergonomics.md#narrate-lock-waits).
///
/// Names the holder, because the two refusals have different cures: `can_acquire` failing means
/// this run's own scheduler is serializing declared holders (the house rule working), while a
/// refusal that survives it is another prova instance's flock — a sibling invocation, an agent, a
/// CI step on the same box.
fn announce_queued(
    leaf: &Leaf,
    slot: &mut Option<crate::progress::Activity>,
    resources: &ResourceTable,
    config: &RunConfig,
) {
    if slot.is_some() {
        return;
    }
    let tokens: Vec<&str> = leaf.reqs.iter().map(|r| r.token.as_str()).collect();
    let holder = holder_of(leaf, resources, config);
    *slot = Some(crate::progress::start(
        config.progress(),
        crate::progress::Kind::Waiting,
        format!("lock(s) {} ({holder}) — {} is queued", tokens.join(", "), unit_name(leaf)),
    ));
}

/// Who holds what `leaf` waits for, by name. NAME the holder rather than asserting a category. "held by another prova
/// instance" was true whatever the truth was, and the day it was wrong it cost 22 minutes with the answer — the waiter's
/// own parent — sitting in a record beside the lock file
/// (docs/design/agent-ergonomics.md#a-lock-wrapper-can-wait-on-its-own-parent).
fn holder_of(leaf: &Leaf, resources: &ResourceTable, config: &RunConfig) -> String {
    if resources.can_acquire(&leaf.reqs) {
        leaf.reqs
            .iter()
            .find_map(|r| {
                let path = crate::locks::lock_path(&r.token, r.machine, config.project_dir.as_deref())?;
                Some(crate::locks::holder::describe_holders(&path))
            })
            .unwrap_or_else(|| "held by another prova instance".to_string())
    } else {
        "held by this run".to_string()
    }
}

/// Build infra-failed results for a unit whose locks another process held past the wait's bound, typed
/// [`crate::ledger::INFRA_LOCK_WAIT_PASSED`] and naming the tokens, the bound and the holder (house rule 4: the bound
/// passing is said, never a hang).
fn lock_wait_passed_leaf(unit: &PlanUnit, line: &str, state: &RunState) -> Vec<NodeResult> {
    infra_leaf(unit, state, crate::ledger::INFRA_LOCK_WAIT_PASSED, |path| format!("{line}, for {path:?}"))
}

/// How long a run has sat idle on another process's hold, against the one lock-wait policy (house rule 4).
#[derive(Default)]
struct LockWait {
    policy: crate::locks::WaitPolicy,
    stalled: Duration,
}

impl LockWait {
    /// One idle round, slept and banked: nothing of ours is running, so it is wall time the run LOST to a holder
    /// elsewhere — the only kind of wait worth banking as `run.lock_wait_ms`. The bound, once the stall reaches it (and
    /// the stall starts over), else `None`.
    async fn idle_round(&mut self) -> Option<Duration> {
        let round = Duration::from_millis(50);
        tokio::time::sleep(round).await;
        crate::locks::record_stall(round);
        self.stalled += round;
        let bound = self.policy.bound.filter(|bound| self.stalled >= *bound)?;
        self.stalled = Duration::ZERO;
        Some(bound)
    }
}

/// The leaves still waiting on another process's hold when the wait's bound passes, and what a give-up reads.
struct Waits<'a> {
    leaves: &'a [Leaf],
    resources: &'a ResourceTable,
    config: &'a RunConfig,
    state: &'a RunState,
    bound: Duration,
}

impl Waits<'_> {
    /// Fail every leaf still refused (its deps passed, not started) as infra naming its tokens, the bound and its
    /// holder, ending its queued activity.
    fn give_up(
        &self,
        started: &mut [bool],
        outcome: &mut [Option<Outcome>],
        queued: &mut [Option<crate::progress::Activity>],
        reporter: &mut dyn Reporter,
        summary: &mut Summary,
    ) {
        for i in 0..self.leaves.len() {
            let leaf = &self.leaves[i];
            if started[i] || outcome[i].is_some() || !leaf.deps.iter().all(|&d| outcome[d] == Some(Outcome::Passed)) {
                continue;
            }
            let tokens: Vec<&str> = leaf.reqs.iter().map(|r| r.token.as_str()).collect();
            let line = format!(
                "lock(s) {} held past the wait's bound of {} ({}): raise or remove it with PROVA_LOCK_WAIT_TIMEOUT (0 \
                 waits forever), or end the holder",
                tokens.join(", "),
                humantime::format_duration(self.bound),
                holder_of(leaf, self.resources, self.config)
            );
            if let Some(activity) = queued[i].take() {
                activity.done();
            }
            let results = lock_wait_passed_leaf(&leaf.unit, &line, self.state);
            for path in leaf.unit.leaf_paths() {
                reporter.event(&Event::NodeStarted { path });
            }
            emit_finished(reporter, summary, &results);
            outcome[i] = Some(Outcome::Failed);
            started[i] = true;
        }
    }
}

/// Dependency- and resource-aware scheduler. A leaf runs once all its dependency leaves have
/// **passed** *and* its declared resources can be acquired (readers-writer); if any dependency
/// failed or was skipped, the leaf cascade-skips (transitively). Independent, resource-compatible
/// leaves run concurrently up to `config.concurrency`; with the default of 1 this is
/// definition-order sequential and resource declarations are inert.
pub(super) async fn run_plan(
    lua: &Lua,
    plan: &Plan,
    state: &Rc<RunState>,
    config: &RunConfig,
    reporter: &mut dyn Reporter,
    summary: &mut Summary,
) {
    let leaves = &plan.leaves;
    let n = leaves.len();
    let concurrency = config.concurrency.max(1);
    // One activity per QUEUED leaf, from its first refusal to its acquisition, so the duration it
    // waited is reported the way every other pause is (docs/design/agent-ergonomics.md#narrate-lock-waits).
    // Per-leaf rather than per-run on purpose: a wait overlapped with other work used to be narrated
    // nowhere, and "the run is busy" and "this leaf is blocked" are different facts — the second is
    // the one that makes a queued conduct read as a slow one. The progress threshold drops the
    // trivial ones, so ordinary in-run serialization stays quiet.
    let mut queued: Vec<Option<crate::progress::Activity>> = (0..n).map(|_| None).collect();
    let mut outcome: Vec<Option<Outcome>> = vec![None; n];
    let mut started = vec![false; n];
    let mut resources = ResourceTable::default();
    if let Some(why) = ancestor_upgrade_refusal(leaves, config) {
        crate::errln!("prova: {why}");
        summary.failed += 1;
        return;
    }
    let mut in_flight = futures::stream::FuturesUnordered::new();
    let mut lock_wait = LockWait::default();

    loop {
        // Skip to a fixpoint: a leaf is skipped without running when it has an unmet `requires`
        // (a precondition skip, independent of deps) or all its deps are resolved but not all passed
        // (a cascade skip). Looping catches transitive skips in one pass.
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..n {
                if started[i] || outcome[i].is_some() {
                    continue;
                }
                // Under `--requires=strict` (a gate's mode) an unmet `requires` is the host's infra
                // failure, never the skip a person's host makes of it: a skip reads as a pass.
                if let (RequiresMode::Strict, Some(unmet)) = (config.requires, &leaves[i].unmet_requires) {
                    let results = requires_unmet_leaf(&leaves[i].unit, unmet, state);
                    for path in leaves[i].unit.leaf_paths() {
                        reporter.event(&Event::NodeStarted { path });
                    }
                    emit_finished(reporter, summary, &results);
                    outcome[i] = Some(Outcome::Failed);
                    started[i] = true;
                    changed = true;
                    continue;
                }
                let reason =
                    if let Some(reason) = &leaves[i].precondition_skip {
                        Some(reason.clone())
                    } else if !leaves[i].deps.iter().all(|&d| outcome[d].is_some()) {
                        None // deps not all resolved yet — decide later
                    } else {
                        leaves[i].deps.iter().find(|&&d| outcome[d] != Some(Outcome::Passed)).map(|&blocker| {
                            format!("skipped: dependency {:?} did not pass", unit_name(&leaves[blocker]))
                        })
                    };
                if let Some(reason) = reason {
                    let results = skip_leaf(&leaves[i].unit, &reason, state);
                    for path in leaves[i].unit.leaf_paths() {
                        reporter.event(&Event::NodeStarted { path });
                    }
                    emit_skipped(reporter, summary, &leaves[i], &results);
                    outcome[i] = Some(Outcome::Skipped);
                    started[i] = true;
                    changed = true;
                }
            }
        }

        // Launch runnable leaves — all deps passed and resources acquirable — up to the concurrency
        // limit. A resource-blocked leaf is left for a later round (a completion frees its holds).
        for i in 0..n {
            if in_flight.len() >= concurrency {
                break;
            }
            if started[i] || outcome[i].is_some() {
                continue;
            }
            if !leaves[i].deps.iter().all(|&d| outcome[d] == Some(Outcome::Passed)) {
                continue;
            }
            if !resources.try_acquire(&leaves[i].reqs, config.project_dir.as_deref()) {
                announce_queued(&leaves[i], &mut queued[i], &resources, config);
                continue;
            }
            // Reports how long this leaf sat in the queue: `waiting for lock(s) cargo … — 651.2s`.
            if let Some(activity) = queued[i].take() {
                activity.done();
            }
            started[i] = true;
            for path in leaves[i].unit.leaf_paths() {
                reporter.event(&Event::NodeStarted { path });
            }
            in_flight.push(async move { (i, run_unit(lua, &leaves[i].unit, state).await) });
        }

        if in_flight.is_empty() {
            // Nothing running and nothing became ready. Before cross-instance locks that meant
            // "all leaves resolved" — an in-run block always implied something in flight to wait
            // on. A lock held by ANOTHER prova instance breaks that implication: a leaf can be
            // runnable-but-refused with this run fully idle, and it must wait for the other
            // instance, not be silently dropped.
            if stalled_on_lock(leaves, &started, &outcome) {
                if let Some(bound) = lock_wait.idle_round().await {
                    let waits = Waits { leaves, resources: &resources, config, state, bound };
                    waits.give_up(&mut started, &mut outcome, &mut queued, reporter, summary);
                }
                continue;
            }
            break; // all leaves resolved (or cascade-skipping on failed deps below)
        }

        let Some((i, mut results)) = in_flight.next().await else {
            break; // checked non-empty above; an exhausted stream means all leaves resolved
        };
        resources.release(&leaves[i].reqs);
        // A promises-flagged leaf's results are inverted BEFORE gating and reporting: red → open promise
        // (or a real failure under --due), green → "graduate it". Gating sees the
        // post-inversion truth, so a dependent of an open promise still cascade-skips.
        if let Some(reason) = &leaves[i].promises {
            apply_spec_inversion(&mut results, reason, config.due);
        }
        outcome[i] = Some(unit_outcome(&results));
        emit_finished(reporter, summary, &results);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(path: &str, outcome: Outcome, teardown: bool) -> NodeResult {
        NodeResult {
            advice: Vec::new(),
            logs: Vec::new(),
            attachments: Vec::new(),
            path: path.to_string(),
            tags: Vec::new(),
            outcome,
            duration: std::time::Duration::ZERO,
            assertions: 0,
            asserted_red: false,
            message: None,
            file: None,
            line: None,
            teardown,
            promises: None,
            cause: None,
        }
    }

    /// Path arithmetic for the cascade-skip messages: a flow's label is its path minus the step,
    /// and a step's name is the last segment.
    #[test]
    fn flow_paths_split_on_the_separator() {
        assert_eq!(flow_label("suite › flow › step one"), "suite › flow");
        assert_eq!(flow_label("bare"), "bare");
        assert_eq!(step_name("suite › flow › step one"), "step one");
        assert_eq!(step_name("bare"), "bare");
    }

    /// The dependency gate's verdict: teardown leaves never gate (a leaked container must not
    /// cascade-skip a subgraph), and an open promise gates like a failure — the upstream's
    /// implementation does not exist, so a dependent's premise cannot hold.
    #[test]
    fn unit_outcome_gates_on_work_not_cleanup() {
        assert_eq!(unit_outcome(&[node("a", Outcome::Passed, false)]), Outcome::Passed);
        assert_eq!(
            unit_outcome(&[node("a", Outcome::Passed, false), node("a ⟶ teardown", Outcome::Failed, true)]),
            Outcome::Passed,
            "a raising cleanup does not fail the unit's work"
        );
        assert_eq!(
            unit_outcome(&[node("a", Outcome::Promised, false)]),
            Outcome::Failed,
            "an open promise gates like a failure"
        );
        assert_eq!(unit_outcome(&[node("a", Outcome::Skipped, false)]), Outcome::Skipped);
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::{bounds, FALSIFY_IDLE_DEFAULT, PLANT_WALL_DEFAULT};
    use std::time::Duration;

    /// House rule 4: a planted run is never unbounded. With nothing declared it takes the plant's wall, never
    /// falsify's idle bound (a conduct asserts nothing while it builds).
    #[test]
    fn a_planted_leaf_with_no_bound_declared_takes_the_plant_wall() {
        assert_eq!(bounds((None, None, None), (true, true)), (Some(PLANT_WALL_DEFAULT), None));
    }

    #[test]
    fn a_declared_bound_wins_over_the_plant_default() {
        let five = Some(Duration::from_secs(5));
        assert_eq!(bounds((None, five, None), (true, true)).0, five, "the leaf's own timeout");
        assert_eq!(bounds((five, Some(Duration::from_secs(9)), None), (true, true)).0, five, "--timeout overrides");
    }

    #[test]
    fn falsify_without_a_plant_keeps_its_idle_default_and_no_wall() {
        assert_eq!(bounds((None, None, None), (true, false)), (None, Some(FALSIFY_IDLE_DEFAULT)));
        assert_eq!(bounds((None, None, None), (false, false)), (None, None), "an ordinary run is as before");
    }
}
