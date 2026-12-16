//! Masking what a run's artifacts must not carry (docs/design/gate-signals.md#artifacts-are-redacted).
//!
//! A run record and a JUnit report are uploaded as CI artifacts, which anyone who can read the
//! repository can download. A proof's failure text is whatever it compared, so a secret it read can
//! land there verbatim. Before either is written, every secret this process can name is replaced by
//! `[redacted:<what>]`:
//!
//! - the value of every environment variable whose NAME says it is secret (TOKEN, SECRET, PASSWORD,
//!   a KEY, CREDENTIAL, AUTH, …), when the value is long enough to be one (8 bytes or more: a short
//!   value would mask ordinary words), and
//! - strings shaped like a well-known token, whatever their source: GitHub, AWS access key ids,
//!   Slack, Anthropic, Google API keys, JWTs and PEM private key blocks.
//!
//! Applied to the serialized text, so every field is covered by one pass, never field by field. The
//! mask carries no quote, backslash or markup, so JSON and XML stay well-formed.

use std::sync::OnceLock;

use regex::Regex;

mod connect;
pub use connect::connect_strings;

/// The shortest env value masked by name: shorter ones are ordinary words (`true`, `us-east-1`).
pub const VALUE_AT_LEAST: usize = 8;

/// Name fragments that make an environment variable's value a secret, matched against the name's
/// `_`-separated words, upper-cased.
const SECRET_WORDS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "SECRETS",
    "PASSWORD",
    "PASSWD",
    "PAT",
    "BEARER",
    "PASS",
    "PWD",
    "KEY",
    "APIKEY",
    "CREDENTIAL",
    "CREDENTIALS",
    "CREDS",
    "AUTH",
    "AUTHORIZATION",
    "COOKIE",
    "PRIVATE",
    "SIGNATURE",
    "DSN",
];

/// Names whose words match but whose value is never secret.
const NOT_SECRET: &[&str] = &["PWD", "OLDPWD", "GPG_TTY", "SSH_AUTH_SOCK", "XPC_SERVICE_NAME"];

/// Whether an environment variable named `name` holds a secret, by its name alone.
pub fn is_secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if NOT_SECRET.contains(&upper.as_str()) {
        return false;
    }
    upper.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| SECRET_WORDS.contains(&w))
}

/// The well-known token shapes, each with the kind its mask names.
fn shapes() -> &'static [(Regex, &'static str)] {
    static SHAPES: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    SHAPES.get_or_init(|| {
        [
            (r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----", "private-key"),
            (r"\bgh[pousr]_[A-Za-z0-9]{30,}\b", "github-token"),
            (r"\bgithub_pat_[A-Za-z0-9_]{40,}\b", "github-token"),
            (r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b", "aws-access-key-id"),
            (r"\bxox[abprs]-[A-Za-z0-9-]{10,}\b", "slack-token"),
            (r"\bsk-ant-[A-Za-z0-9_-]{20,}", "anthropic-key"),
            (r"\bsk-(?:proj-)?[A-Za-z0-9_-]{32,}", "api-key"),
            (r"\bAIza[A-Za-z0-9_-]{35}\b", "google-api-key"),
            // Header and claims are what a reader would take, so they alone make the match: the signature
            // and the dot before it are optional (an unsigned `alg: none` token, a log that dropped the
            // signature). Each part may carry `=` padding and standard base64's `+` and `/`, which
            // non-compliant encoders emit, so such a token is masked whole rather than leaking past them.
            (
                r"\beyJ[A-Za-z0-9_+/-]{8,}={0,2}\.eyJ[A-Za-z0-9_+/-]{8,}={0,2}(?:\.(?:[A-Za-z0-9_+/-]{8,}={0,2})?)?",
                "jwt",
            ),
        ]
        .into_iter()
        // A fixed pattern always compiles (the unit tests exercise each); one that didn't would only
        // mask less, never fail a run.
        .filter_map(|(re, kind)| Regex::new(re).ok().map(|re| (re, kind)))
        .collect()
    })
}

/// What to mask: secret env values, longest first so a value containing another is masked whole.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    values: Vec<(String, String)>,
    /// The identities that hold one of `values`, longest first: their own spans are left as they are
    /// while the values are masked everywhere else.
    shielded: Vec<String>,
}

impl Redactor {
    /// From this process's environment.
    pub fn from_env() -> Redactor {
        Redactor::from_vars(
            std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))),
        )
    }

    /// From the given `(name, value)` pairs: those [`is_secret_name`] names, of at least
    /// [`VALUE_AT_LEAST`] bytes.
    pub fn from_vars(vars: impl IntoIterator<Item = (String, String)>) -> Redactor {
        let mut values: Vec<(String, String)> = vars
            .into_iter()
            .filter(|(k, v)| is_secret_name(k) && v.trim().len() >= VALUE_AT_LEAST)
            .map(|(k, v)| (v, k))
            .collect();
        values.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.1.cmp(&b.1)));
        values.dedup_by(|a, b| a.0 == b.0);
        Redactor { values, shielded: Vec::new() }
    }

    /// This redactor, leaving each of `identity` that holds a secret value as it is wherever that
    /// identity appears whole, and masking the value everywhere else. Only the identity's own span is
    /// spared: the same value in a failure message, outside any identity, is still masked.
    pub fn sparing<'a>(mut self, identity: impl IntoIterator<Item = &'a str>) -> Redactor {
        let mut shielded: Vec<String> = identity
            .into_iter()
            .filter(|id| self.values.iter().any(|(value, _)| id.contains(value.as_str())))
            .map(str::to_string)
            .collect();
        shielded.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        shielded.dedup();
        self.shielded = shielded;
        self
    }

    /// `text` with every secret masked. A value is also masked in its JSON-escaped and XML-escaped
    /// spellings, since the text it is applied to is serialized.
    pub fn apply(&self, text: &str) -> String {
        // Each shielded identity's spellings step aside behind a placeholder (private-use characters,
        // which neither a value nor JSON nor XML escaping produces) while the values are masked.
        let mut out = text.to_string();
        // A value that itself holds a shielded identity is masked first, whole (H's review of b81d904):
        // shielding the identity inside it would split the value at the placeholder, and it would be
        // restored unmasked.
        for (value, name) in &self.values {
            if self.shielded.iter().any(|id| value.contains(id.as_str())) {
                for spelling in spellings(value) {
                    out = out.replace(&spelling, &format!("[redacted:{name}]"));
                }
            }
        }
        let mut held: Vec<(String, String)> = Vec::new();
        for id in &self.shielded {
            for spelling in spellings(id) {
                if out.contains(&spelling) {
                    let mark = format!("\u{E000}{}\u{E001}", held.len());
                    out = out.replace(&spelling, &mark);
                    held.push((mark, spelling));
                }
            }
        }
        for (value, name) in &self.values {
            let mask = format!("[redacted:{name}]");
            for spelling in spellings(value) {
                if out.contains(&spelling) {
                    out = out.replace(&spelling, &mask);
                }
            }
        }
        for (mark, spelling) in held.iter().rev() {
            out = out.replace(mark, spelling);
        }
        for (re, kind) in shapes() {
            if re.is_match(&out) {
                out = re.replace_all(&out, format!("[redacted:{kind}]").as_str()).into_owned();
            }
        }
        out
    }
}

/// A value as written raw, JSON-escaped and XML-escaped (deduplicated).
fn spellings(value: &str) -> Vec<String> {
    let json = serde_json::to_string(value).map(|s| s[1..s.len() - 1].to_string()).unwrap_or_default();
    let xml = value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;");
    let mut all = vec![value.to_string(), json, xml];
    all.retain(|s| !s.is_empty());
    all.dedup();
    all
}

/// [`Redactor::from_env`] applied to `text`, sparing every env value found inside one of `identity`:
/// what every artifact writer calls, naming what the artifact is joined on (node paths, run ids, the
/// tree). An identity comes from the repository's own source and prova's own naming, so it leaks
/// nothing the repository doesn't already show, and masking it would break every reader that joins
/// on it. Token shapes are masked regardless.
pub fn artifact<'a>(text: &str, identity: impl IntoIterator<Item = &'a str>) -> String {
    Redactor::from_env().sparing(identity).apply(text)
}

/// `value` as it may be shown to any reader (docs/design/topologies.md#ps-shows-the-value): what sits
/// under a key [`is_secret_name`] names is masked whole, as `[redacted:<key>]`, and every other string
/// goes through `redactor` whole, so a reader that cuts it later never cuts a secret in two, its connect
/// strings' passwords masked ([`connect_strings`]). Each key goes through the same masking, since a map may be
/// keyed by a secret. Called by the holder, whose environment is the one that holds the secrets.
pub fn json_value(value: &serde_json::Value, redactor: &Redactor) -> serde_json::Value {
    use serde_json::Value as J;
    match value {
        J::Object(map) => J::Object(
            map.iter()
                .map(|(k, v)| {
                    let key = connect_strings(&redactor.apply(k));
                    // The name test reads the key as written: a masked key's own mask says TOKEN.
                    let shown = if is_secret_name(k) && !v.is_null() {
                        J::String(format!("[redacted:{key}]"))
                    } else {
                        json_value(v, redactor)
                    };
                    (key, shown)
                })
                .collect(),
        ),
        J::Array(items) => J::Array(items.iter().map(|v| json_value(v, redactor)).collect()),
        J::String(s) => J::String(connect_strings(&redactor.apply(s))),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shown_value_masks_by_its_key_and_by_the_holders_env_whole() {
        let long = "z".repeat(311);
        let r = vars(&[("DEMO_API_TOKEN", long.as_str())]);
        let v = serde_json::json!({
            "api_key": "short-1",
            "auth": { "user": "u" },
            "note": format!("bearer {long}"),
            "list": [long.clone(), 3],
            "kubeconfig": "/tmp/k",
            "token": null,
        });
        let shown = json_value(&v, &r);
        assert_eq!(shown["api_key"], "[redacted:api_key]");
        assert_eq!(shown["auth"], "[redacted:auth]");
        assert_eq!(shown["note"], "bearer [redacted:DEMO_API_TOKEN]");
        assert_eq!(shown["list"], serde_json::json!(["[redacted:DEMO_API_TOKEN]", 3]));
        assert_eq!(shown["kubeconfig"], "/tmp/k");
        assert_eq!(shown["token"], serde_json::Value::Null);
        let v = serde_json::json!({
            "db": { "url": "postgres://app:hunter2-generated@127.0.0.1:5432/app" },
            "cache": "redis://:pw-generated@h:6379",
            "plain": "http://127.0.0.1/a@b",
            "b64": "postgres://app:ab/cd+ef@h/db",
            "at": "redis://:p@ss@h:6379",
            "query": "postgres://u:p@h/db?x=a",
            "tenants": { long.clone(): "svc-a" },
        });
        let shown = json_value(&v, &r);
        assert_eq!(shown["db"]["url"], "postgres://app:[redacted:password]@127.0.0.1:5432/app");
        assert_eq!(shown["cache"], "redis://:[redacted:password]@h:6379");
        assert_eq!(shown["plain"], "http://127.0.0.1/a@b");
        assert_eq!(shown["b64"], "postgres://app:[redacted:password]@h/db");
        assert_eq!(shown["at"], "redis://:[redacted:password]@h:6379");
        assert_eq!(shown["query"], "postgres://u:[redacted:password]@h/db?x=a");
        assert_eq!(shown["tenants"], serde_json::json!({ "[redacted:DEMO_API_TOKEN]": "svc-a" }));
    }

    fn vars(pairs: &[(&str, &str)]) -> Redactor {
        Redactor::from_vars(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())))
    }

    #[test]
    fn secret_names_are_read_by_word() {
        for name in [
            "GITHUB_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "db_password",
            "NPM_AUTH",
            "SENTRY_DSN",
            "API-KEY",
            "GH_PAT",
            "NPM_PAT",
            "BEARER",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in
            ["PATH", "HOME", "PWD", "MONKEY", "KEYBOARD_LAYOUT", "TOKENIZER_THREADS", "SSH_AUTH_SOCK", "PATCH_DIR"]
        {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn a_secret_value_is_masked_by_its_name_in_every_spelling() {
        let r = vars(&[("DEPLOY_TOKEN", "s3cr\"et<&>value"), ("REGION", "us-east-1-long")]);
        let raw = r.apply("got s3cr\"et<&>value");
        assert_eq!(raw, "got [redacted:DEPLOY_TOKEN]");
        assert_eq!(r.apply(r#""got s3cr\"et<&>value""#), r#""got [redacted:DEPLOY_TOKEN]""#);
        assert_eq!(r.apply("got s3cr&quot;et&lt;&amp;&gt;value"), "got [redacted:DEPLOY_TOKEN]");
        assert_eq!(r.apply("us-east-1-long"), "us-east-1-long", "not a secret name");
    }

    #[test]
    fn a_short_value_is_left_alone() {
        assert_eq!(vars(&[("PASS", "true")]).apply("is true"), "is true");
    }

    #[test]
    fn token_shapes_are_masked_whatever_their_source() {
        let r = Redactor::default();
        let gh = format!("ghp_{}", "A1".repeat(18));
        assert_eq!(r.apply(&format!("x {gh} y")), "x [redacted:github-token] y");
        assert_eq!(r.apply("AKIAABCDEFGHIJKLMNOP"), "[redacted:aws-access-key-id]");
        assert_eq!(r.apply("xoxb-1234567890-abc"), "[redacted:slack-token]");
        assert_eq!(r.apply("eyJhbGciOiJI.eyJzdWIiOiIx.c2lnbmF0dXJl"), "[redacted:jwt]");
        assert_eq!(r.apply("t=eyJhbGciOiJub25lIn0.eyJzdWIiOiIx. ok"), "t=[redacted:jwt] ok", "unsigned, alg none");
        assert_eq!(r.apply("eyJhbGciOiJub25lIn0.eyJzdWIiOiIx."), "[redacted:jwt]", "unsigned, at the end");
        // Shapes a non-compliant encoder or a truncated log emits: each is the whole token, header and claims.
        assert_eq!(
            r.apply("t=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NSJ9==.c2lnbmF0dXJl ok"),
            "t=[redacted:jwt] ok",
            "= padding"
        );
        assert_eq!(
            r.apply("t=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NSJ9 ok"),
            "t=[redacted:jwt] ok",
            "no signature, no dot"
        );
        assert_eq!(
            r.apply("t=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIx.ab+cd/efGHIJ+kl== ok"),
            "t=[redacted:jwt] ok",
            "standard base64"
        );
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----";
        assert_eq!(r.apply(pem), "[redacted:private-key]");
        assert_eq!(r.apply("ghp_short"), "ghp_short", "too short to be a token");
        let ant = format!("sk-ant-api03-{}", "x9".repeat(20));
        assert_eq!(r.apply(&format!("key={ant}")), "key=[redacted:anthropic-key]");
        let openai = format!("sk-proj-{}", "Qz".repeat(20));
        assert_eq!(r.apply(&openai), "[redacted:api-key]");
        assert_eq!(r.apply("sk-learn is a library"), "sk-learn is a library", "too short to be a key");
        let google = format!("AIza{}", "B".repeat(35));
        assert_eq!(r.apply(&google), "[redacted:google-api-key]");
    }

    #[test]
    fn a_value_inside_an_identity_is_spared_and_the_rest_still_masked() {
        let r = vars(&[("SIGNING_KEY_PATH", "widget_test"), ("DEPLOY_TOKEN", "s3cret-value")])
            .sparing(["widget_test › steady one"]);
        assert_eq!(
            r.apply("widget_test › steady one: got s3cret-value"),
            "widget_test › steady one: got [redacted:DEPLOY_TOKEN]"
        );
    }

    #[test]
    fn a_secret_in_a_test_name_is_spared_only_inside_that_name() {
        // H's review of f5b42d4: a test named at runtime from a secret env var. The node path keeps the
        // secret (it is what readers join on), and the same secret in a message is still masked.
        let r = vars(&[("API_TOKEN", "tok-0123456789")]).sparing(["calls tok-0123456789"]);
        assert_eq!(
            r.apply("calls tok-0123456789: sent tok-0123456789"),
            "calls tok-0123456789: sent [redacted:API_TOKEN]"
        );
        assert_eq!(
            r.apply(r#"{"calls tok-0123456789":"got tok-0123456789"}"#),
            r#"{"calls tok-0123456789":"got [redacted:API_TOKEN]"}"#
        );
    }

    #[test]
    fn a_longer_value_holding_a_shielded_identity_is_still_masked_whole() {
        // A short value V1 sits inside an identity, and that identity sits inside a longer value V2.
        let r = vars(&[("A_TOKEN", "abcdefgh"), ("B_TOKEN", "x-calls abcdefgh-y")]).sparing(["calls abcdefgh"]);
        assert_eq!(r.apply("leaked x-calls abcdefgh-y"), "leaked [redacted:B_TOKEN]");
        assert_eq!(r.apply("calls abcdefgh: sent abcdefgh"), "calls abcdefgh: sent [redacted:A_TOKEN]");
    }

    #[test]
    fn the_longest_value_is_masked_whole() {
        let r = vars(&[("A_TOKEN", "abcdefgh"), ("B_TOKEN", "abcdefgh-and-more")]);
        assert_eq!(r.apply("abcdefgh-and-more"), "[redacted:B_TOKEN]");
    }
}
