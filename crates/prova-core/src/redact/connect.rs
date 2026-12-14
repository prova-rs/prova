//! Passwords inside connect strings (docs/design/topologies.md#ps-shows-the-value): what a factory
//! generates and hands back in its value, which no environment names and no token shape matches.
//! Three forms, each masked where it stands so the rest still says where it points:
//!
//! 1. a URL's userinfo, `scheme://user:password@host`, the password running to the LAST `@` before
//!    whitespace, a quote, `?` or `#` (a generated password holds `/` and `@`). A `:` followed by
//!    digits and then `/`, `?`, `#` or the end is a port, not a password. A userinfo with no `:` is
//!    a token used as the user (`https://<token>@host`) when it is long enough to be one.
//! 2. `user:password@tcp(…)` (and `udp(`, `unix(`), Go's MySQL form.
//! 3. `name=value`, up to `&`, `;`, whitespace or its closing quote, when [`is_secret_name`] names
//!    it: a query's `password=`, libpq's `password=`, a .NET `Password=…;`. The test keys take.

use std::sync::OnceLock;

use regex::Regex;

use super::{is_secret_name, VALUE_AT_LEAST};

const MASK: &str = "[redacted:password]";

/// `text` with the password of every connect string in it masked.
pub fn connect_strings(text: &str) -> String {
    named_values(&net_dsn(&url_userinfo(text)))
}

fn ends_token(c: char) -> bool {
    c.is_whitespace() || c == '"' || c == '\''
}

/// Form 1: each `scheme://` authority's userinfo.
fn url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let scheme_ok = at > 0 && rest[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric());
        let start = at + 3;
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        if !scheme_ok {
            continue;
        }
        let token_end = rest.find(ends_token).unwrap_or(rest.len());
        let limit = rest[..token_end].find(['?', '#']).unwrap_or(token_end);
        let Some(last_at) = rest[..limit].rfind('@') else { continue };
        let info = &rest[..last_at];
        // Masked already (the holder's pass, read again by `ps`): its mask's own `:` is no password.
        if info.starts_with("[redacted:") {
            continue;
        }
        match info.find(':') {
            Some(colon) if !info[..colon].contains('/') && !is_port(&rest[colon + 1..]) => {
                out.push_str(&info[..colon]);
                out.push(':');
                out.push_str(MASK);
            }
            None if !info.contains('/') && info.len() >= VALUE_AT_LEAST => out.push_str("[redacted:userinfo]"),
            _ => continue,
        }
        rest = &rest[last_at..];
    }
    out.push_str(rest);
    out
}

/// Whether `after` (the text after a `:`) begins with a port: digits, then `/`, `?`, `#`, a token's
/// end or the end.
fn is_port(after: &str) -> bool {
    let digits = after.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && after[digits..].chars().next().is_none_or(|c| matches!(c, '/' | '?' | '#') || ends_token(c))
}

/// Form 2: `user:password@tcp(`.
fn net_dsn(text: &str) -> String {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(^|[\s"'=])([^\s"':@/]*):[^\s"']*@((?:tcp|udp|unix)\()"#).ok());
    match re {
        Some(re) => re.replace_all(text, format!("${{1}}${{2}}:{MASK}@${{3}}").as_str()).into_owned(),
        None => text.to_string(),
    }
}

/// Form 3: a secret-named `name=value`.
fn named_values(text: &str) -> String {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"([A-Za-z_][A-Za-z0-9_.-]*)=("[^"]*"|'[^']*'|[^&;\s"']+)"#).ok());
    let Some(re) = re else { return text.to_string() };
    re.replace_all(text, |c: &regex::Captures| {
        let name = &c[1];
        if is_secret_name(name) && !c[2].starts_with("[redacted:") {
            format!("{name}={MASK}")
        } else {
            c[0].to_string()
        }
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::connect_strings as m;

    #[test]
    fn each_form_is_masked_where_it_stands() {
        let masked = [
            ("postgres://app:hunter2@h:5432/app", "postgres://app:[redacted:password]@h:5432/app"),
            ("postgres://app:hun/ter2@h:5432/app", "postgres://app:[redacted:password]@h:5432/app"),
            ("postgres://app:hun@ter2@h:5432/app", "postgres://app:[redacted:password]@h:5432/app"),
            ("redis://:pw@h:6379", "redis://:[redacted:password]@h:6379"),
            ("postgres://u:p@h/db?x=a@b", "postgres://u:[redacted:password]@h/db?x=a@b"),
            ("postgres://h/app?user=app&password=hunter2", "postgres://h/app?user=app&password=[redacted:password]"),
            (
                "jdbc:postgresql://h/app?user=app&password=hunter2&ssl=true",
                "jdbc:postgresql://h/app?user=app&password=[redacted:password]&ssl=true",
            ),
            ("host=h user=app password=hunter2 dbname=app", "host=h user=app password=[redacted:password] dbname=app"),
            ("Server=h;User Id=a;Password=hunter2;", "Server=h;User Id=a;Password=[redacted:password];"),
            ("password='hun ter2' x=1", "password=[redacted:password] x=1"),
            ("app:hunter2@tcp(127.0.0.1:3306)/app", "app:[redacted:password]@tcp(127.0.0.1:3306)/app"),
            ("conn=app:hun@ter2@unix(/tmp/s)/app", "conn=app:[redacted:password]@unix(/tmp/s)/app"),
            ("https://ghtoken0123456789@h/x", "https://[redacted:userinfo]@h/x"),
            ("https://pw-gen-tok-0123456789@127.0.0.1/x", "https://[redacted:userinfo]@127.0.0.1/x"),
            ("say \"https://u:pw@h\" twice", "say \"https://u:[redacted:password]@h\" twice"),
        ];
        for (text, want) in masked {
            assert_eq!(m(text), want, "{text}");
        }
        let plain = [
            "http://127.0.0.1:1/a@b",
            "http://127.0.0.1:8080",
            "http://h/x?to=a@b",
            "http://h/x@y",
            "ssh://git@h/repo",
            "host=h user=app dbname=app",
            "a=b&c=d",
            "/tmp/kind-a.kubeconfig",
            "postgres://app:[redacted:password]@h/app",
            "https://[redacted:userinfo]@h/x",
            "app:[redacted:password]@tcp(h:1)/app",
            "host=h password=[redacted:password]",
        ];
        for text in plain {
            assert_eq!(m(text), text, "{text}");
        }
    }
}
