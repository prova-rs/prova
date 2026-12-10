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
pub(crate) fn refusal(words: &str) -> Option<&'static str> {
    let w = words.to_ascii_lowercase();
    // The registry answered: the reference is wrong. Checked first, so a not-found that happens to
    // mention a timeout elsewhere is still the proof's.
    const ANSWERED: &[&str] =
        &["not found", "manifest unknown", "repository does not exist", "pull access denied", "name unknown"];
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
    let resolving = w.contains("failed to resolve source metadata")
        || w.contains("failed to fetch oauth token")
        || w.contains("failed to authorize")
        || w.contains("failed to do request")
        || w.contains("error pulling image")
        || w.contains("error parsing http 429");
    match refusal(log) {
        Some(why) if why == "the registry's rate limit" => Some(why),
        Some(why) if resolving => Some(why),
        _ => None,
    }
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
    }
}
