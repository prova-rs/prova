//! The seen account's host (prova_core::seen holds the rule): read the flake ledger's seen rows, plan this run's
//! change, append it in one write, and hand the run what it says.

/// Settle this run's leaves into the seen account. A run with no home, or one admission refused, keeps nothing and
/// says nothing; a ledger that cannot be read or written is said once and costs only the note.
pub(crate) fn settle(
    home: Option<&crate::home::Home>,
    ran: &[prova_core::seen::Ran],
    judging_mutants: bool,
    run_id: &str,
    clock: &prova_clock::Clock,
) -> prova_core::seen::Plan {
    let Some(h) = home else { return Default::default() };
    if ran.is_empty() || prova_core::admission_refused() || crate::var::dir(h).is_err() {
        return Default::default();
    }
    let store = crate::var::state(h, clock);
    let ledger = store.location(prova_core::StateKind::Flakes);
    let prior = match store.read_log(prova_core::StateKind::Flakes) {
        Ok(bytes) => prova_core::ledger::FlakeLedger::read(&String::from_utf8_lossy(&bytes)).seen,
        Err(e) => {
            prova_core::errln!("prova: the flake ledger {ledger} could not be read, so seen-red is not said ({e})");
            return Default::default();
        }
    };
    let ran = mark_changed(h, &prior, ran);
    let plan = prova_core::seen::plan_judging(
        &prior,
        &ran,
        judging_mutants,
        prova_core::ledger::FLAKE_SCHEMA,
        run_id,
        &stamp(clock),
    );
    if let Err(e) = prova_core::ledger::append_seen(store.as_ref(), &plan.rows) {
        prova_core::errln!("prova: the flake ledger {ledger} could not be written, so seen-red is not kept ({e})");
    }
    plan
}

/// `ran`, each leaf marked `changed` when the branch adds it: its file changed since the branch left the default
/// branch (crate::tree::branch, the one reader of that), committed or not, and its name is new to that file
/// (prova_core::seen::added), so a sibling of an edited test is not owed a red. Asked only when it can matter: the
/// ledger is kept and some leaf passed unseen. A gate ([`gate`]), a home with no repository, or one whose branch
/// can't be read (said once) marks nothing: a home that can't tell what is being written adopts.
fn mark_changed(
    home: &crate::home::Home,
    prior: &std::collections::BTreeMap<String, prova_core::seen::Seen>,
    ran: &[prova_core::seen::Ran],
) -> Vec<prova_core::seen::Ran> {
    let mut ran = ran.to_vec();
    let unseen = |r: &prova_core::seen::Ran| r.passed && !prior.contains_key(&r.test);
    if prior.is_empty() || !ran.iter().any(unseen) || gate() || crate::tree::repo_root(&home.dir).is_none() {
        return ran;
    }
    let branch = match crate::tree::branch(&home.dir) {
        Ok(b) => b,
        Err(why) => {
            prova_core::errln!("seen-red: branch paths unread ({why}), so tests first seen here are adopted");
            return ran;
        }
    };
    let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let root = canon(&branch.root);
    let changed: std::collections::BTreeSet<&str> = branch.paths.iter().map(String::as_str).collect();
    // Each changed file read once, as it is now and as the base holds it.
    let mut texts: std::collections::BTreeMap<String, Option<(String, Option<String>)>> = Default::default();
    for r in ran.iter_mut().filter(|r| r.passed && !prior.contains_key(&r.test)) {
        let Some(file) = r.file.as_deref() else { continue };
        let Some(rel) =
            canon(std::path::Path::new(file)).strip_prefix(&root).ok().map(|p| p.to_string_lossy().replace('\\', "/"))
        else {
            continue;
        };
        if !changed.contains(rel.as_str()) {
            continue;
        }
        let text = texts
            .entry(rel.clone())
            .or_insert_with(|| std::fs::read_to_string(file).ok().map(|now| (now, branch.base_text(&rel))));
        r.changed = text.as_ref().is_some_and(|(now, base)| prova_core::seen::added(&r.test, now, base.as_deref()));
    }
    ran
}

/// This run is a gate's (`CI` set, as CI services set it and a gate can): it adopts every first sight, since a
/// gate's checkout is never where a test is written; the author's home ledger judges that. A prova a proof drives
/// inherits its run's `CI`, so only a top-level run reads it.
fn gate() -> bool {
    let top = prova_core::run_depth() == 0;
    top && std::env::var("CI").is_ok_and(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false"))
}

/// The run's end, as a seen row stamps it.
fn stamp(clock: &prova_clock::Clock) -> String {
    let nanos = u64::try_from(clock.now_wall().unix_nanos()).unwrap_or(0);
    humantime::format_rfc3339_seconds(std::time::UNIX_EPOCH + std::time::Duration::from_nanos(nanos)).to_string()
}

/// What a first green asks (docs/design/agent-ergonomics.md#first-green), the CLI's and the MCP answer's one wording.
pub(crate) const FIRST_GREEN_ASKS: &str = "seen red, now green for the first time: what broken system would still \
     pass it? Give it a `falsified_by` that breaks the system that way and run `prova tests falsify` (prova learn effect)";

/// Each test green for the first time since it was seen red, asked once: a note, never a failure.
pub(crate) fn say_first_green(plan: &prova_core::seen::Plan) {
    if plan.first_green.is_empty() {
        return;
    }
    let n = plan.first_green.len();
    let plural = if n == 1 { "" } else { "s" };
    prova_core::errln!("first-green: {n} test{plural} {FIRST_GREEN_ASKS}:");
    for path in &plan.first_green {
        prova_core::errln!("  {path}");
    }
}

/// The adoption line: a fresh ledger (a new home, a CI checkout) adopted the tests this run found.
pub(crate) fn say_adopted(plan: &prova_core::seen::Plan) {
    if let Some(n) = plan.adopted_fresh {
        let plural = if n == 1 { "" } else { "s" };
        prova_core::errln!("seen-red: adopted {n} test{plural} on a fresh ledger (a new home or checkout)");
    }
}

/// How a run ends on the tests it ran that were never seen red (docs/design/agent-ergonomics.md#never-seen-red):
/// `None` when it says nothing of them, else whether they fail it.
pub(crate) fn judge(never: &[String], judging_mutants: bool, green: bool, warn: bool) -> Option<bool> {
    if never.is_empty() || judging_mutants {
        return None;
    }
    Some(green && !warn)
}

/// The run's end on its tests never seen red (docs/design/agent-ergonomics.md#never-seen-red): said, and whether
/// they fail it. A falsify or plant run judges mutants, so its passes are no test's own and it says nothing of them.
pub(crate) fn conclude(plan: &prova_core::seen::Plan, judging_mutants: bool, green: bool, warn: bool) -> bool {
    match judge(&plan.never_seen_red, judging_mutants, green, warn) {
        Some(fails) => {
            tell(&plan.never_seen_red, fails);
            fails
        }
        None => false,
    }
}

/// Each test never seen red, and how to see it red: as the run's failure, or under `--never-seen-red=warn` (or a
/// run red for its own reasons) as a note.
pub(crate) fn tell(never: &[String], fails: bool) {
    let n = never.len();
    let plural = if n == 1 { "" } else { "s" };
    if fails {
        prova_core::errln!(
            "prova: {n} test{plural} never seen red, so never shown to catch a broken system: this fails the run. \
             Give each a `falsified_by` that breaks what it asserts and run `prova tests falsify`, or see it fail \
             before the change that makes it pass (prova learn effect; --never-seen-red=warn reports without failing):"
        );
    } else {
        prova_core::errln!(
            "seen-red: {n} test{plural} never seen red, so never shown to catch a broken system \
             (prova tests falsify; prova learn effect):"
        );
    }
    for path in never {
        prova_core::errln!("  {path}");
    }
}
