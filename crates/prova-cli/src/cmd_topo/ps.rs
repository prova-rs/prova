//! `prova ps`: this package's running topologies, each with its endpoints and the plain fields of
//! its factory's value (docs/design/topologies.md#ps-shows-the-value), so a dev topology whose point
//! is a kubeconfig path can say where it is.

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
                println!("usage: prova ps [--json] [--manifest PATH]");
                println!("  --json  one JSON array: each topology's name, status, pid, endpoints and whole value");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("prova ps: unexpected argument {other:?}; usage: prova ps [--json] [--manifest PATH]");
                return crate::exit::config();
            }
        }
    }
    let home = match resolve_home(manifest_path.as_deref()) {
        Ok(h) => h,
        Err(code) => return code,
    };
    let entries = runstate::list(&home);
    if entries.is_empty() && !json {
        println!("no topologies running");
        return ExitCode::SUCCESS;
    }
    let now = runstate::now_secs();
    let mut rows = Vec::new();
    for entry in entries {
        match entry.held {
            runstate::Held::Record(rec) => {
                let alive = runstate::is_alive(rec.pid);
                if !alive {
                    runstate::remove(&home, &rec.name);
                }
                rows.push((*rec, alive));
            }
            // Named, not dropped. `ps` is the tool people use to answer "what is up?", so a file it
            // cannot read is precisely the thing it must not stay quiet about.
            runstate::Held::Unreadable(why) if json => {
                rows_unreadable(&entry.name, &why);
            }
            runstate::Held::Unreadable(why) => println!(
                "{}  [unreadable]  {why}\n    a holder may still be running — this record cannot say",
                entry.name
            ),
            runstate::Held::Absent => {}
        }
    }
    if json {
        let all: Vec<serde_json::Value> = rows.iter().map(|(rec, alive)| as_json(rec, *alive, now)).collect();
        let text = serde_json::to_string_pretty(&all).unwrap_or_else(|_| "[]".into());
        println!("{}", prova_core::redact::artifact(&text, rows.iter().map(|(r, _)| r.name.as_str())));
        return ExitCode::SUCCESS;
    }
    for (rec, alive) in &rows {
        print_row(rec, *alive, now);
    }
    ExitCode::SUCCESS
}

/// An unreadable record under `--json`: said on stderr, so stdout stays one JSON array.
fn rows_unreadable(name: &str, why: &str) {
    eprintln!("prova ps: {name}: unreadable record ({why}); a holder may still be running — this record cannot say");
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
    println!("{}  [{}]  pid {}  {} {}s", rec.name, status, rec.pid, verb, elapsed);
    for e in &rec.endpoints {
        println!("    {}  {}", e.name, e.url);
    }
    let urls: Vec<&str> = rec.endpoints.iter().map(|e| e.url.as_str()).collect();
    let lines = value_lines(&rec.value, &urls);
    for line in lines.iter().take(VALUE_LINES) {
        println!("    {}", prova_core::redact::artifact(line, [rec.name.as_str()]));
    }
    if lines.len() > VALUE_LINES {
        println!("    … {} more (prova ps --json)", lines.len() - VALUE_LINES);
    }
}

fn as_json(rec: &runstate::Record, alive: bool, now: u64) -> serde_json::Value {
    let (status, _) = status_of(rec, alive);
    serde_json::json!({
        "name": rec.name,
        "status": status,
        "pid": rec.pid,
        "up_s": now.saturating_sub(rec.started_at),
        "endpoints": rec.endpoints.iter().map(|e| serde_json::json!({ "name": e.name, "url": e.url })).collect::<Vec<_>>(),
        "value": rec.value,
    })
}

/// The value's plain fields as `path = value` lines, in key order: each string, number and
/// boolean at its dotted path (`cluster.name`, `argv[2]`), a string cut to [`VALUE_CHARS`]. A url
/// the endpoints already name is not said twice.
fn value_lines(value: &serde_json::Value, urls: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    walk(value, String::new(), urls, &mut out);
    out
}

fn walk(v: &serde_json::Value, path: String, urls: &[&str], out: &mut Vec<String>) {
    use serde_json::Value as J;
    let leaf = |text: String| {
        let cut: String = text.chars().take(VALUE_CHARS).collect();
        if cut.len() < text.len() {
            format!("{cut}…")
        } else {
            cut
        }
    };
    match v {
        J::Null => {}
        J::Object(map) => {
            for (k, val) in map {
                let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
                walk(val, p, urls, out);
            }
        }
        J::Array(items) => {
            for (i, val) in items.iter().enumerate() {
                walk(val, format!("{path}[{}]", i + 1), urls, out);
            }
        }
        J::String(s) if urls.contains(&s.as_str()) => {}
        J::String(s) => out.push(format!("{} = {}", label(&path), leaf(s.clone()))),
        other => out.push(format!("{} = {}", label(&path), leaf(other.to_string()))),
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
        let lines = value_lines(&v, &["http://127.0.0.1:1"]);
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
        assert_eq!(value_lines(&serde_json::json!("x"), &[]), ["value = x"]);
        let long = "a".repeat(VALUE_CHARS + 5);
        assert!(value_lines(&serde_json::json!({ "k": long }), &[])[0].ends_with('…'));
    }
}
