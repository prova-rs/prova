//! A run's id and a flake append's key, read in every shape Prova has written.
//!
//! A run id is `run-<ms>-<pid>` (every Prova before the node), or `run-<ms>-<node>-<pid>`, where
//! `<node>` is the writing host's short label (`[a-z0-9-]`, see [`node_label`]): the start in epoch
//! milliseconds leads, so key order is age order either way, and the node keeps two hosts' runs in the
//! same millisecond with the same pid apart once their records meet on a state service.
//!
//! A flake append's key on the state wire is a bare uuid (every Prova before the time), or
//! `flake-<ms>-<uuid>`, which carries its write time so a service can judge its age by key.
//!
//! Readers first: every reader here takes both shapes, and nothing writes the new ones until it does.

/// The longest node label [`label_of`] makes: short, so an id stays readable.
pub const NODE_LABEL_MAX: usize = 32;

/// The node label a host name makes: its first label (up to the first `.`), lower-cased, every byte
/// outside `[a-z0-9-]` and every run of dashes made one `-`, no dash at either end, at most
/// [`NODE_LABEL_MAX`] bytes; `host` when nothing is left.
pub fn label_of(hostname: &str) -> String {
    let first = hostname.split('.').next().unwrap_or_default();
    let mut out = String::new();
    for c in first.chars().map(|c| c.to_ascii_lowercase()) {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '-' };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        if out.len() == NODE_LABEL_MAX {
            break;
        }
        out.push(c);
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() {
        "host".to_string()
    } else {
        out.to_string()
    }
}

/// This host's node label ([`label_of`] its host name), read once per process so every id it writes
/// carries the same one.
pub fn node_label() -> &'static str {
    static LABEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LABEL.get_or_init(|| label_of(&hostname()))
}

#[cfg(unix)]
fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into a buffer we own.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return String::new();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[cfg(not(unix))]
fn hostname() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// The node a run id names (`run-<ms>-<node>-<pid>`), or `None` for an id of another shape.
#[must_use]
pub fn node_of(run_id: &str) -> Option<&str> {
    let rest = run_id.strip_prefix("run-")?;
    let (ms, rest) = rest.split_once('-')?;
    let (node, pid) = rest.rsplit_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(ms) && digits(pid) && !node.is_empty()).then_some(node)
}

/// This host's name, read once per process: what a verdict says it was earned on.
pub fn host_name() -> &'static str {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(hostname)
}

/// A new run id, `run-<ms>-<node>-<pid>`, for a run that started at `ms`.
pub fn new_run_id(ms: u64) -> String {
    format!("run-{ms}-{}-{}", node_label(), std::process::id())
}

/// A new flake append key, `flake-<ms>-<uuid>`, for an append written at `ms`.
pub fn new_flake_key(ms: u64) -> String {
    format!("flake-{ms}-{}", uuid::Uuid::new_v4())
}

/// A new verdict append key, `verdict-<ms>-<uuid>`, for an append written at `ms`.
pub fn new_verdict_key(ms: u64) -> String {
    format!("verdict-{ms}-{}", uuid::Uuid::new_v4())
}

/// A run id, as parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunId<'a> {
    /// The run's start, epoch milliseconds.
    pub ms: u64,
    /// The host's label; `None` in the older `run-<ms>-<pid>` shape.
    pub node: Option<&'a str>,
    /// The process that ran it.
    pub pid: u64,
}

fn digits(s: &str) -> Option<u64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// Whether `s` is a node label as [`node_label`] writes one: non-empty, `[a-z0-9-]`, no leading or
/// trailing `-`.
pub fn is_node_label(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Parse `id` as `run-<ms>-<pid>` or `run-<ms>-<node>-<pid>`; `None` for anything else (never a path).
pub fn parse(id: &str) -> Option<RunId<'_>> {
    let rest = id.strip_prefix("run-")?;
    let (ms, rest) = rest.split_once('-')?;
    let ms = digits(ms)?;
    let (node, pid) = match rest.rsplit_once('-') {
        Some((node, pid)) => (Some(node), pid),
        None => (None, rest),
    };
    let pid = digits(pid)?;
    if node.is_some_and(|n| !is_node_label(n)) {
        return None;
    }
    Some(RunId { ms, node, pid })
}

/// When the run `id` names started, as UTC RFC 3339 to the second, read from the id itself (`run-<ms>-…`); `None` for
/// anything that isn't a run id. A flake recap says it beside the run whose failure it names, so an earlier run's
/// failure is never read as this run's (ergon:E/prova-flaky-recap-names-run). Pure.
pub fn started_at(id: &str) -> Option<String> {
    let ms = parse(id)?.ms;
    let at = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_millis(ms))?;
    Some(humantime::format_rfc3339_seconds(at).to_string())
}

/// Whether `id` is a Prova run id in either shape.
pub fn is_run_id(id: &str) -> bool {
    parse(id).is_some()
}

/// The write time a flake key carries (`flake-<ms>-<uuid>`), or `None` for a bare uuid (the older
/// shape) or anything else.
pub fn flake_key_ms(key: &str) -> Option<u64> {
    let (ms, uuid) = key.strip_prefix("flake-")?.split_once('-')?;
    uuid::Uuid::parse_str(uuid).ok()?;
    digits(ms)
}

/// Whether `key` is a flake append's key in either shape: `flake-<ms>-<uuid>` or a bare uuid.
pub fn is_flake_key(key: &str) -> bool {
    flake_key_ms(key).is_some() || uuid::Uuid::parse_str(key).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both run id shapes parse, the older one with no node; anything else (a path, a stray dash, an
    /// upper-case or empty label) does not.
    #[test]
    fn a_run_id_reads_in_both_shapes() {
        assert_eq!(parse("run-1764000000000-4242"), Some(RunId { ms: 1_764_000_000_000, node: None, pid: 4242 }));
        assert_eq!(
            parse("run-1764000000000-mac-studio-4242"),
            Some(RunId { ms: 1_764_000_000_000, node: Some("mac-studio"), pid: 4242 })
        );
        assert_eq!(parse("run-1-7-1").map(|r| r.node), Some(Some("7")), "an all-digit label is a label");
        for bad in [
            "run-1",
            "run-",
            "run-1-",
            "run--1",
            "../run-1-1",
            "run-1-1/x",
            "run-x-1",
            "run-1-Mac-1",
            "run-1--1",
            "run-1--mac-1",
            "run-1-mac--1",
            "run-1-mac_studio-1",
            "run-1-mac-x",
        ] {
            assert!(!is_run_id(bad), "{bad:?}");
        }
    }

    /// A host name makes a short, stable label in `[a-z0-9-]`, and the ids written with it read back.
    #[test]
    fn a_host_name_makes_a_node_label_the_readers_take() {
        for (host, label) in [
            ("Jimmies-Mac-Studio.local", "jimmies-mac-studio"),
            ("mb16", "mb16"),
            ("Mac_Book Pro (2)", "mac-book-pro-2"),
            ("--odd--.lan", "odd"),
            ("", "host"),
            ("...", "host"),
            ("ünïcode", "n-code"),
            (&"a".repeat(80), &"a".repeat(NODE_LABEL_MAX)),
        ] {
            assert_eq!(label_of(host), label, "{host:?}");
            assert!(is_node_label(&label_of(host)), "{host:?}");
        }
        assert!(is_node_label(node_label()), "{}", node_label());
        assert_eq!(node_label(), node_label(), "one label per process");
        let id = new_run_id(1_764_000_000_000);
        assert_eq!(
            parse(&id).map(|r| (r.ms, r.node, r.pid)),
            Some((1_764_000_000_000, Some(node_label()), u64::from(std::process::id())))
        );
        assert_eq!(flake_key_ms(&new_flake_key(1_764_000_000_000)), Some(1_764_000_000_000));
    }

    /// A flake key reads as `flake-<ms>-<uuid>` (its time) or a bare uuid (no time); nothing else is one.
    #[test]
    fn a_flake_key_reads_in_both_shapes() {
        let uuid = "6f1c1c2e-8a8b-4b55-9f7a-2b5c3f0d9e11";
        assert_eq!(flake_key_ms(&format!("flake-1764000000000-{uuid}")), Some(1_764_000_000_000));
        assert_eq!(flake_key_ms(uuid), None);
        assert!(is_flake_key(uuid) && is_flake_key(&format!("flake-1-{uuid}")));
        for bad in ["flake-1-x", "flake--", "run-1-1", "", &format!("flake-x-{uuid}")] {
            assert!(!is_flake_key(bad), "{bad:?}");
        }
    }
}
