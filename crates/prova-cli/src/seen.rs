//! The seen account's host (prova_core::seen holds the rule): read the flake ledger's seen rows, plan this run's
//! change, append it in one write, and hand the run what it says.

/// Settle this run's leaves into the seen account. A run with no home, or one admission refused, keeps nothing and
/// says nothing; a ledger that cannot be read or written is said once and costs only the note.
pub(crate) fn settle(
    home: Option<&crate::home::Home>,
    ran: &[prova_core::seen::Ran],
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
    let plan = prova_core::seen::plan(&prior, ran, prova_core::ledger::FLAKE_SCHEMA, run_id, &stamp(clock));
    if let Err(e) = prova_core::ledger::append_seen(store.as_ref(), &plan.rows) {
        prova_core::errln!("prova: the flake ledger {ledger} could not be written, so seen-red is not kept ({e})");
    }
    plan
}

/// The run's end, as a seen row stamps it.
fn stamp(clock: &prova_clock::Clock) -> String {
    let nanos = u64::try_from(clock.now_wall().unix_nanos()).unwrap_or(0);
    humantime::format_rfc3339_seconds(std::time::UNIX_EPOCH + std::time::Duration::from_nanos(nanos)).to_string()
}

/// The console note: never a verdict, so it goes to stderr beside the summary and changes no exit.
pub(crate) fn say(plan: &prova_core::seen::Plan) {
    if let Some(n) = plan.adopted_fresh {
        let plural = if n == 1 { "" } else { "s" };
        prova_core::errln!("seen-red: adopted {n} test{plural} on a fresh ledger (a new home or checkout)");
    }
    let never = &plan.never_seen_red;
    if never.is_empty() {
        return;
    }
    const SHOWN: usize = 5;
    let plural = if never.len() == 1 { "" } else { "s" };
    prova_core::errln!(
        "seen-red: {} test{plural} never seen red, so never shown to catch a broken system \
         (prova tests falsify; prova learn effect):",
        never.len()
    );
    for path in never.iter().take(SHOWN) {
        prova_core::errln!("  {path}");
    }
    if never.len() > SHOWN {
        prova_core::errln!("  … and {} more in .prova/var/last-run.json (never_seen_red)", never.len() - SHOWN);
    }
}
