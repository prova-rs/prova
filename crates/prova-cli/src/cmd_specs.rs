//! The spec-lane verbs: burndown, owed, capture, promote, tests, specs.

use super::*;

/// `prova tests burndown` — the implementing inner loop: `--promises --due`, so open promises fail
/// loud with full detail and kept promises demand graduation. `--allow-empty` rides along because an
/// empty surface here means the burndown is COMPLETE — exit 0, not a selection error. (The
/// tests-lane driver; the retired top-level `prova burndown` is gone.)
pub(crate) fn burndown_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let mut full = vec!["--promises".to_string(), "--due".to_string(), "--allow-empty".to_string()];
    full.extend(args);
    run(full, clock)
}

/// The spec scan roots for the obligation verbs — one door, so the resolution cannot drift between
/// `owed`/`attest`/`evidence`/`backlog`, and the `[specs] docs` deprecation is announced exactly
/// once per invocation. No `[specs]` (or an empty one) yields no roots: completely opt-in.
pub(crate) fn spec_scan_roots(manifest: &Manifest) -> Vec<String> {
    let Some(specs) = manifest.specs.as_ref() else {
        return Vec::new();
    };
    if specs.uses_deprecated_docs() {
        prova_core::errln!(
            "prova: `[specs] docs = [...]` is deprecated — use `[[specs.source]]` with \
             `type = \"directory\"` (see `prova learn spec`)"
        );
    }
    specs.scan_roots()
}

/// `prova owed` — the obligation ledger: everything this package owes, from every origin.
///
/// An agent orienting in a repo should ask ONE question — what is owed here? — so open promises
/// (in-repo deferrals) and unproven claims (obligations that entered from prose) land in one list
/// with origin as a column. An answer that lives in two places has one that goes stale.
///
/// Reports, never gates. The single exception is an unreadable anchor or a duplicate claim id: a
/// defect rather than unfinished work. It is listed as MALFORMED with the rest of the account and
/// the exit is non-zero, but it never stops the other claims being answered.
/// `prova owed --pin`: write each covered claim's text digest into its proof's `covers`, refused
/// while any anchor is unreadable.
fn owed_pin(home: &home::Home, manifest: &Manifest, claims: &[claims::Claim], malformed: &[claims::Owed]) -> ExitCode {
    let files = match proof_files(home, manifest) {
        Ok(f) => f,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Pinning writes digests into proof files: refuse it while any anchor is unreadable, so a
    // pin is never taken against a ledger with a hole in it.
    if let Some(first) = malformed.first() {
        prova_core::errln!("prova: malformed anchor at {} — {}", first.subject, first.detail);
        return ExitCode::FAILURE;
    }
    match claims::pin(&files, claims) {
        Ok(n) => prova_core::outln!("prova: pinned claim text in {n} file(s)"),
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// `prova owed`'s flags: whether to pin, and whether `--format json` was asked for. `Err` carries
/// the exit for `--help` (success) or a usage error (config).
fn owed_args(args: Vec<String>) -> Result<(bool, bool, Vec<PathBuf>), ExitCode> {
    let mut pinning = false;
    let mut json = false;
    let mut records = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if let Some(v) = value_flag(&arg, &mut it, &["--record"]) {
            records.push(PathBuf::from(v));
            continue;
        }
        if let Some(asked) = crate::format_flag(&arg, &mut it, "owed") {
            match asked {
                Ok(j) => json = j,
                Err(code) => return Err(code),
            }
            continue;
        }
        match arg.as_str() {
            "--pin" => pinning = true,
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova owed [--format json] [--record <path>]...\n\
                     \x20      prova owed --pin\n\n\
                     Everything this package still owes: open promises, UNPROVEN claims, DANGLING covers,\n\
                     STALE pins, MALFORMED anchors, DUE reminders and CLIFFs (proofs skipped in every run).\n\
                     A report: exits 0 unless an anchor is MALFORMED.\n\n\
                     --format json     {{ owed: [{{ status, subject, detail }}] }}, the MCP `owed` tool's rows\n\
                     --record <path>   judge GATED over these run records (one per CI job), joined as `attest\n\
                     \x20                 --record` joins them, in place of this checkout's last run; repeatable\n\
                     --pin             write each covered claim's text digest into its proof's `covers`"
                );
                return Err(ExitCode::SUCCESS);
            }
            other => {
                prova_core::errln!(
                    "prova: owed: unexpected argument {other:?}\nusage: prova owed [--format json | --pin]"
                );
                return Err(crate::exit::config());
            }
        }
    }
    Ok((pinning, json, records))
}

/// The ledger as JSON: the MCP `owed` tool's rows, DUE and CLIFF rows after them, and `unread` when
/// the cliffs fold could not be read. Exits as the console does: non-zero only for a MALFORMED anchor.
fn owed_json(
    owed: &[claims::Owed],
    due: &[record::ReminderEntry],
    cliffs: &[prova_core::cliffs::Cliff],
    unread: Option<&str>,
) -> ExitCode {
    let mut rows: Vec<serde_json::Value> = owed
        .iter()
        .map(|o| serde_json::json!({ "status": o.status.tag(), "subject": o.subject, "detail": o.detail }))
        .collect();
    rows.extend(due.iter().map(|e| {
        let detail = match &e.why {
            Some(w) => format!("{w} — {}", e.message),
            None => e.message.clone(),
        };
        serde_json::json!({ "status": "DUE", "subject": e.name, "detail": detail })
    }));
    rows.extend(
        cliffs
            .iter()
            .map(|c| serde_json::json!({ "status": "CLIFF", "subject": c.node, "detail": crate::cliffs::line(c) })),
    );
    let mut answer = serde_json::json!({ "owed": rows });
    if let Some(why) = unread {
        answer["unread"] = serde_json::json!(crate::cliffs::unread_line(why));
    }
    prova_core::outln!("{answer}");
    if owed.iter().any(|o| o.status == claims::Status::Malformed) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

pub(crate) fn owed_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let (pinning, json, record_paths) = match owed_args(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    if pinning && json {
        prova_core::errln!("prova: owed: --pin writes proof files and answers in prose; it takes no --format json");
        return crate::exit::config();
    }
    let named = match crate::cmd_attest::named_records("owed", &record_paths) {
        Ok(named) => named,
        Err(code) => return code,
    };
    let home = match resolve_home(None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    // `&[]`: the query verbs take no `-P` of their own — thread the entries here if they ever do,
    // because collection EXECUTES the proof files and must resolve what they require.
    let (manifest, packages_resolved) = match resolve_for_obligations(&home, &[], clock) {
        Ok(pair) => pair,
        Err(code) => return code,
    };

    // The manifest entry IS the opt-in. No `[specs]` means no scan, no cost, and no lecture about
    // a subsystem this package never asked for — but open promises are still owed, so the ledger still
    // has something to say.
    // A malformed anchor or a duplicate id is a MALFORMED row, never a refusal of the whole
    // ledger: one bad line must not leave every other claim unanswered. Package sources' claims
    // come in addressed by their package (docs/plans/package-spec-sources.md).
    let (claims, malformed) = match crate::spec_sources::scan_reporting(&home, &manifest, &packages_resolved) {
        Ok(scanned) => scanned,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return e.code();
        }
    };

    let proofs = match collect_obligations(&home, &manifest, &packages_resolved, clock) {
        Ok(p) => p,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return ExitCode::FAILURE;
        }
    };

    if pinning {
        return owed_pin(&home, &manifest, &claims, &malformed);
    }

    let mut owed = malformed;
    owed.extend(claims::reconcile(&claims, &proofs));
    if let Ok(read) = crate::spec_sources::package_sources(&manifest, &packages_resolved) {
        crate::spec_sources::hint_undeclared(&mut owed, &read);
    }

    // DUE reminders join the narrowing (docs/design/reminders.md): an arriving agent asks ONE
    // question — what is owed here? — and attention owed is part of the answer. Read from the run
    // record, never evaluated: `owed` is a query verb and executes nothing. Watching and
    // unevaluated reminders live in `prova reminders`, not here — only DUE is *owed*.
    let last = record::load(&home);
    // A claim the last run (or every record named) held back by its host alone is owed a run that can prove it.
    match &named {
        Some(records) => owed.extend(prova_core::ledger::gated_owed_over(&claims, &proofs, records)),
        None => {
            if let Some(r) = &last {
                owed.extend(prova_core::ledger::gated_owed(&claims, &proofs, r));
            }
        }
    }
    let due: Vec<record::ReminderEntry> =
        last.map(|r| r.reminders.into_iter().filter(|e| e.is_due()).collect()).unwrap_or_default();

    // Proofs skipped in every run for the `[cliffs]` window: a compat claim never judged is owed a
    // verdict. Read from the kept fold, never evaluated.
    let window = match manifest.cliffs.skipped_after() {
        Ok(w) => w,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return crate::exit::config();
        }
    };
    // A fold that cannot be read says so in place of its cliffs: never a cliff from a partial history,
    // and never "nothing owed" over a ledger that could not be read.
    let (cliffs, unread) = match crate::cliffs::cliffs(&home, std::time::SystemTime::now(), window) {
        Ok(c) => (c, None),
        Err(why) => (Vec::new(), Some(why)),
    };
    if json {
        return owed_json(&owed, &due, &cliffs, unread.as_deref());
    }
    if let Some(why) = &unread {
        prova_core::outln!("  {}", crate::cliffs::unread_line(why));
    }

    if owed.is_empty() && due.is_empty() && cliffs.is_empty() && unread.is_none() {
        prova_core::outln!("prova: nothing owed — no open promises, every claim is covered, and no reminder is due");
        // The one moment the cold shelf may speak in this ledger: it stays out of `owed` proper,
        // but a clear ledger is exactly when the next burndown gets chosen — a count and a
        // pointer, never the items.
        let shelved = claims.iter().filter(|c| c.kind == claims::Kind::Backlog).count();
        if shelved > 0 {
            let noun = if shelved == 1 { "item" } else { "items" };
            prova_core::outln!("  ({shelved} backlog {noun} on the cold shelf — `prova specs --backlog`)");
        }
        return ExitCode::SUCCESS;
    }
    for row in &owed {
        prova_core::outln!("  {:<9} {}", row.status.tag(), row.subject);
        prova_core::outln!("            {}", row.detail);
    }
    for e in &due {
        prova_core::outln!("  {:<9} {}", "DUE", e.name);
        match &e.why {
            Some(w) => prova_core::outln!("            {w} — {}", e.message),
            None => prova_core::outln!("            {}", e.message),
        }
    }
    for c in &cliffs {
        prova_core::outln!("  {:<9} {}", "CLIFF", crate::cliffs::line(c));
    }
    prova_core::outln!();
    prova_core::outln!("  {} owed", owed.len() + due.len() + cliffs.len());
    // Every debt is answered above; an unreadable anchor still exits non-zero, because it is a
    // defect in the docs rather than unfinished work (as a duplicate id always was).
    if owed.iter().any(|o| o.status == claims::Status::Malformed) {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// The specs lane's capture write, shared by `prova specs capture` and the MCP `capture` tool —
/// one verified write, two spellings (docs/design/mcp-mode.md#cli-mcp-verb-parity). WHICH file
/// fits the item's subject is the caller's judgment; everything checkable is owned here: the
/// state keyword, the id grammar, that the file sits under a writable `[[specs.source]]` root (a
/// plausible-but-unscanned path is capture that silently does not capture — refused, naming the
/// roots), and that the id is not already anchored (a duplicate makes an address ambiguous). The
/// write is proven by rescanning before the address is returned — a capture verb that cannot lie
/// about having captured.
pub(crate) fn capture_anchor(
    home_dir: &std::path::Path,
    manifest: &Manifest,
    state: &str,
    id: &str,
    prose: &str,
    file: &str,
) -> Result<claims::Claim, String> {
    let keyword = match state {
        "backlog" => "backlog",
        "claim" => "claim",
        other => {
            return Err(format!(
                "unknown capture state {other:?} — expected \"backlog\" or \"claim\" (a promise is \
                 authored as a proof file, not an anchor — see `prova learn promises`)"
            ))
        }
    };
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') {
        return Err(format!(
            "id {id:?} — an anchor id is one token (ascii letters, digits, -, _, .), it becomes \
             the address `<file>#<id>`"
        ));
    }

    let docs = manifest.specs.as_ref().map(|s| s.scan_roots()).unwrap_or_default();
    if docs.is_empty() {
        return Err("no spec source configured — declare one in prova.toml ([[specs.source]] with \
             type = \"directory\") so captured items have a home the ledger scans"
            .to_string());
    }
    let rel = std::path::Path::new(file);
    if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("file {file:?} — a capture path is repo-relative, no `..`"));
    }
    if !docs.iter().any(|root| rel.starts_with(root)) {
        return Err(format!(
            "{file} is not under a writable spec source — the ledger would never scan it, so the \
             capture would silently not capture. The sources are: {}",
            docs.join(", ")
        ));
    }

    if let Some((pin, _)) =
        crate::pinned::pinned(home_dir, manifest)?.iter().find(|(p, _)| rel == std::path::Path::new(&p.address))
    {
        return Err(format!("{pin} is a pinned page: capture it where the page is kept, then move its pin"));
    }

    let scanned = claims::scan(home_dir, &docs).map_err(|e| e.to_string())?;
    if let Some(existing) = claims::matching_id(&scanned, id).first() {
        return Err(format!(
            "id {id:?} is already anchored at {} — a duplicate id makes an address ambiguous; \
             pick another id, or extend the existing item",
            existing.address
        ));
    }

    // The write: append the anchor + prose, stamping `recorded=<today>` as the anchor's blessed
    // capture property (docs/design/lifecycle.md#anchor-records-when-it-was-captured — the ideal
    // on every anchor, structural rather than prose). A fresh file gets a heading so the doc
    // reads as a doc.
    let path = home_dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let stamp = humantime::format_rfc3339(std::time::SystemTime::now()).to_string();
    let today = &stamp[..10];
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut out = if existing.is_empty() {
        let stem = rel.file_stem().and_then(|s| s.to_str()).unwrap_or("notes");
        format!("# {stem}\n")
    } else {
        existing
    };
    while !out.ends_with("\n\n") {
        out.push('\n');
    }
    out.push_str(&format!("<!-- {keyword}: {id} recorded={today} -->\n{}\n", prose.trim()));
    std::fs::write(&path, out).map_err(|e| format!("write {}: {e}", path.display()))?;

    // Verify: the ledger itself must see the anchor, or the capture did not happen.
    let rescanned = claims::scan(home_dir, &docs)
        .map_err(|e| format!("the anchor was written but the rescan failed — inspect {file}: {e}"))?;
    let landed = claims::matching_id(&rescanned, id);
    match landed.as_slice() {
        [one] => Ok((*one).clone()),
        _ => Err(format!(
            "the anchor was written to {file} but the ledger scan does not see exactly one \
             `{id}` — inspect the file"
        )),
    }
}

/// `prova specs capture` — the capture write's CLI spelling: same core, same guardrails, same
/// rescan-verified answer as the MCP `capture` tool.
pub(crate) fn capture_subcommand(args: Vec<String>) -> ExitCode {
    const USAGE: &str = "usage: prova specs capture <id> \"<prose>\" --file <doc> [--claim]\n\
                         \x20      captures a backlog item (default) or, with --claim, an owed claim\n\
                         \x20      into a doc under a [[specs.source]] root (`prova learn project`\n\
                         \x20      names this package's writable sources)";
    let mut positional: Vec<String> = Vec::new();
    let mut file: Option<String> = None;
    let mut state = "backlog";
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--claim" => state = "claim",
            "--backlog" => state = "backlog",
            "--file" => match it.next() {
                Some(v) => file = Some(v),
                None => {
                    prova_core::errln!("prova: specs capture: --file needs a value\n{USAGE}");
                    return crate::exit::config();
                }
            },
            other if other.starts_with('-') => {
                prova_core::errln!("prova: specs capture: unexpected flag {other:?}\n{USAGE}");
                return crate::exit::config();
            }
            _ => positional.push(arg),
        }
    }
    let (Some(file), [id, prose]) = (file, positional.as_slice()) else {
        prova_core::errln!("prova: specs capture: expected <id>, \"<prose>\" and --file <doc>\n{USAGE}");
        return crate::exit::config();
    };

    let home = match resolve_home(None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let manifest = match read_manifest(&home) {
        Ok(m) => m,
        Err(code) => return code,
    };
    match capture_anchor(&home.dir, &manifest, state, id, prose, &file) {
        Ok(landed) => {
            prova_core::outln!(
                "prova: captured {} — {} anchor at {}:{}",
                landed.address,
                landed.kind.keyword(),
                landed.file.display(),
                landed.line
            );
            match landed.kind {
                claims::Kind::Claim => {
                    prova_core::outln!(
                        "  it is now owed; write a proof that `covers = \"{}\"` to discharge it",
                        landed.address
                    )
                }
                claims::Kind::Backlog => {
                    prova_core::outln!("  on the cold shelf — `prova specs promote {id}` thaws it when its time comes")
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            prova_core::errln!("prova: specs capture: {e}");
            ExitCode::FAILURE
        }
    }
}

/// The specs lane's one state-transition write: thaw a backlog item into a claim, in place (a
/// keyword flip — the id and prose stay put, only the state changes). Shared by `prova specs promote
/// <id>` (the lane driver) and, transitionally, `prova backlog promote <id>`. Demotion is
/// deliberately not a CLI verb: cooling a claim back is only safe when nothing binds it, a check that
/// needs the proofs in hand.
pub(crate) fn promote_claim(id: Option<String>) -> ExitCode {
    let Some(id) = id else {
        prova_core::errln!("prova: promote <id> — which backlog item?\nusage: prova specs promote <doc.md#id | id>");
        return crate::exit::config();
    };
    let home = match resolve_home(None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let manifest = match read_manifest(&home) {
        Ok(m) => m,
        Err(code) => return code,
    };
    // A package's claim (`<package>:<path>#<id>`) is that package's prose: changed in its own
    // repository, never rewritten from a consumer (docs/plans/package-spec-sources.md).
    if let Some((package, _)) = id.split_once('#').and_then(|(path, _)| path.split_once(':')) {
        prova_core::errln!(
            "prova: promote {id} — that item is package `{package}`'s, read from a read-only package source: \
             promote it in `{package}`'s own repository"
        );
        return crate::exit::config();
    }
    let scanned = match crate::spec_sources::scan_own(&home, &manifest) {
        Ok(c) => c,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return e.code();
        }
    };
    // Resolve by full address when the arg carries a `#`, else by bare id — the courtesy `attest`
    // extends, since a human has the id but not always the path.
    let candidates: Vec<&claims::Claim> = if id.contains('#') {
        scanned.iter().filter(|c| c.address == id).collect()
    } else {
        claims::matching_id(&scanned, &id)
    };
    let target = match candidates.as_slice() {
        [one] => *one,
        [] => {
            prova_core::errln!("prova: no backlog item or claim with id {id:?}");
            return ExitCode::FAILURE;
        }
        many => {
            prova_core::errln!("prova: ambiguous — {} anchors carry {id:?}:", many.len());
            for m in many {
                prova_core::errln!("    {}", m.address);
            }
            prova_core::errln!("  name the full address to disambiguate");
            return crate::exit::config();
        }
    };
    // A pinned page is written where it is kept, never from here (docs/design/pinned-specs.md).
    let pinned = match crate::pinned::pinned(&home.dir, &manifest) {
        Ok(pinned) => pinned,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return e.code();
        }
    };
    if let Some((pin, _)) = pinned.iter().find(|(p, _)| target.file == std::path::Path::new(&p.address)) {
        prova_core::errln!(
            "prova: promote {}: {pin} is a pinned page: promote it where the page is kept, then move its pin",
            target.address
        );
        return crate::exit::config();
    }
    if target.kind == claims::Kind::Claim {
        prova_core::outln!("prova: {} is already a claim — nothing to promote", target.address);
        return ExitCode::SUCCESS;
    }
    match claims::promote(target, &home.dir) {
        Ok(()) => {
            prova_core::outln!("prova: promoted {} — backlog → claim", target.address);
            prova_core::outln!(
                "  it is now owed; write a proof that `covers = \"{}\"` to discharge it",
                target.address
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            prova_core::errln!("prova: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `prova tests` — the tests lane: every discovered node, state-tagged PROMISE (open, authored ahead
/// of implementation) or PROOF (settled). A query verb; runs nothing. `--promises` / `--proofs`
/// narrow to one state. This is the lane report `prova list` stood in for; `list` retires in a later
/// increment (docs/plans/query-consolidation.md).
pub(crate) fn tests_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    // Drivers: `prova tests <driver>` acts on the lane. burndown/falsify are red→green worklists that
    // delegate to the run engine. Any other first arg (a `--flag`, or a file/dir path) falls through
    // to the report — `prova tests`, `prova tests --promises`, `prova tests path/to/dir`.
    match args.split_first() {
        Some((first, rest)) if first == "burndown" => burndown_subcommand(rest.to_vec(), clock),
        Some((first, rest)) if first == "falsify" => falsify_subcommand(rest.to_vec(), clock),
        _ => {
            let mut full = vec!["--list-tagged".to_string()];
            full.extend(args);
            run(full, clock)
        }
    }
}

/// `prova specs` — the specs lane: every claim and backlog item in the `[specs]` docs, each
/// state-tagged. The lane report that unifies what `prova backlog` (cold shelf) and the obligation
/// family (`owed`/`attest`) each saw only one slice of — CLAIM and BACKLOG side by side. A query
/// verb: it reads anchors and reports, gating nothing. `--claims` / `--backlog` narrow to one
/// state (docs/plans/query-consolidation.md). Selectors (`-k`/`--tags`) arrive with the shared
/// query engine in a later increment.
/// Parse the specs lane's filters: the state (`--claims` xor `--backlog`) and `--undated` —
/// only items with no `recorded=` capture stamp (the stamp is what gives an item its sliding
/// deadline); it composes with the state filter. `Err(ExitCode::SUCCESS)` is `--help`.
fn parse_specs_args(args: &[String]) -> Result<(Option<claims::Kind>, bool), ExitCode> {
    // The state flags derive from the lane registry — mutual exclusion is structural, and a
    // filter cannot name a state the lane lacks (alignment invariant 4).
    let lane = prova_core::lanes::SPECS;
    let mut state: Option<&'static str> = None;
    let mut undated_only = false;
    for arg in args {
        match lane.fold_state_flag(&mut state, arg) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(e) => {
                prova_core::errln!("prova: specs: {e}");
                return Err(crate::exit::config());
            }
        }
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova specs                 list the specs lane: every claim and backlog item\n\
                     \x20      prova specs --claims        only the claims (owed obligations)\n\
                     \x20      prova specs --backlog       only the backlog (captured, not yet owed)\n\
                     \x20      prova specs --undated       only items with no recorded= capture stamp (composes)\n\
                     \x20      prova specs capture <id> \"<prose>\" --file <doc> [--claim]\n\
                     \x20                                  write an anchor, verified (the MCP `capture` tool's CLI spelling)\n\
                     \x20      prova specs promote <id>    thaw a backlog item into a claim, in place\n\
                     \x20      prova specs fetch <sha256>  the path of a checked copy of a pinned page's bytes\n\
                     \x20                                  (`--kept`: whether a store keeps them, past this machine's copy)\n\
                     \x20      prova specs backfill        proofs no claim backs — the reverse of `owed`\n\n\
                     Claims and backlog are the two states of one prose obligation, sharing the\n\
                     `[specs]` sources. Promotion is a keyword flip: the id and prose stay put.\n\
                     Backfill gates (exit non-zero) while any proof is unbacked — a worklist to drive down."
                );
                return Err(ExitCode::SUCCESS);
            }
            "--undated" => undated_only = true,
            other => {
                prova_core::errln!("prova: specs: unexpected argument {other:?}\nusage: prova specs [--claims | --backlog] [--undated]");
                return Err(crate::exit::config());
            }
        }
    }
    let want = state.map(|s| if s == lane.active { claims::Kind::Claim } else { claims::Kind::Backlog });
    Ok((want, undated_only))
}

/// Drivers on the specs lane. `promote <id>` thaws a backlog item into a claim (the one
/// state-write, shared with `prova backlog promote`). `backfill` is the reverse-`owed` worklist:
/// proofs no claim backs — a red→green gate the agent drives by writing the missing specs. It
/// routes through the run/discover machinery (it reads the tests lane's `covers`), so it delegates
/// to `run(--backfill)` rather than the `[specs]` scan the report below uses. `None`: no driver is named, so the report is asked for.
fn specs_driver(args: &[String], clock: &prova_clock::Clock) -> Option<ExitCode> {
    let (first, rest) = args.split_first()?;
    match first.as_str() {
        "promote" => Some(promote_claim(rest.first().cloned())),
        "capture" => Some(capture_subcommand(rest.to_vec())),
        "fetch" => Some(crate::pinned::fetch_subcommand(rest)),
        "backfill" => {
            if rest.iter().any(|a| a == "--help" || a == "-h") {
                prova_core::outln!(
                    "usage: prova specs backfill [<selection>...] [--format json]\n\n\
                     Every proof no claim backs: no `covers`, or only addresses in a scheme prova does not\n\
                     read. Exits 1 while any is listed, a worklist to drive to zero: write the claim in a\n\
                     [specs] doc, then add `covers = \"doc.md#id\"` to the proof (`prova learn claims`).\n\
                     With no spec source declared, nothing is owed a claim, and it exits 0 saying so.\n\n\
                     --format json answers {{ unbacked: [path], packages: {{ name: count }} }}, with the same exit."
                );
                return Some(ExitCode::SUCCESS);
            }
            // The one `--format` reader owed and attest use, so an unknown format is refused the same way.
            let mut json = false;
            let mut it = rest.iter().cloned();
            while let Some(arg) = it.next() {
                match crate::format_flag(&arg, &mut it, "specs backfill") {
                    Some(Ok(j)) => json = j,
                    Some(Err(code)) => return Some(code),
                    None => {}
                }
            }
            if let Some(code) = backfill_without_specs(json) {
                return Some(code);
            }
            let mut full = vec!["--backfill".to_string()];
            full.extend(rest.iter().cloned());
            Some(run(full, clock))
        }
        _ => None,
    }
}

/// `backfill` in a package that declares no spec source: nothing is owed a claim, as `attest` says
/// there, so it exits 0 saying so rather than listing every proof as UNBACKED.
fn backfill_without_specs(json: bool) -> Option<ExitCode> {
    let home = resolve_home(None).ok()?;
    let manifest = crate::read_manifest(&home).ok()?;
    if manifest.specs.as_ref().is_some_and(|s| !s.source.is_empty()) || !spec_scan_roots(&manifest).is_empty() {
        return None;
    }
    if json {
        prova_core::outln!(
            "{}",
            serde_json::json!({
                "unbacked": [], "packages": {},
                "note": "no spec source declared here (no `[[specs.source]]`), so no proof is owed a claim",
            })
        );
        return Some(ExitCode::SUCCESS);
    }
    prova_core::outln!(
        "prova: specs backfill — no spec source declared here (no `[[specs.source]]`), so no proof is owed a \
         claim; nothing to backfill (`prova learn spec` declares one)"
    );
    Some(ExitCode::SUCCESS)
}

pub(crate) fn specs_subcommand(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    if let Some(code) = specs_driver(&args, clock) {
        return code;
    }
    let (want, undated_only) = match parse_specs_args(&args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let home = match resolve_home(None) {
        Ok(h) => h,
        Err(code) => return code,
    };
    // Resolved as the ledger verbs resolve it: a package source reads a dependency's checkout.
    let (manifest, packages_resolved) = match resolve_for_obligations(&home, &[], clock) {
        Ok(pair) => pair,
        Err(code) => return code,
    };
    let docs = spec_scan_roots(&manifest);
    let has_package_source = manifest.specs.as_ref().is_some_and(|s| !s.source.is_empty());

    // No spec source at all: invoking `prova specs` IS the signal you want the feature, so a pointer
    // to how to declare one is help, not a lecture (the same courtesy `prova backlog` extends).
    if docs.is_empty() && !has_package_source {
        prova_core::outln!(
            "prova: no spec source configured — prova does not know where your claims and backlog items live."
        );
        prova_core::outln!("  Declare one in prova.toml:");
        prova_core::outln!();
        prova_core::outln!("      [[specs.source]]");
        prova_core::outln!("      type = \"directory\"");
        prova_core::outln!("      path = \"docs\"");
        prova_core::outln!();
        prova_core::outln!("  then `prova specs` lists them. See `prova learn spec`.");
        return ExitCode::SUCCESS;
    }

    let scanned = match crate::spec_sources::scan(&home, &manifest, &packages_resolved) {
        Ok(c) => c,
        Err(e) => {
            prova_core::errln!("prova: {e}");
            return e.code();
        }
    };
    let items: Vec<&claims::Claim> = scanned
        .iter()
        .filter(|c| match &want {
            Some(k) => c.kind == *k,
            None => true,
        })
        .filter(|c| !undated_only || c.recorded().is_none())
        .collect();

    if items.is_empty() {
        match (want, undated_only) {
            (_, true) => {
                prova_core::outln!("prova: nothing undated — every matching item carries a recorded= stamp")
            }
            (Some(claims::Kind::Claim), _) => {
                prova_core::outln!("prova: no claims — no `<!-- claim: id -->` anchors in the spec sources")
            }
            (Some(claims::Kind::Backlog), _) => {
                prova_core::outln!(
                    "prova: nothing in the backlog — no `<!-- backlog: id -->` anchors in the spec sources"
                )
            }
            (None, _) => {
                prova_core::outln!("prova: the specs lane is empty — no claim or backlog anchors in the spec sources")
            }
        }
        return ExitCode::SUCCESS;
    }

    for c in &items {
        let tag = match c.kind {
            claims::Kind::Claim => "CLAIM",
            claims::Kind::Backlog => "BACKLOG",
        };
        let loc = format!("{}:{}", c.file.display(), c.line);
        if c.props.is_empty() {
            prova_core::outln!("  {tag:<8} {:<40} {loc}", c.address);
        } else {
            let props: Vec<String> = c.props.iter().map(|(k, v)| format!("{k}={v}")).collect();
            prova_core::outln!("  {tag:<8} {:<40} {loc}  ({})", c.address, props.join(" "));
        }
    }
    let claim_n = items.iter().filter(|c| c.kind == claims::Kind::Claim).count();
    let backlog_n = items.len() - claim_n;
    let undated_n = items.iter().filter(|c| c.recorded().is_none()).count();
    prova_core::outln!();
    let head = match want {
        Some(claims::Kind::Claim) => format!("{claim_n} claim(s)"),
        Some(claims::Kind::Backlog) => format!("{backlog_n} in backlog"),
        None => format!("{claim_n} claim(s), {backlog_n} in backlog"),
    };
    // Nudge toward dating — a date is what lets a reminder draw an item down by its deadline. Skip
    // the nudge when already filtered to the undated ones (there the count IS the list).
    if !undated_only && undated_n > 0 {
        prova_core::outln!("  {head} · {undated_n} undated (`prova specs --undated`)");
    } else {
        prova_core::outln!("  {head}");
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// The lane's filters: state selection is exclusive in BOTH orders, `--undated` composes,
    /// and anything unexpected is a usage error.
    #[test]
    fn specs_filters_compose_and_exclude() {
        assert_eq!(parse_specs_args(&args(&[])).unwrap(), (None, false));
        assert_eq!(parse_specs_args(&args(&["--claims", "--undated"])).unwrap(), (Some(claims::Kind::Claim), true));
        assert_eq!(parse_specs_args(&args(&["--backlog"])).unwrap(), (Some(claims::Kind::Backlog), false));
        assert!(parse_specs_args(&args(&["--claims", "--backlog"])).is_err());
        assert!(parse_specs_args(&args(&["--backlog", "--claims"])).is_err(), "exclusive both ways");
        assert!(parse_specs_args(&args(&["stray"])).is_err());
    }

    /// The one door to spec scan roots: no `[specs]` (or an empty one) opts out entirely; each
    /// `[[specs.source]]` directory contributes its path.
    #[test]
    fn spec_scan_roots_are_opt_in() {
        let m = Manifest::parse("[run]\n").unwrap();
        assert!(spec_scan_roots(&m).is_empty(), "no [specs] means no scan");
        let m = Manifest::parse(
            "[[specs.source]]\ntype = \"directory\"\npath = \"docs\"\n\
             [[specs.source]]\ntype = \"directory\"\npath = \"notes\"\n",
        )
        .unwrap();
        assert_eq!(spec_scan_roots(&m), vec!["docs".to_string(), "notes".to_string()]);
    }

    /// The specs lane against a real package, end to end. ONE test so cwd changes once: nextest
    /// runs process-per-test, and every other test in this binary uses absolute paths.
    #[test]
    fn the_specs_lane_walks_a_real_package() {
        let _cwd = crate::CwdGuard::hold();
        let code = |c: ExitCode| format!("{c:?}");
        let dir = std::env::temp_dir().join(format!("prova-specs-ut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(
            dir.join("prova.toml"),
            "[run]\nproofs = [\"proofs\"]\n\n[[specs.source]]\ntype = \"directory\"\npath = \"docs\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("docs/design.md"),
            "<!-- claim: never-preempt -->\nThe broker never preempts a lease.\n\n\
             <!-- backlog: lease-renewal -->\nLeases renew before expiry.\n",
        )
        .unwrap();
        std::env::set_current_dir(&dir).unwrap();

        // The report lists both states; the filters narrow it; all of it exits 0 (a query verb).
        for argv in [vec![], vec!["--claims".to_string()], vec!["--undated".to_string()]] {
            assert_eq!(code(specs_subcommand(argv, &prova_clock::ManualClock::new().clock())), code(ExitCode::SUCCESS));
        }

        // Promotion refusals: no id is usage, an unknown id is a failure naming it.
        assert_eq!(code(promote_claim(None)), code(crate::exit::config()));
        assert_eq!(code(promote_claim(Some("ghost".into()))), code(ExitCode::FAILURE));

        // The one state-write: backlog → claim is a keyword flip in place, id and prose intact.
        assert_eq!(code(promote_claim(Some("lease-renewal".into()))), code(ExitCode::SUCCESS));
        let doc = std::fs::read_to_string(dir.join("docs/design.md")).unwrap();
        assert!(doc.contains("<!-- claim: lease-renewal -->"), "flipped: {doc}");
        assert!(!doc.contains("backlog: lease-renewal"), "the old keyword is gone");
        assert!(doc.contains("Leases renew before expiry."), "prose stays put");

        // Promoting a claim again is a no-op courtesy, not an error.
        assert_eq!(code(promote_claim(Some("lease-renewal".into()))), code(ExitCode::SUCCESS));

        // `owed` reports the two uncovered claims and still exits 0 — reports never gate.
        assert_eq!(code(owed_subcommand(vec![], &prova_clock::ManualClock::new().clock())), code(ExitCode::SUCCESS));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
