//! The `semver` namespace: compare versions, and test one against a requirement, in a condition.
//!
//! A reminder that waits on an upstream release, a check on a pinned tool, a registry tag: each
//! compares versions, and without this each hand-rolled a parser. Native because the `semver` crate
//! is already prova's, under capability expressions (`"git >= 1.0, < 3.0"`), so a requirement here
//! reads exactly as it does in `requires` and `must_run`.
//!
//! Lenient where tags are: a leading `v` is dropped and a short version is padded (`v1` is 1.0.0,
//! `0.30` is 0.30.0). Strict where it matters: anything else that doesn't parse raises, naming it,
//! because a comparison that quietly reads garbage as "not newer" would watch forever.

use std::cmp::Ordering;

use mlua::{Lua, Table};

/// Parse a version the way tags are written: `v0.30.22`, `1.2`, `2.0.0-rc.1`.
pub(crate) fn parse(text: &str) -> Result<semver::Version, String> {
    let trimmed = text.trim();
    let bare = trimmed.strip_prefix(['v', 'V']).unwrap_or(trimmed);
    // Pad the numeric core only; a pre-release or build suffix rides along unchanged.
    let split = bare.find(['-', '+']).unwrap_or(bare.len());
    let (core, suffix) = bare.split_at(split);
    let mut parts: Vec<&str> = core.split('.').collect();
    if !parts.is_empty()
        && parts.len() < 3
        && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        while parts.len() < 3 {
            parts.push("0");
        }
    }
    let padded = format!("{}{suffix}", parts.join("."));
    semver::Version::parse(&padded).map_err(|e| format!("semver: {text:?} is not a version ({e})"))
}

fn req(text: &str) -> Result<semver::VersionReq, String> {
    semver::VersionReq::parse(text.trim()).map_err(|e| format!("semver: {text:?} is not a requirement ({e})"))
}

fn two(a: &str, b: &str) -> mlua::Result<Ordering> {
    let a = parse(a).map_err(mlua::Error::RuntimeError)?;
    let b = parse(b).map_err(mlua::Error::RuntimeError)?;
    Ok(a.cmp(&b))
}

pub(crate) fn make(lua: &Lua) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set(
        "parse",
        lua.create_function(|lua, s: String| {
            let v = parse(&s).map_err(mlua::Error::RuntimeError)?;
            let out = lua.create_table()?;
            out.set("major", v.major)?;
            out.set("minor", v.minor)?;
            out.set("patch", v.patch)?;
            out.set("pre", v.pre.as_str())?;
            out.set("text", v.to_string())?;
            Ok(out)
        })?,
    )?;
    t.set("valid", lua.create_function(|_, s: String| Ok(parse(&s).is_ok()))?)?;
    t.set(
        "compare",
        lua.create_function(|_, (a, b): (String, String)| {
            Ok(match two(&a, &b)? {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            })
        })?,
    )?;
    type Pick = fn(Ordering) -> bool;
    let preds: [(&str, Pick); 5] = [
        ("gt", |o| o == Ordering::Greater),
        ("gte", |o| o != Ordering::Less),
        ("lt", |o| o == Ordering::Less),
        ("lte", |o| o != Ordering::Greater),
        ("eq", |o| o == Ordering::Equal),
    ];
    for (name, pick) in preds {
        t.set(name, lua.create_function(move |_, (a, b): (String, String)| Ok(pick(two(&a, &b)?)))?)?;
    }
    t.set(
        "satisfies",
        lua.create_function(|_, (v, r): (String, String)| {
            let v = parse(&v).map_err(mlua::Error::RuntimeError)?;
            Ok(req(&r).map_err(mlua::Error::RuntimeError)?.matches(&v))
        })?,
    )?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn tags_parse_leniently_and_garbage_does_not() {
        assert_eq!(parse("v0.30.22").unwrap().to_string(), "0.30.22");
        assert_eq!(parse("v1").unwrap().to_string(), "1.0.0");
        assert_eq!(parse("0.30").unwrap().to_string(), "0.30.0");
        assert_eq!(parse("2.0-rc.1").unwrap().to_string(), "2.0.0-rc.1");
        assert!(parse("latest").is_err());
        assert!(parse("").is_err());
    }
}
