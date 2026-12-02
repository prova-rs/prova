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
