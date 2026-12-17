//! `unset` on `shell.run` and `shell.spawn`: the names a child's environment loses.

use mlua::{Table, Value};

/// `unset`: names to remove from the child's environment, applied last, so an inherited variable, and one prova
/// sets itself, is gone. A name `env` also sets is refused, by name: one call can't mean both.
pub(super) fn opt_unset(opts: &Option<Table>, site: &str) -> mlua::Result<Vec<String>> {
    let Some(t) = opts else { return Ok(Vec::new()) };
    let names = match t.get::<Value>("unset")? {
        Value::Nil => return Ok(Vec::new()),
        Value::Table(names) => names,
        other => {
            return Err(mlua::Error::RuntimeError(format!(
                "{site}: unset must be a list of variable names, like {{ \"GIT_DIR\" }}, not a {}",
                other.type_name()
            )))
        }
    };
    let set: Vec<String> = match t.get::<Option<Table>>("env")? {
        Some(env) => env.pairs::<String, Value>().map(|p| p.map(|(k, _)| k)).collect::<mlua::Result<_>>()?,
        None => Vec::new(),
    };
    let mut out = Vec::new();
    for name in names.sequence_values::<Value>() {
        let name = match name? {
            Value::String(s) => s.to_str()?.to_string(),
            other => {
                return Err(mlua::Error::RuntimeError(format!(
                    "{site}: unset names variables as strings, not a {}",
                    other.type_name()
                )))
            }
        };
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err(mlua::Error::RuntimeError(format!("{site}: unset: {name:?} is not a variable name")));
        }
        if set.contains(&name) {
            return Err(mlua::Error::RuntimeError(format!(
                "{site}: {name} is both set in env and named in unset; keep one"
            )));
        }
        out.push(name);
    }
    Ok(out)
}
