//! A registry's refusal of a pull, read as the host's (docs/design/gate-signals.md#registry-refusal-is-infra).
//!
//! A pull the registry refuses for rate (Docker Hub's unauthenticated limit, HTTP 429,
//! `toomanyrequests`), or one that never reached the registry (DNS, a refused or timed-out
//! connection, a 502/503 from the registry), says nothing about the proof: it is raised as prova's
//! typed infra cause, kind [`crate::ledger::INFRA_REGISTRY_REFUSED`], naming the image and the
//! registry's own words. A registry that ANSWERED that the reference doesn't exist (not found,
//! manifest unknown, pull access denied) is the proof's: a wrong image name stays red.

/// Why a pull failed for the host's reason, read from the daemon's or builder's words: `Some` with a
/// short reason when the registry refused for rate or wasn't reached, `None` when it answered that
/// the reference doesn't exist, or the words name neither.
/// A registry that answered: the reference itself is wrong.
const ANSWERED: &[&str] =
    &["not found", "manifest unknown", "repository does not exist", "pull access denied", "name unknown"];

pub(crate) fn refusal(words: &str) -> Option<&'static str> {
    let w = words.to_ascii_lowercase();
    // The registry answered: the reference is wrong. Checked first, so a not-found that happens to
    // mention a timeout elsewhere is still the proof's.
    if ANSWERED.iter().any(|a| w.contains(a)) {
        return None;
    }
    const RATE: &[&str] =
        &["toomanyrequests", "too many requests", "pull rate limit", "rate limit exceeded", "status code 429"];
    if RATE.iter().any(|r| w.contains(r)) {
        return Some("the registry's rate limit");
    }
    const UNREACHED: &[&str] = &[
        "no such host",
        "server misbehaving",
        "i/o timeout",
        "tls handshake timeout",
        "connection refused",
        "connection reset by peer",
        "network is unreachable",
        "request canceled while waiting for connection",
        "503 service unavailable",
        "502 bad gateway",
        "504 gateway timeout",
    ];
    if UNREACHED.iter().any(|u| w.contains(u)) {
        return Some("the registry was not reached");
    }
    None
}

/// A bollard error's own words. A refusal sent partway through a pull's stream arrives as
/// `DockerStreamError`, whose Display is only "Docker stream error": its `error` field holds the
/// registry's words, which are what [`refusal`] reads.
pub(crate) fn words(err: &bollard::errors::Error) -> String {
    match err {
        bollard::errors::Error::DockerStreamError { error } => error.clone(),
        other => other.to_string(),
    }
}

/// `err` as the error a pull of `image` raises: infra when [`refusal`] reads the host in its words,
/// else the plain docker error it always was.
pub(crate) fn pull_error(image: &str, err: impl std::fmt::Display) -> mlua::Error {
    let words = err.to_string();
    match refusal(&words) {
        Some(why) => infra(format!("docker: pull of {image}: {why}: {words}")),
        None => super::derr(format!("pull of {image}: {words}")),
    }
}

/// A `docker build` whose log shows a base image the registry refused for rate, or never reached
/// while resolving it: infra. Only those two, and only while resolving a base image: a `RUN` step
/// whose own network call fails is the Dockerfile's, so a build's log must name the metadata or pull
/// step for a transport failure to count.
pub(crate) fn build_refusal(log: &str) -> Option<&'static str> {
    let w = log.to_ascii_lowercase();
    // A RUN step that failed is the Dockerfile's, whatever its own network answered (a pip or apt
    // mirror's 429 included): BuildKit says so as `process "…" did not complete successfully`. And a
    // registry that answered "not found" anywhere keeps it red: the conservative side.
    if w.contains("did not complete successfully") || ANSWERED.iter().any(|a| w.contains(a)) {
        return None;
    }
    // Judged per line (H's review of 2ca9c88): the refusal and a sign that a base image was being
    // resolved or fetched must share a line, so a RUN step's own output ("API rate limit exceeded")
    // never borrows a resolving sign from elsewhere in the log.
    w.lines().filter(|line| resolving(line)).find_map(refusal)
}

/// Whether a (lower-cased) build log line is BuildKit resolving or fetching a base image: its
/// metadata, auth and copy steps, or a registry API path (`/v2/…/manifests/` or `/blobs/`).
fn resolving(line: &str) -> bool {
    const SIGNS: &[&str] = &[
        "failed to resolve source metadata",
        "failed to fetch oauth token",
        "failed to authorize",
        "failed to do request",
        "failed to copy",
        "httpreadseeker",
        "error pulling image",
        "error parsing http 429",
    ];
    SIGNS.iter().any(|s| line.contains(s))
        || (line.contains("/v2/") && (line.contains("/manifests/") || line.contains("/blobs/")))
}

pub(crate) fn infra(message: String) -> mlua::Error {
    mlua::Error::external(crate::engine::InfraCause(message, Some(crate::ledger::INFRA_REGISTRY_REFUSED.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_limit_is_the_hosts_in_every_spelling() {
        for words in [
            "Docker responded with status code 500: error from registry: You have reached your unauthenticated pull rate limit. https://www.docker.com/increase-rate-limit",
            "toomanyrequests: You have reached your pull rate limit.",
            "Docker responded with status code 429: Too Many Requests",
        ] {
            assert_eq!(refusal(words), Some("the registry's rate limit"), "{words}");
        }
    }

    #[test]
    fn an_unreached_registry_is_the_hosts() {
        for words in [
            "Get \"https://registry-1.docker.io/v2/\": dial tcp: lookup registry-1.docker.io: no such host",
            "Get \"https://registry-1.docker.io/v2/\": net/http: TLS handshake timeout",
            "received unexpected HTTP status: 503 Service Unavailable",
        ] {
            assert_eq!(refusal(words), Some("the registry was not reached"), "{words}");
        }
    }

    #[test]
    fn a_registry_that_answered_not_found_is_the_proofs() {
        for words in [
            "pull access denied for nosuch/image, repository does not exist or may require 'docker login'",
            "manifest for alpine:nosuchtag not found: manifest unknown: manifest unknown",
            "Docker responded with status code 404: no such image",
            "some other daemon error",
        ] {
            assert_eq!(refusal(words), None, "{words}");
        }
    }

    #[test]
    fn a_build_counts_only_a_base_image_it_could_not_resolve() {
        let base = "ERROR: failed to solve: alpine:3: failed to resolve source metadata for docker.io/library/alpine:3: failed to do request: Head \"https://registry-1.docker.io/v2/library/alpine/manifests/3\": dial tcp: lookup registry-1.docker.io: no such host";
        assert_eq!(build_refusal(base), Some("the registry was not reached"));
        let rate = "ERROR: failed to solve: alpine:3: failed to copy: httpReadSeeker: failed open: unexpected status code https://registry-1.docker.io/v2/library/alpine/manifests/sha256:abc: 429 Too Many Requests - Server message: toomanyrequests: You have reached your pull rate limit.";
        assert_eq!(build_refusal(rate), Some("the registry's rate limit"));
        let run_step = "#5 [2/2] RUN curl https://example.invalid\n#5 0.3 curl: (6) Could not resolve host\n#5 ERROR: process \"/bin/sh -c curl\" did not complete: dial tcp: i/o timeout";
        assert_eq!(build_refusal(run_step), None, "a RUN step's network is the Dockerfile's");
        // E's review of afc84c4: a RUN step's own 429 is the Dockerfile's too.
        let run_rate = "#6 [3/3] RUN pip install -r requirements.txt\n#6 2.1 ERROR: HTTP error 429 while getting https://pypi.mirror.example/simple/requests/: 429 Too Many Requests\n#6 ERROR: process \"/bin/sh -c pip install -r requirements.txt\" did not complete successfully: exit code: 1";
        assert_eq!(build_refusal(run_rate), None, "a RUN step's rate limit is the Dockerfile's");
        let bare_rate = "ERROR: 429 Too Many Requests from https://pypi.mirror.example/simple/";
        assert_eq!(build_refusal(bare_rate), None, "a rate limit with no base image being resolved");
        // H's review of 2ca9c88: a RUN step's own rate limit, in a log that also resolved a base image.
        let run_api = "#4 WARN: failed to do request: Head https://registry-1.docker.io/v2/library/alpine/manifests/3: EOF, retrying\n#4 resolve docker.io/library/alpine:3 0.4s done\n#5 [2/2] RUN curl -sf https://api.github.com/repos/x/y\n#5 0.6 {\"message\":\"API rate limit exceeded for 203.0.113.9.\"}\nERROR: failed to solve: exit code: 22";
        assert_eq!(build_refusal(run_api), None, "a refusal and a resolving sign on different lines");
    }
}
