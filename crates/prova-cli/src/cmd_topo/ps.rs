//! `prova ps`: this package's running topologies, each with its endpoints and the plain fields of
//! its factory's value (docs/design/topologies.md#ps-shows-the-value), so a dev topology whose point
//! is a kubeconfig path can say where it is. Beside the held ones, the topologies an in-flight run
//! has up (docs/design/topologies.md#ps-shows-a-runs-topologies): read-only, since the run tears
//! them down itself.

use super::*;

/// The most value lines `ps` prints for one topology; `--json` has the rest.
const VALUE_LINES: usize = 20;
/// The most characters of one value `ps` prints.
const VALUE_CHARS: usize = 200;

/// `prova ps [--json]` — list this package's running topologies, their endpoints and their values'
/// plain fields. Stale records (holder gone) are reported once and cleaned up.
pub(crate) fn ps_subcommand(args: Vec<String>) -> ExitCode {
    let mut manifest_path: Option<String> = None;
    let mut json = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if let Some(v) = value_flag(&arg, &mut it, &["--manifest"]) {
            manifest_path = Some(v);
            continue;
        }
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                prova_core::outln!("usage: prova ps [--json] [--manifest PATH]");
                prova_core::outln!(
                    "  --json  one JSON array: each topology's kind (held or run), name, status, pid, endpoints and whole value"
                );
                prova_core::outln!(
                    "  a run's topologies are shown beside held ones; `prova down` leaves them to their run"
                );
                prova_core::outln!(
                    "  a value is shown as its holder masked it: secret-named keys, and its environment's secrets"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                prova_core::errln!(
                    "prova ps: unexpected argument {other:?}; usage: prova ps [--json] [--manifest PATH]"
                );
                return crate::exit::config();
            }
        }
    }
    let home = match resolve_home(manifest_path.as_deref()) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let entries = runstate::list(&home);
    let runs = runstate::runs::list(&home);
    if entries.is_empty() && runs.is_empty() && !json {
        prova_core::outln!("no topologies running");
        return ExitCode::SUCCESS;
    }
    let now = runstate::now_secs();
    let mut rows = Vec::new();
    for entry in entries {
        match entry.held {
            runstate::Held::Record(rec) => {
                let alive = runstate::is_alive(rec.pid);
                if !alive {
                    runstate::remove_if(&home, &rec.name, rec.pid);
                }
                rows.push((*rec, alive));
            }
            // Named, not dropped. `ps` is the tool people use to answer "what is up?", so a file it
            // cannot read is precisely the thing it must not stay quiet about.
            runstate::Held::Unreadable(why) if json => {
                rows_unreadable(&entry.name, &why);
            }
            runstate::Held::Unreadable(why) => prova_core::outln!(
                "{}  [unreadable]  {why}\n    a holder may still be running — this record cannot say",
                entry.name
            ),
            runstate::Held::Absent => {}
        }
    }
    let run_rows = run_rows(&home, runs, json);
    if json {
        let mut all: Vec<serde_json::Value> = rows.iter().map(|(rec, alive)| as_json(rec, *alive, now)).collect();
        all.extend(run_rows.iter().map(|row| run_json(row, now)));
        let text = serde_json::to_string_pretty(&all).unwrap_or_else(|_| "[]".into());
        let names = rows.iter().map(|(r, _)| r.name.as_str()).chain(run_rows.iter().map(|r| r.topology.name.as_str()));
        prova_core::outln!("{}", prova_core::redact::artifact(&text, names));
        return ExitCode::SUCCESS;
    }
    for (rec, alive) in &rows {
        print_row(rec, *alive, now);
    }
    for row in &run_rows {
        print_run_row(row, now);
    }
    ExitCode::SUCCESS
}

/// One topology an in-flight run has up, with its run.
struct RunRow {
    run_id: String,
    pid: u32,
    alive: bool,
    topology: runstate::runs::RunTopology,
}

/// The runs' topologies, oldest run first. A run whose pid is gone is said stale, once: its record
/// goes after this answer, as a dead holder's does, and what it says is what that run may have left.
fn run_rows(home: &crate::home::Home, runs: Vec<runstate::runs::RunEntry>, json: bool) -> Vec<RunRow> {
    let mut out = Vec::new();
    for entry in runs {
        let rec = match entry.record {
            Ok(rec) => rec,
            Err(why) if json => {
                prova_core::errln!(
                    "prova ps: run {}: unreadable record ({why}); the run may still be up",
                    entry.run_id
                );
                continue;
            }
            Err(why) => {
                prova_core::outln!(
                    "run {}  [unreadable]  {why}\n    the run may still be up — this record cannot say",
                    entry.run_id
                );
                continue;
            }
        };
        let alive = runstate::is_alive(rec.pid);
        if !alive {
            runstate::runs::remove(home, &entry.run_id);
        }
        out.extend(rec.topologies.into_iter().map(|topology| RunRow {
            run_id: rec.run_id.clone(),
            pid: rec.pid,
            alive,
            topology,
        }));
    }
    out
}

fn run_status(row: &RunRow) -> (&'static str, &'static str) {
    match (row.alive, row.topology.status) {
        (false, _) => ("stale run", "up"),
        (true, runstate::Status::Starting) => ("run, starting", "starting for"),
        (true, runstate::Status::Ready) => ("run", "up"),
    }
}

fn print_run_row(row: &RunRow, now: u64) {
    let (status, verb) = run_status(row);
    let elapsed = now.saturating_sub(row.topology.started_at);
    prova_core::outln!(
        "{}  [{}]  pid {}  {} {}s  run {}",
        row.topology.name,
        status,
        row.pid,
        verb,
        elapsed,
        row.run_id
    );
    if !row.alive {
        prova_core::outln!("    its run is gone: what it had up may still be running");
    }
    let redactor = prova_core::redact::Redactor::from_env().sparing([row.topology.name.as_str()]);
    let lines = value_lines(&row.topology.shown, &[], &redactor);
    for line in lines.iter().take(VALUE_LINES) {
        prova_core::outln!("    {line}");
    }
    if lines.len() > VALUE_LINES {
        prova_core::outln!("    … {} more (prova ps --json)", lines.len() - VALUE_LINES);
    }
}

fn run_json(row: &RunRow, now: u64) -> serde_json::Value {
    let status = match (row.alive, row.topology.status) {
        (false, _) => "stale",
        (true, s) => s.label(),
    };
    serde_json::json!({
        "kind": "run",
        "name": row.topology.name,
        "status": status,
        "pid": row.pid,
        "run_id": row.run_id,
        "up_s": now.saturating_sub(row.topology.started_at),
        "value": row.topology.shown,
    })
}

/// An unreadable record under `--json`: said on stderr, so stdout stays one JSON array.
fn rows_unreadable(name: &str, why: &str) {
    prova_core::errln!(
        "prova ps: {name}: unreadable record ({why}); a holder may still be running — this record cannot say"
    );
}

/// A live holder reports its own state; a dead one is stale whatever it claimed to be. "up 90s" for
/// something still creating a cluster was the lie worth removing: the elapsed time is real, what it
/// measures is not the same thing in both states.
fn status_of(rec: &runstate::Record, alive: bool) -> (&'static str, &'static str) {
    let status = if alive { rec.status.label() } else { "stale" };
    let verb = match (alive, rec.status) {
        (true, runstate::Status::Starting) => "starting for",
        _ => "up",
    };
    (status, verb)
}

fn print_row(rec: &runstate::Record, alive: bool, now: u64) {
    let (status, verb) = status_of(rec, alive);
    let elapsed = now.saturating_sub(rec.started_at);
    prova_core::outln!("{}  [{}]  pid {}  {} {}s", rec.name, status, rec.pid, verb, elapsed);
    let redactor = prova_core::redact::Redactor::from_env().sparing([rec.name.as_str()]);
    let urls: Vec<String> = rec.endpoints.iter().map(|e| shown_url(&e.url, &redactor)).collect();
    for (e, url) in rec.endpoints.iter().zip(&urls) {
        prova_core::outln!("    {}  {}", e.name, url);
    }
    if rec.shown.is_null() && !rec.value.is_null() {
        prova_core::outln!("    (its value is not shown: an older prova recorded it; restart it to see it)");
        return;
    }
    let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
    let lines = value_lines(&rec.shown, &urls, &redactor);
    for line in lines.iter().take(VALUE_LINES) {
        prova_core::outln!("    {line}");
    }
    if lines.len() > VALUE_LINES {
        prova_core::outln!("    … {} more (prova ps --json)", lines.len() - VALUE_LINES);
    }
}

fn as_json(rec: &runstate::Record, alive: bool, now: u64) -> serde_json::Value {
    let (status, _) = status_of(rec, alive);
    serde_json::json!({
        "kind": "held",
        "name": rec.name,
        "status": status,
        "pid": rec.pid,
        "up_s": now.saturating_sub(rec.started_at),
        "endpoints": rec.endpoints.iter().map(|e| serde_json::json!({ "name": e.name, "url": prova_core::redact::connect_strings(&e.url) })).collect::<Vec<_>>(),
        "value": rec.shown,
    })
}

/// The value's plain fields as `path = value` lines, in key order: each string, number and
/// boolean at its dotted path (`cluster.name`, `argv[2]`), masked whole by `redactor` (this shell's
/// secrets, over the holder's masking), its line breaks escaped so it stays one line, then cut to
/// [`VALUE_CHARS`]. A url the endpoints already name is not said twice.
fn value_lines(value: &serde_json::Value, urls: &[&str], redactor: &prova_core::redact::Redactor) -> Vec<String> {
    let mut out = Vec::new();
    walk(value, String::new(), urls, redactor, &mut out);
    out
}

/// An endpoint's url as `ps` says it: this shell's secrets and its password masked.
fn shown_url(url: &str, redactor: &prova_core::redact::Redactor) -> String {
    prova_core::redact::connect_strings(&redactor.apply(url))
}

/// One field's text as one line: masked whole, then escaped, then cut, in that order, so a cut never
/// splits a secret and a line break never reads as another field.
fn leaf(text: &str, redactor: &prova_core::redact::Redactor) -> String {
    let text = prova_core::redact::connect_strings(&redactor.apply(text))
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    let cut: String = text.chars().take(VALUE_CHARS).collect();
    if cut.len() < text.len() {
        format!("{cut}…")
    } else {
        cut
    }
}

fn walk(
    v: &serde_json::Value,
    path: String,
    urls: &[&str],
    redactor: &prova_core::redact::Redactor,
    out: &mut Vec<String>,
) {
    use serde_json::Value as J;
    match v {
        J::Null => {}
        J::Object(map) => {
            for (k, val) in map {
                let k = shown_url(k, redactor);
                let p = if path.is_empty() { k } else { format!("{path}.{k}") };
                walk(val, p, urls, redactor, out);
            }
        }
        J::Array(items) => {
            for (i, val) in items.iter().enumerate() {
                walk(val, format!("{path}[{}]", i + 1), urls, redactor, out);
            }
        }
        J::String(s) if urls.contains(&s.as_str()) => {}
        J::String(s) => out.push(format!("{} = {}", label(&path), leaf(s, redactor))),
        other => out.push(format!("{} = {}", label(&path), leaf(&other.to_string(), redactor))),
    }
}

/// A top-level scalar has no path; it is the value.
fn label(path: &str) -> &str {
    if path.is_empty() {
        "value"
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_fields_are_said_by_path_and_an_endpoint_url_is_not_said_twice() {
        let v = serde_json::json!({
            "svc": { "url": "http://127.0.0.1:1" },
            "kubeconfig": "/tmp/k",
            "cluster": { "name": "kind-a", "nodes": 3, "ready": true },
            "argv": ["get", null, "pods"],
        });
        let none = prova_core::redact::Redactor::default();
        let lines = value_lines(&v, &["http://127.0.0.1:1"], &none);
        assert_eq!(
            lines,
            [
                "argv[1] = get",
                "argv[3] = pods",
                "cluster.name = kind-a",
                "cluster.nodes = 3",
                "cluster.ready = true",
                "kubeconfig = /tmp/k"
            ]
        );
        assert_eq!(value_lines(&serde_json::json!("x"), &[], &none), ["value = x"]);
        let long = "a".repeat(VALUE_CHARS + 5);
        assert!(value_lines(&serde_json::json!({ "k": long }), &[], &none)[0].ends_with('…'));
        assert_eq!(value_lines(&serde_json::json!({ "m": "a\nb\\n" }), &[], &none), ["m = a\\nb\\\\n"]);
        let secret = "q".repeat(VALUE_CHARS + 111);
        let r = prova_core::redact::Redactor::from_vars([("X_TOKEN".to_string(), secret.clone())]);
        let masked = value_lines(&serde_json::json!({ "k": secret }), &[], &r);
        assert_eq!(masked, ["k = [redacted:X_TOKEN]"]);
        let keyed = value_lines(&serde_json::json!({ "t": { secret.clone(): 1 }, "u": "redis://:pw-1@h:1" }), &[], &r);
        assert_eq!(keyed, ["t.[redacted:X_TOKEN] = 1", "u = redis://:[redacted:password]@h:1"]);
    }
}
