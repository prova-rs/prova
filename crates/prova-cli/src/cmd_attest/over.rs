//! `--record <path>...`: one verdict over several CI jobs' records (docs/plans/attest-across-records.md), for
//! `attest` (claims and deputed cases) and the loader `evidence` and `owed` share.

use super::*;

/// The records `--record <path>...` names, each loaded, refused by name when one can't be read, one rendered local
/// checkouts, or they ran on different trees (exit 78): a named record is the evidence, so none is skipped. `verb`
/// is the command saying it (attest, evidence, owed).
pub(crate) fn load_named_records(verb: &str, paths: &[PathBuf]) -> Result<Vec<prova_core::ledger::Record>, ExitCode> {
    let mut records = Vec::new();
    for path in paths {
        match prova_core::ledger::read_record(path) {
            Ok(r) => records.push(r),
            Err(e) => {
                prova_core::outln!("prova: {verb} — {e}");
                prova_core::outln!("  a named record that can't be read is refused, not skipped: a job that failed to emit its record must not shrink the evidence");
                return Err(crate::exit::config());
            }
        }
    }
    for r in &records {
        refuse_local(r, "—")?;
    }
    if let Err(e) = prova_core::ledger::one_tree(&records) {
        prova_core::outln!("prova: {verb} — {e}");
        prova_core::outln!(
            "  records are joined only over one tree: a pass on another tree is not evidence for this one"
        );
        return Err(crate::exit::config());
    }
    Ok(records)
}

/// The records `--record` named for `evidence` and `owed`, loaded as [`load_named_records`] loads them, or `None`
/// when none were named: then the verb reads this checkout's last run.
pub(crate) fn named_records(
    verb: &str,
    paths: &[PathBuf],
) -> Result<Option<Vec<prova_core::ledger::Record>>, ExitCode> {
    if paths.is_empty() {
        return Ok(None);
    }
    load_named_records(verb, paths).map(Some)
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
pub(super) fn attest_over_records(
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

/// `prova attest junit:<suite>#<case> --record <path>...`: a deputed case over several records, joined by
/// `ledger::deputed_over` (a failure in any wins, a pass in any is evidence), naming the run that speaks.
pub(super) fn deputed_over_records(address: &str, rest: &str, records: &[prova_core::ledger::Record]) -> ExitCode {
    use prova_core::ledger::DeputedOver;
    let Some((suite, name)) = rest.split_once('#') else {
        prova_core::errln!("prova: a deputed address is junit:<suite>#<case>, got {address:?}");
        return crate::exit::config();
    };
    prova_core::outln!("prova: attest {address} over {} record(s)", records.len());
    match prova_core::ledger::deputed_over(records, "junit", suite, name) {
        DeputedOver::Yes { run, file } => {
            prova_core::outln!("  ↳ attested — the deputed case ran and passed in {run} (from {file})");
            ExitCode::SUCCESS
        }
        DeputedOver::Red { outcome, message, run, passed_in } => {
            let said = message.map(|m| format!(": {m}")).unwrap_or_default();
            match passed_in {
                Some(ok) => {
                    prova_core::outln!("  ↳ NOT attested — the deputed case passed in {ok}, {outcome} in {run}{said}")
                }
                None => prova_core::outln!("  ↳ NOT attested — the deputed case {outcome} in {run}{said}"),
            }
            ExitCode::FAILURE
        }
        DeputedOver::NoEvidence { why } => {
            prova_core::outln!("  ↳ NOT attested — the deputed case passed in no record ({why})");
            ExitCode::FAILURE
        }
    }
}
