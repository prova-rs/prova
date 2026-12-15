//! Passwords inside connect strings (docs/design/topologies.md#ps-shows-the-value): what a factory
//! generates and hands back in its value, which no environment names and no token shape matches.
//! Four forms, each masked where it stands so the rest still says where it points. Masking too
//! much is fine here; too little is not.
//!
//! 1. A URL's userinfo, `scheme://user:password@host`: the password runs to the LAST `@` before
//!    whitespace (a generated password holds `/`, `@`, `?` and `#`), or before the quote that opened
//!    the URL when one stands just before its scheme. For http, https, ws and wss, whose paths and
//!    queries may hold an `@`, it runs only to the first `?` or `#`, and a `:` followed by digits and
//!    then `/`, `?`, `#` or the end is a port.
//!    A userinfo with no `:` is a token used as the user (`https://<token>@host`) when it is long
//!    enough to be one.
//! 2. `user:password@tcp(…)` (and `udp(`, `unix(`), Go's MySQL form.
//! 3. `name = value` whose name [`is_connect_secret`] names (`Password`, `Pwd`, `AccountKey`,
//!    `sslpassword`, …). A value opening with a quote runs past its closing quote, an escaped or
//!    doubled one (.NET's `"a""b"`) not closing it, and one opening with `{` (ODBC) past its closing
//!    `}`, a doubled `}}` not closing it. Then, in a string holding a `;` (.NET, ODBC) it runs to the
//!    next `;`, and else (a query, libpq) to whitespace or `&` that no backslash escapes.
//! 4. Oracle's `jdbc:oracle:<driver>:user/password@…`, which has no `://`: the password runs from the
//!    first `/` to the last `@(` (a descriptor's) or else the last `@` before whitespace (or the quote
//!    that opened it), past its own closing quote when it opens with one (`user/"p@ss word"@host`).
//!    With no `@`, as in OCI's `user/password`, it runs to the token's end; an empty one is left be.

use std::sync::OnceLock;

use regex::Regex;

use super::{is_secret_name, VALUE_AT_LEAST};

const MASK: &str = "[redacted:password]";

/// `text` with the password of every connect string in it masked.
pub fn connect_strings(text: &str) -> String {
    named_values(&net_dsn(&url_userinfo(&oracle(text))))
}

/// Whether a connect string's `name` holds a secret: what [`is_secret_name`] says of an environment
/// variable, or `pwd`, or a name ending in one of [`SECRET_ENDINGS`], in any case.
pub fn is_connect_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    is_secret_name(name) || lower == "pwd" || SECRET_ENDINGS.iter().any(|end| lower.ends_with(end))
}

/// The endings that make a connect string's name secret (`sslpassword`, `AccountKey`).
const SECRET_ENDINGS: &[&str] = &["password", "passwd", "pwd", "secret", "token", "key"];

/// Schemes whose paths may hold an `@`, so a `:` and digits after the host are read as a port.
const PORT_SCHEMES: &[&str] = &["http", "https", "ws", "wss"];

/// Form 1: each `scheme://` authority's userinfo.
fn url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let scheme_len =
            rest[..at].chars().rev().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')).count();
        let scheme = &rest[at - scheme_len..at];
        let opened_by = rest[..at - scheme_len].chars().next_back().filter(|c| matches!(c, '"' | '\''));
        let start = at + 3;
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        if !scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let token_end = rest.find(|c: char| c.is_whitespace() || Some(c) == opened_by).unwrap_or(rest.len());
        let ports = PORT_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str());
        // Only a port scheme's query or fragment bounds the userinfo: elsewhere a password may hold `?` or `#`.
        let limit = if ports { rest[..token_end].find(['?', '#']).unwrap_or(token_end) } else { token_end };
        let Some(last_at) = rest[..limit].rfind('@') else { continue };
        let info = &rest[..last_at];
        // Masked already (the holder's pass, read again by `ps`): its mask's own `:` is no password.
        if info.starts_with("[redacted:") {
            continue;
        }
        match info.find(':') {
            Some(colon) if !info[..colon].contains('/') && (!ports || !is_port(&rest[colon + 1..])) => {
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

/// Form 4: each `jdbc:oracle:<driver>:user/password@` password.
fn oracle(text: &str) -> String {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)jdbc:oracle:[a-z0-9]+:").ok());
    let Some(re) = re else { return text.to_string() };
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    for m in re.find_iter(text) {
        if m.start() < pos {
            continue;
        }
        let opened_by = text[..m.start()].chars().next_back().filter(|c| matches!(c, '"' | '\''));
        let rest = &text[m.end()..];
        let user_len = rest
            .find(|c: char| matches!(c, '/' | '@') || c.is_whitespace() || Some(c) == opened_by)
            .unwrap_or(rest.len());
        if !rest[user_len..].starts_with('/') {
            continue;
        }
        let pw = &rest[user_len + 1..];
        let Some(end) = oracle_password_len(pw, opened_by) else { continue };
        out.push_str(&text[pos..m.end() + user_len + 1]);
        out.push_str(MASK);
        pos = m.end() + user_len + 1 + end;
    }
    out.push_str(&text[pos..]);
    out
}

/// How far the password at the start of `pw` (just past `user/`) runs, or `None` when it is empty (the
/// wallet or OS-auth form, `jdbc:oracle:thin:/@h`). A password opening with `"` runs past its closing `"`
/// (Oracle's quoted password), and from its start when that quote never closes. Then it runs to the
/// `@` that starts where the string points: the last `@(` (a descriptor, whose values may hold an `@`),
/// else the last `@`, within the token (to whitespace, or the quote that opened the string). When the
/// token has none, a quote inside it is the password's own and the search runs on to whitespace. With
/// no `@` at all (OCI's local default, `user/password`), the whole token is the password.
fn oracle_password_len(pw: &str, opened_by: Option<char>) -> Option<usize> {
    let from = match pw.strip_prefix('"') {
        Some(quoted) => quoted.find('"').map_or(0, |close| close + 2),
        None => 0,
    };
    let end_at = |stop_at_quote: bool| {
        from + pw[from..]
            .find(|c: char| c.is_whitespace() || (stop_at_quote && Some(c) == opened_by))
            .unwrap_or(pw.len() - from)
    };
    let at_in = |end: usize| {
        let token = &pw[from..end];
        token.rfind("@(").or_else(|| token.rfind('@')).map(|at| from + at)
    };
    let token_end = end_at(true);
    let end = at_in(token_end).or_else(|| at_in(end_at(false))).unwrap_or(token_end);
    (end > 0).then_some(end)
}

/// Whether `after` (the text after a `:`) begins with a port: digits, then `/`, `?`, `#`,
/// whitespace, a quote or the end.
fn is_port(after: &str) -> bool {
    let digits = after.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && after[digits..].chars().next().is_none_or(|c| matches!(c, '/' | '?' | '#' | '"' | '\'') || c.is_whitespace())
}

/// Form 2: `user:password@tcp(`, the password running to the last `@tcp(` of its token.
fn net_dsn(text: &str) -> String {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"(^|[\s"'=])([^\s"':@/]*):\S*@((?:tcp|udp|unix)\()"#).ok());
    match re {
        Some(re) => re.replace_all(text, format!("${{1}}${{2}}:{MASK}@${{3}}").as_str()).into_owned(),
        None => text.to_string(),
    }
}

/// Form 3: each secret-named `name = value`, its value masked to where its form says it ends.
fn named_values(text: &str) -> String {
    static RE: OnceLock<Option<Regex>> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_.-]*[ \t]*=[ \t]*").ok());
    let Some(re) = re else { return text.to_string() };
    let semi = text.contains(';');
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(m) = re.find_at(text, pos) {
        let name = m.as_str().trim_end_matches(['=', ' ', '\t']);
        let at_word = text[..m.start()].chars().next_back().is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        let end = value_end(text, m.end(), semi);
        if !at_word || !is_connect_secret(name) || end == m.end() || text[m.end()..].starts_with("[redacted:") {
            out.push_str(&text[pos..m.end()]);
            pos = m.end();
            continue;
        }
        out.push_str(&text[pos..m.end()]);
        out.push_str(MASK);
        pos = end;
    }
    out.push_str(&text[pos..]);
    out
}

/// Where the value starting at `start` ends: past its opening form, a quoted or braced part (see [`opened_len`]),
/// then at the next `;` in a `;` string, else at whitespace or `&` that no backslash escapes (libpq's `a\ b`).
fn value_end(text: &str, start: usize, semi: bool) -> usize {
    let v = &text[start..];
    let from = opened_len(v);
    let mut escaped = false;
    for (i, c) in v[from..].char_indices() {
        if escaped {
            escaped = false;
        } else if !semi && c == '\\' {
            escaped = true;
        } else if if semi { c == ';' } else { c.is_whitespace() || c == '&' } {
            return start + from + i;
        }
    }
    text.len()
}

/// The length of the part `v` opens with that holds what would end a value: a quoted value through its closing
/// quote (a backslash-escaped or doubled quote, .NET's `"a""b"`, not closing it), ODBC's `{…}` through its
/// closing `}` (a doubled `}}` not closing it), or none. Unclosed, all of `v`.
fn opened_len(v: &str) -> usize {
    let Some(open) = v.chars().next().filter(|c| matches!(c, '"' | '\'' | '{')) else { return 0 };
    let close = if open == '{' { '}' } else { open };
    let mut chars = v.char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' && open != '{' {
            chars.next();
        } else if c == close {
            if chars.peek().is_some_and(|(_, n)| *n == close) {
                chars.next();
            } else {
                return i + 1;
            }
        }
    }
    v.len()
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
            ("postgres://u:p@h/db?x=a@b", "postgres://u:[redacted:password]@b"),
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
            ("Server=h;Uid=sa;Pwd=X;", "Server=h;Uid=sa;Pwd=[redacted:password];"),
            ("UID=sa;PWD=X", "UID=sa;PWD=[redacted:password]"),
            (
                "DefaultEndpointsProtocol=https;AccountKey=X==;",
                "DefaultEndpointsProtocol=https;AccountKey=[redacted:password];",
            ),
            ("Endpoint=sb://h/;SharedAccessKey=X=", "Endpoint=sb://h/;SharedAccessKey=[redacted:password]"),
            ("host=h sslpassword=X", "host=h sslpassword=[redacted:password]"),
            ("Server=h;Password=ab cd;", "Server=h;Password=[redacted:password];"),
            ("Password=a&b;", "Password=[redacted:password];"),
            ("password=ab'cd x=1", "password=[redacted:password] x=1"),
            (r"password='a\'b' x=1", "password=[redacted:password] x=1"),
            ("host=h password = X dbname=a", "host=h password = [redacted:password] dbname=a"),
            ("Server = h ; Password = X ;", "Server = h ; Password = [redacted:password];"),
            ("postgres://a:123/X@h/db", "postgres://a:[redacted:password]@h/db"),
            ("postgres://a:b'c@h/db", "postgres://a:[redacted:password]@h/db"),
            ("'postgres://a:pw@h/db' next", "'postgres://a:[redacted:password]@h/db' next"),
            ("Server=h;PWD={pa;ss};Database=x", "Server=h;PWD=[redacted:password];Database=x"),
            ("PWD={a;b}c};", "PWD=[redacted:password];"),
            ("PWD={a}}b};", "PWD=[redacted:password];"),
            ("PWD={a}};b};", "PWD=[redacted:password];"),
            (r#"Server=h;Password="a"";b";x=1"#, "Server=h;Password=[redacted:password];x=1"),
            (r"host=h password=a\ b dbname=x", "host=h password=[redacted:password] dbname=x"),
            (r"Server=h;Password='a\';b';x=1", "Server=h;Password=[redacted:password];x=1"),
            ("postgres://user:pa?ss@h/db", "postgres://user:[redacted:password]@h/db"),
            ("postgres://user:pa#ss@h/db", "postgres://user:[redacted:password]@h/db"),
            ("mysql://root:p?w@h:3306/db", "mysql://root:[redacted:password]@h:3306/db"),
            ("redis://:a#b@h:6379", "redis://:[redacted:password]@h:6379"),
            ("jdbc:oracle:thin:scott/tiger@h:1521:orcl", "jdbc:oracle:thin:scott/[redacted:password]@h:1521:orcl"),
            ("jdbc:oracle:thin:scott/tiger@//h:1521/svc", "jdbc:oracle:thin:scott/[redacted:password]@//h:1521/svc"),
            ("JDBC:Oracle:Thin:scott/ti/g@r@h/svc", "JDBC:Oracle:Thin:scott/[redacted:password]@h/svc"),
            (r#"jdbc:oracle:thin:scott/"ti@g er"@h/svc"#, "jdbc:oracle:thin:scott/[redacted:password]@h/svc"),
            (
                "jdbc:oracle:oci:app/pw@(DESCRIPTION=(ADDRESS=(HOST=h)(PORT=1521)))",
                "jdbc:oracle:oci:app/[redacted:password]@(DESCRIPTION=(ADDRESS=(HOST=h)(PORT=1521)))",
            ),
            ("url='jdbc:oracle:thin:a/b@h' next", "url='jdbc:oracle:thin:a/[redacted:password]@h' next"),
            (r#"["jdbc:oracle:thin:a/b@h","u@v"]"#, r#"["jdbc:oracle:thin:a/[redacted:password]@h","u@v"]"#),
            // A quote that never closes is part of the password, which runs to the token's last @.
            (r#"jdbc:oracle:thin:a/"ti@ger@h"#, "jdbc:oracle:thin:a/[redacted:password]@h"),
            // A quote inside a token its own quote opened is the password's.
            ("'jdbc:oracle:thin:a/p'w@h'", "'jdbc:oracle:thin:a/[redacted:password]@h'"),
            (r#""jdbc:oracle:thin:a/p"w@h""#, r#""jdbc:oracle:thin:a/[redacted:password]@h""#),
            // OCI's local default names no host: the whole token is the password.
            ("jdbc:oracle:oci:scott/tiger", "jdbc:oracle:oci:scott/[redacted:password]"),
            ("'jdbc:oracle:oci:scott/tiger' x", "'jdbc:oracle:oci:scott/[redacted:password]' x"),
            // A descriptor's own @ is where it points, not the password's.
            (
                "jdbc:oracle:thin:app/pw@(DESCRIPTION=(CONNECT_DATA=(SERVICE_NAME=a@b)))",
                "jdbc:oracle:thin:app/[redacted:password]@(DESCRIPTION=(CONNECT_DATA=(SERVICE_NAME=a@b)))",
            ),
        ];
        let wrong: Vec<String> = masked
            .iter()
            .filter(|(text, want)| m(text) != *want)
            .map(|(text, _)| format!("{text} → {}", m(text)))
            .collect();
        assert!(wrong.is_empty(), "masked wrongly:\n{}", wrong.join("\n"));
        let plain = [
            "http://127.0.0.1:1/a@b",
            "http://127.0.0.1:8080",
            "http://h/x?to=a@b",
            "http://h?to=a:b@c",
            "http://h/x@y",
            "ssh://git@h/repo",
            "host=h user=app dbname=app",
            "a=b&c=d",
            "/tmp/kind-a.kubeconfig",
            "postgres://app:[redacted:password]@h/app",
            "https://[redacted:userinfo]@h/x",
            "app:[redacted:password]@tcp(h:1)/app",
            "host=h password=[redacted:password]",
            "Server=h;Password=[redacted:password];",
            "https://h:8443/x@y",
            "Server=h;Database=app;",
            "jdbc:oracle:thin:@//h:1521/svc",
            "jdbc:oracle:thin:@h:1521:orcl",
            "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(HOST=h))(CONNECT_DATA=(SERVICE_NAME=a@b)))",
            "jdbc:oracle:thin:scott/[redacted:password]@h/svc",
            // The wallet or OS-auth form has no password to mask.
            "jdbc:oracle:thin:/@h:1521/svc",
            "jdbc:oracle:oci:/@(DESCRIPTION=(ADDRESS=(HOST=h)))",
        ];
        for text in plain {
            assert_eq!(m(text), text, "{text}");
        }
    }
}
