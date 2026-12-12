//! Reminders: what each suite declares with `prova.remind`, and each condition judged on the run's account.

use super::*;

/// Runs during the same invocation as the proofs — conditions evaluate in RUNS, and query verbs
/// only ever read what this recorded — but in its own phase and its own per-suite Lua states,
/// because reminder closures are `!Send` and the worker states that collected them are gone by the
/// time the whole-run account (which ledger conditions observe) is known. Re-loading is the same
/// collection `--list` performs; bodies never execute.
///
/// One pass, declaration order, no fixpoint: a condition receives the run's [`ReminderAccount`]
/// and nothing about other reminders. Best-effort per suite — a suite that fails to load already
/// failed the run itself, so the pass skips it rather than failing twice.
pub fn evaluate_reminders(
    suites: &[crate::suite::Suite],
    config: &RunConfig,
    account: &ReminderAccount,
) -> Vec<ReminderOutcome> {
    let mut out = Vec::new();
    for suite in suites {
        let Ok((lua, col)) = load_suite_collection(suite, config) else { continue };
        let (defs, file_paths) = {
            let mut c = col.borrow_mut();
            (std::mem::take(&mut c.reminders), c.file_paths.clone())
        };
        if defs.is_empty() {
            continue;
        }
        let Ok(rt) = new_runtime() else { continue };
        block_on_local(&rt, async {
            for def in defs {
                let file = file_paths
                    .get(def.file)
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(|p| p.to_string_lossy().into_owned());
                let state = evaluate_reminder(&lua, &def, config, account).await;
                out.push(ReminderOutcome {
                    name: def.name,
                    message: def.message,
                    tags: def.tags,
                    file,
                    line: def.line,
                    state,
                });
            }
        });
    }
    out
}

/// Collect every declared `prova.remind` — name, message, tags, file, line — WITHOUT evaluating
/// its condition. The rows `prova reminders` shows before a run has produced states: loading is the
/// same collection `--list` performs (bodies never execute), and no condition runs, so it works with
/// no record at all. A run then fills each row's state in.
pub fn collect_reminders(suites: &[crate::suite::Suite], config: &RunConfig) -> Vec<ReminderListing> {
    let mut out = Vec::new();
    for suite in suites {
        let Ok((_lua, col)) = load_suite_collection(suite, config) else { continue };
        let (defs, file_paths) = {
            let mut c = col.borrow_mut();
            (std::mem::take(&mut c.reminders), c.file_paths.clone())
        };
        for def in defs {
            let file = file_paths
                .get(def.file)
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().into_owned());
            // The one selector grammar narrows this lane like every lane
            // (docs/design/reminders.md#reminders-selectors-narrow): `-k` is a substring over the
            // name and declaring file, `--node` the exact address, `--tags` the reminder's tags.
            let selected = config.selection.selects_reminder(&def.name, file.as_deref(), &def.tags);
            if !selected {
                continue;
            }
            out.push(ReminderListing { name: def.name, message: def.message, tags: def.tags, file, line: def.line });
        }
    }
    out
}

/// The `account.specs` rows a reminder condition composes draw-down policies over: every anchor
/// as `{ address, kind, recorded?, due?, props }`. Blessed keys are flattened onto the row; the
/// full map rides as `props`, so a custom key can never shadow `address`/`kind`.
fn specs_view(lua: &Lua, specs: &[crate::model::SpecItem]) -> mlua::Result<Table> {
    let list = lua.create_table()?;
    for (i, o) in specs.iter().enumerate() {
        let row = lua.create_table()?;
        row.set("address", o.address.as_str())?;
        row.set("kind", o.kind.as_str())?;
        for key in ["recorded", "due"] {
            if let Some(v) = o.props.get(key) {
                row.set(key, v.as_str())?;
            }
        }
        let props = lua.create_table()?;
        for (k, v) in &o.props {
            props.set(k.as_str(), v.as_str())?;
        }
        row.set("props", props)?;
        list.set(i + 1, row)?;
    }
    Ok(list)
}

/// Evaluate one reminder's condition against the run's account.
///
/// The mapping is the whole contract: a falsy return is `Watching`; a truthy return is `Due`,
/// with a string return carrying the condition's own "why" (what the world did); an unmet
/// `requires` or a raise is `Unevaluated` with the reason — never `Watching`, because a watcher
/// that could not look must stay visibly disarmed.
/// Build the read-only account view a `when` condition receives — fresh per condition, so a
/// condition that mutates its copy cannot leak the mutation into a later one, and carrying NO
/// reminder state (reminders cannot observe reminders). Errors are one string; the caller turns
/// it into `Unevaluated` exactly once.
fn build_account_view(lua: &Lua, account: &ReminderAccount) -> Result<Table, String> {
    let err = |e: mlua::Error| format!("could not build the account view: {e}");
    let acct = lua.create_table().map_err(err)?;
    for (key, value) in [
        ("passed", account.passed),
        ("failed", account.failed),
        ("skipped", account.skipped),
        ("promised", account.promised),
        ("owed", account.owed),
    ] {
        acct.set(key, value).map_err(err)?;
    }
    // The timing surface (docs/design/reminders.md#duration-drift-is-attention): this run's wall
    // time, what it recorded, and what was deliberately banked — so a drift policy is a one-line
    // condition and slowness stays attention rather than an engine constant.
    acct.set("duration_ms", account.duration_ms).map_err(err)?;
    let baselines = lua.create_table().map_err(err)?;
    for (name, value) in &account.baselines {
        baselines.set(name.as_str(), *value).map_err(err)?;
    }
    acct.set("baselines", baselines).map_err(err)?;
    // The run's measurements, name -> value, so a condition can read the same scalar a ratchet
    // gates on ("this file is at 480/500").
    let measurements = lua.create_table().map_err(err)?;
    for (name, value) in &account.measurements {
        measurements.set(name.as_str(), *value).map_err(err)?;
    }
    acct.set("measurements", measurements).map_err(err)?;
    // The run's spec items, so a draw-down condition can compose over their properties --
    // `date.days_since(o.recorded)` for the sliding window, `date.past(o.due)` for a hard
    // deadline, `o.props.<key>` for the author's own vocabulary.
    let specs = specs_view(lua, &account.specs).map_err(err)?;
    acct.set("specs", specs).map_err(err)?;
    Ok(acct)
}

async fn evaluate_reminder(
    lua: &Lua,
    def: &ReminderDef,
    config: &RunConfig,
    account: &ReminderAccount,
) -> ReminderState {
    for expr in &def.requires {
        if let Some(reason) = config.capabilities.unmet_reason(expr) {
            return ReminderState::Unevaluated { reason };
        }
    }
    let acct = match build_account_view(lua, account) {
        Ok(t) => t,
        Err(reason) => return ReminderState::Unevaluated { reason },
    };
    match def.when.call_async::<Value>(acct).await {
        Err(e) => {
            let text = e.to_string();
            let first = text.lines().next().unwrap_or("error").to_string();
            ReminderState::Unevaluated { reason: format!("condition raised: {first}") }
        }
        Ok(Value::String(s)) => {
            let why = s.to_string_lossy().to_string();
            ReminderState::Due { why: (!why.is_empty()).then_some(why) }
        }
        Ok(v) if truthy(&v) => ReminderState::Due { why: None },
        Ok(_) => ReminderState::Watching,
    }
}
