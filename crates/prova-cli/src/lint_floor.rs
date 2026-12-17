//! `prova package lint`'s floor check: the core APIs a package's Lua calls, each with the release that
//! first shipped it (`library/since.toml`), against the lowest prova its `[requires] prova` admits.
//!
//! It reads module functions only (`shell.run`, `prova.fs.copy`): a method's receiver has no type in the
//! source, and a field is a table key anyone may use. A `[since]` row is exact, so a floor below it is a
//! defect; a `[stubbed]` row is an upper bound (the first release whose stubs carried it), so it is said
//! as a warning, never a failure.

use std::path::Path;

/// One API a package calls, and when it shipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    pub api: String,
    pub since: prova_core::help::Since,
}

/// What lint says about a package's floor.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Finding {
    /// A floor below an exact `[since]` row: the package fails on a prova it says it supports.
    pub errors: Vec<String>,
    /// A floor below a `[stubbed]` row (an upper bound), or no `[requires] prova` at all.
    pub warnings: Vec<String>,
}

/// The module functions in the core surface, as `(module, name)`: `shell.run` is `("shell", "run")`.
fn module_functions() -> Vec<String> {
    prova_core::help::core_entries()
        .into_iter()
        .map(|e| e.name)
        .filter(|n| !n.contains(':') && n.contains('.') && n.chars().next().is_some_and(|c| c.is_ascii_lowercase()))
        .collect()
}

/// Lua source with its comments and string literals blanked (each byte a space, newlines kept), so an API
/// named in a comment, a message or a `[[ ]]` template is no call.
fn code_only(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for c in &mut out[from..to.min(b.len())] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    };
    // `[`, then `level` `=`s, then `[`: the opener of a long bracket, and where its closer ends.
    let long_close = |at: usize| -> Option<usize> {
        let level = b[at + 1..].iter().take_while(|c| **c == b'=').count();
        if b.get(at + 1 + level) != Some(&b'[') {
            return None;
        }
        let close = format!("]{}]", "=".repeat(level));
        let body = at + level + 2;
        Some(text[body..].find(&close).map_or(b.len(), |k| body + k + close.len()))
    };
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'-' if b.get(i + 1) == Some(&b'-') => {
                let end = if b.get(i + 2) == Some(&b'[') { long_close(i + 2) } else { None };
                let end = end.unwrap_or_else(|| text[i..].find('\n').map_or(b.len(), |k| i + k));
                blank(&mut out, i, end);
                i = end;
            }
            b'[' => match long_close(i) {
                Some(end) => {
                    blank(&mut out, i, end);
                    i = end;
                }
                None => i += 1,
            },
            q @ (b'"' | b'\'') => {
                let mut k = i + 1;
                while k < b.len() && b[k] != q && b[k] != b'\n' {
                    k += if b[k] == b'\\' { 2 } else { 1 };
                }
                let end = (k + 1).min(b.len());
                blank(&mut out, i, end);
                i = end;
            }
            _ => i += 1,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Does `code` name `api` (`fs.copy`) as `prova.fs.copy`, or (when `bare`) as itself, never as part of a
/// longer name (`myfs.copy`, `myprova.fs.copy`, `x:fs.copy`)?
fn calls(code: &str, api: &str, bare: bool) -> bool {
    let bytes = code.as_bytes();
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut from = 0;
    while let Some(at) = code[from..].find(api).map(|i| i + from) {
        let end = at + api.len();
        let after_ok = bytes.get(end).is_none_or(|b| !ident(*b));
        let before_ok = match at.checked_sub(1).map(|i| bytes[i]) {
            None => bare,
            Some(b'.') => code[..at]
                .strip_suffix("prova.")
                .is_some_and(|head| head.as_bytes().last().is_none_or(|b| !ident(*b) && *b != b'.' && *b != b':')),
            Some(b) => bare && !ident(b) && b != b':',
        };
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// Does `code` bind `module` itself (`local shell = …`, `local a, fs = …`, `local function json`, or a
/// top-level `fs = …`)? Then its bare `module.fn` is the package's own, not core's.
fn shadows(code: &str, module: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    code.lines().any(|line| {
        let line = line.trim_start();
        let names: &str = if let Some(rest) = line.strip_prefix("local function ") {
            rest.split(|c: char| !ident(c)).next().unwrap_or("")
        } else if let Some(rest) = line.strip_prefix("local ") {
            rest.split('=').next().unwrap_or("")
        } else {
            // A top-level assignment: `fs = …` (not `fs == …`, nor `fs.x = …`).
            let name: String = line.chars().take_while(|c| ident(*c)).collect();
            let after = line[name.len()..].trim_start();
            return name == module && after.starts_with('=') && !after.starts_with("==");
        };
        names.split(',').any(|n| n.trim() == module)
    })
}

/// Every core module function `sources` call, with its since row, and the modules a source shadows (its
/// bare calls to them are not judged).
pub fn uses(sources: &[String]) -> (Vec<Use>, Vec<String>) {
    let code: Vec<String> = sources.iter().map(|s| code_only(s)).collect();
    let mut shadowed = std::collections::BTreeSet::new();
    let used = module_functions()
        .into_iter()
        .filter(|api| {
            let module = api.split('.').next().unwrap_or("");
            code.iter().any(|c| {
                let own = shadows(c, module);
                if own {
                    shadowed.insert(module.to_string());
                }
                calls(c, api, !own)
            })
        })
        .filter_map(|api| prova_core::help::since(&api).map(|since| Use { api, since }))
        .collect();
    (used, shadowed.into_iter().collect())
}

/// The lowest version a `[requires] prova` range admits: the highest of its lower bounds, `None` when it
/// has none (`*`, or only an upper bound).
pub fn floor(req: &str) -> Result<Option<semver::Version>, String> {
    use semver::Op;
    let range = semver::VersionReq::parse(req).map_err(|e| format!("invalid `requires.prova` range {req:?}: {e}"))?;
    let mut low: Option<semver::Version> = None;
    for c in &range.comparators {
        let v = semver::Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
        let bound = match c.op {
            Op::Exact | Op::GreaterEq | Op::Tilde | Op::Caret | Op::Wildcard => Some(v),
            Op::Greater => Some(semver::Version::new(v.major, v.minor, v.patch + 1)),
            _ => None,
        };
        if let Some(b) = bound.filter(|b| low.as_ref().is_none_or(|l| b > l)) {
            low = Some(b);
        }
    }
    Ok(low)
}

/// Judge a package's floor against what it calls. `req` is its `[requires] prova`, if any.
pub fn judge(req: Option<&str>, used: &[Use]) -> Result<Finding, String> {
    let mut finding = Finding::default();
    let version = |u: &Use| semver::Version::parse(&u.since.version).ok();
    // The API each grade needs most: the highest release among them ("next" is past every release).
    let highest = |exact: bool| {
        used.iter().filter(|u| u.since.exact == exact).max_by(|a, b| match (version(a), version(b)) {
            (Some(x), Some(y)) => x.cmp(&y),
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, None) => std::cmp::Ordering::Equal,
        })
    };
    let Some(req) = req else {
        if let Some(top) = highest(true) {
            finding.warnings.push(format!(
                "no `[requires] prova`: {} needs {} or newer, so say `prova = \">= {}\"`",
                top.api, top.since.version, top.since.version
            ));
        }
        return Ok(finding);
    };
    let Some(low) = floor(req)? else {
        // No lower bound: one sentence naming the floor to add, not a finding per API.
        if let Some(top) = highest(true) {
            finding.errors.push(format!(
                "`[requires] prova = {req:?}` names no lower bound, so it admits any prova; {} needs {}: write `>= {}` into it",
                top.api, top.since.version, top.since.version
            ));
        }
        return Ok(finding);
    };
    for exact in [true, false] {
        let Some(top) = highest(exact) else { continue };
        let below = version(top).is_none_or(|v| v > low);
        if !below {
            continue;
        }
        let needs = match top.since.version.as_str() {
            "next" => "the next release".to_string(),
            v => v.to_string(),
        };
        if exact {
            finding.errors.push(format!(
                "`[requires] prova = {req:?}` admits {low}, but {} first shipped in {needs}: raise the floor to `>= {needs}`",
                top.api
            ));
        } else {
            finding.warnings.push(format!(
                "`[requires] prova = {req:?}` admits {low}; {} was in the stubs by {needs} (it may be older), so check it on {low}",
                top.api
            ));
        }
    }
    Ok(finding)
}

/// A package dir's `[requires] prova`, if its prova.toml says one.
pub fn requirement(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("prova.toml")).ok()?;
    let value: toml::Value = text.parse().ok()?;
    value.get("requires")?.get("prova")?.as_str().map(str::to_string)
}

/// The Lua a package's floor is judged over: the linted file, the dir's init.lua, and every `.lua` under
/// its proofs/.
pub fn sources(file: &Path, dir: &Path) -> Vec<String> {
    let mut paths = vec![file.to_path_buf(), dir.join("init.lua")];
    let mut stack = vec![dir.join("proofs")];
    while let Some(d) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&d) else { continue };
        for entry in read.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "lua") {
                paths.push(p);
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths.iter().filter_map(|p| std::fs::read_to_string(p).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uses_of(src: &str) -> Vec<String> {
        uses(&[src.to_string()]).0.into_iter().map(|u| u.api).collect()
    }

    #[test]
    fn a_call_is_found_bare_or_under_prova() {
        assert!(uses_of("local r = shell.run({'ls'})").contains(&"shell.run".to_string()));
        assert!(uses_of("prova.fs.copy(a, b)").contains(&"fs.copy".to_string()));
    }

    #[test]
    fn a_string_or_a_comment_is_no_call() {
        for src in [
            "error('use fs.copy here')",
            "local s = \"fs.copy\"",
            "local tpl = [[ fs.copy(a, b) ]]",
            "local tpl = [==[ x ]] fs.copy(a, b) ]==]",
            "--[[ fs.copy(a, b)\n ]]",
            "-- fs.copy(a, b)",
        ] {
            assert!(!uses_of(src).contains(&"fs.copy".to_string()), "{src}");
        }
        assert!(
            uses_of("local s = 'a\\'b' fs.copy(a, b)").contains(&"fs.copy".to_string()),
            "an escaped quote ends no string"
        );
        assert!(
            uses_of("--[[ c ]] fs.copy(a, b)").contains(&"fs.copy".to_string()),
            "code after a block comment counts"
        );
        assert!(uses_of("t[i] = fs.copy(a, b)").contains(&"fs.copy".to_string()), "an index is no long string");
    }

    #[test]
    fn a_longer_name_is_no_call() {
        assert!(!uses_of("myfs.copy(a, b)").contains(&"fs.copy".to_string()));
        assert!(!uses_of("myprova.fs.copy(a, b)").contains(&"fs.copy".to_string()), "prova. must be the name itself");
        assert!(!uses_of("x.prova.fs.copy(a, b)").contains(&"fs.copy".to_string()));
        assert!(!uses_of("x:fs.copy").contains(&"fs.copy".to_string()));
    }

    #[test]
    fn a_shadowed_module_is_the_packages_own() {
        for src in [
            "local shell = require('mine')\nshell.run('x')",
            "local a, shell = 1, {}\nshell.run('x')",
            "shell = {}\nshell.run('x')",
            "local function shell() end\nshell.run('x')",
        ] {
            let (used, shadowed) = uses(&[src.to_string()]);
            assert!(!used.iter().any(|u| u.api == "shell.run"), "{src}");
            assert_eq!(shadowed, vec!["shell".to_string()], "{src}");
        }
        let (used, _) = uses(&["local shell = {}\nprova.shell.run('x')".to_string()]);
        assert!(used.iter().any(|u| u.api == "shell.run"), "prova.shell is still core");
        let (used, shadowed) = uses(&["local ok = x and\n  shell == nil\nshell.run('x')".to_string()]);
        assert!(used.iter().any(|u| u.api == "shell.run") && shadowed.is_empty(), "a comparison binds nothing");
    }

    #[test]
    fn floor_is_the_highest_lower_bound() {
        let v = |a, b, c| Some(semver::Version::new(a, b, c));
        assert_eq!(floor(">= 0.30.10").unwrap(), v(0, 30, 10));
        assert_eq!(floor(">= 0.30, < 0.31").unwrap(), v(0, 30, 0));
        assert_eq!(floor("^0.30.5").unwrap(), v(0, 30, 5));
        assert_eq!(floor("*").unwrap(), None);
        assert_eq!(floor("< 0.31").unwrap(), None);
    }

    #[test]
    fn no_lower_bound_is_said_once() {
        let f = judge(Some("< 0.31"), &[used("fs.copy", "0.30.27", true), used("fs.glob", "0.30.20", true)]).unwrap();
        assert_eq!(f.errors.len(), 1, "{f:?}");
        assert!(f.errors[0].contains("names no lower bound") && f.errors[0].contains("`>= 0.30.27`"), "{f:?}");
    }

    fn used(api: &str, version: &str, exact: bool) -> Use {
        Use { api: api.into(), since: prova_core::help::Since { version: version.into(), exact } }
    }

    #[test]
    fn a_floor_below_an_exact_row_is_an_error_naming_it() {
        let f =
            judge(Some(">= 0.30.10"), &[used("fs.copy", "0.30.27", true), used("shell.run", "0.1.0", true)]).unwrap();
        assert_eq!(f.errors.len(), 1, "{f:?}");
        assert!(f.errors[0].contains("fs.copy first shipped in 0.30.27"), "{f:?}");
    }

    #[test]
    fn a_floor_at_the_row_passes() {
        let f = judge(Some(">= 0.30.27"), &[used("fs.copy", "0.30.27", true)]).unwrap();
        assert_eq!(f, Finding::default());
    }

    #[test]
    fn a_stubbed_row_only_warns() {
        let f = judge(Some(">= 0.1.0"), &[used("http.get", "0.2.0", false)]).unwrap();
        assert!(f.errors.is_empty() && f.warnings.len() == 1, "{f:?}");
    }

    #[test]
    fn a_next_row_is_past_every_floor() {
        let f = judge(Some(">= 9.0.0"), &[used("watch.file", "next", true)]).unwrap();
        assert!(f.errors[0].contains("the next release"), "{f:?}");
    }
}
