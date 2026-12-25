//! `io.open`, taken again when the open was interrupted. Lua's own `io` is C's `fopen`, which hands a
//! proof EINTR as it comes. macOS doesn't restart every interrupted `open`, whatever the handler's
//! `SA_RESTART`. So a proof that spawns children and then writes a file read red with "Interrupted
//! system call" (a gate on 2026-12-25). Rust's own `std::fs` already takes it again, so `fs.*` never did.
//! A bounded number of tries, then the last answer as Lua gives it: never a loop without end.

use mlua::{Function, Lua};

/// How many interrupted opens in a row are taken again before the last is said as it came.
pub(crate) const OPEN_TRIES: u32 = 64;

/// `raw` (Lua's own `io.open`), taken again while it answers EINTR, at most [`OPEN_TRIES`] times.
fn retrying(lua: &Lua, raw: Function) -> mlua::Result<Function> {
    let wrap: Function = lua
        .load(
            r"
local open, tries, eintr = ...
return function(...)
  local f, err, code
  for _ = 1, tries do
    f, err, code = open(...)
    if f or code ~= eintr then
      return f, err, code
    end
  end
  return f, err, code
end
",
        )
        .set_name("=prova io.open")
        .into_function()?;
    wrap.call((raw, OPEN_TRIES, libc::EINTR))
}

/// Put the retrying `io.open` in place of Lua's own, when the state has an `io` library.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let Ok(io) = lua.globals().get::<mlua::Table>("io") else { return Ok(()) };
    let raw: Function = io.get("open")?;
    io.set("open", retrying(lua, raw)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A raw open that answers EINTR `interrupted` times, then opens; and how often it was asked.
    fn interrupted(lua: &Lua, interrupted: u32) -> (Function, std::sync::Arc<std::sync::atomic::AtomicU32>) {
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = asked.clone();
        let raw = lua
            .create_function(move |_, ()| {
                let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(if n < interrupted {
                    (None, Some("x.json: Interrupted system call".to_owned()), Some(i64::from(libc::EINTR)))
                } else {
                    (Some("opened".to_owned()), None, None)
                })
            })
            .unwrap();
        (raw, asked)
    }

    /// The gate's red: an open interrupted twice is taken again and opens. SEEN RED with `raw`
    /// handed back unwrapped: the first EINTR is the answer.
    #[test]
    fn an_interrupted_open_is_taken_again() {
        let lua = Lua::new();
        let (raw, asked) = interrupted(&lua, 2);
        let open = retrying(&lua, raw).unwrap();
        let (f, err): (Option<String>, Option<String>) = open.call(()).unwrap();
        assert_eq!((f.as_deref(), err), (Some("opened"), None));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    /// Any other failure is said at once, and an open that is always interrupted is said as it came
    /// after its bound, never a loop without end.
    #[test]
    fn another_failure_is_said_at_once_and_eintr_is_bounded() {
        let lua = Lua::new();
        let (raw, asked) = interrupted(&lua, u32::MAX);
        let (f, err, code): (Option<String>, Option<String>, Option<i64>) =
            retrying(&lua, raw).unwrap().call(()).unwrap();
        assert_eq!((f, code), (None, Some(i64::from(libc::EINTR))));
        assert!(err.unwrap().contains("Interrupted"));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), OPEN_TRIES);

        let missing =
            lua.create_function(|_, ()| Ok((None::<String>, Some("gone: No such file".to_owned()), Some(2)))).unwrap();
        let (f, _err, code): (Option<String>, Option<String>, Option<i64>) =
            retrying(&lua, missing).unwrap().call(()).unwrap();
        assert_eq!((f, code), (None, Some(2)));
    }

    /// Installed, `io.open` still opens a real file and writes it, and says a missing one as Lua does.
    #[test]
    fn installed_it_opens_as_lua_does() {
        let lua = Lua::new();
        install(&lua).unwrap();
        let dir = std::env::temp_dir().join(format!("prova-io-retry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.json");
        lua.load("local p = ...; local f = assert(io.open(p, 'w')); f:write('{}'); f:close()")
            .call::<()>(path.to_str().unwrap())
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        let (f, code): (Option<mlua::Value>, i64) = lua
            .load("local f, _, code = io.open(...); return f, code")
            .call(dir.join("none/x").to_str().unwrap())
            .unwrap();
        assert!(f.is_none());
        assert_eq!(code, i64::from(libc::ENOENT));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
