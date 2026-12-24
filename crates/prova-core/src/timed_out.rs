//! A wait whose bound passed, told by its error's type (`prova.timed_out`), never by its words
//! (docs/design/agent-ergonomics.md#a-timeout-is-told-by-kind).

/// The error of a wait that ran past a bound it was given.
#[derive(Debug)]
struct TimedOut {
    /// The option that names the bound: `timeout`, or `shell.run`'s `idle_timeout` and `first_byte`.
    bound: &'static str,
    message: String,
    /// What it waited on was stalled on the host, never running its own code: infra of kind [`HOST_STALL`].
    stalled: bool,
}

/// The infra kind of a wait whose subject stalled on the host (an uninterruptible wait, no word, no stack). It is no
/// kind a change can cause, so a gate paces it and holds it at its count (Herald's INFRA_HOLD_AFTER), never a red.
pub(crate) const HOST_STALL: &str = "host-stall";

impl std::fmt::Display for TimedOut {
    /// As `mlua::Error::RuntimeError` prints itself, so a message reads as it did before it had a type.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "runtime error: {}", self.message)
    }
}

impl std::error::Error for TimedOut {}

/// The error of a wait whose `timeout` passed.
pub(crate) fn timeout(message: impl Into<String>) -> mlua::Error {
    past("timeout", message)
}

/// The error of a wait that ran past the bound its option `bound` names.
pub(crate) fn past(bound: &'static str, message: impl Into<String>) -> mlua::Error {
    past_stalled(bound, message, false)
}

/// The error of a wait past the bound `bound` names, `stalled` when what it waited on stalled on the host.
pub(crate) fn past_stalled(bound: &'static str, message: impl Into<String>, stalled: bool) -> mlua::Error {
    mlua::Error::external(TimedOut { bound, message: message.into(), stalled })
}

/// Whether `err` is a wait whose subject stalled on the host, found by type down the error's own chain. Its first
/// line is the infra line ([`crate::engine::infra_cause`] reads it as kind [`HOST_STALL`]).
pub(crate) fn stalled_line(err: &mlua::Error) -> Option<String> {
    match err {
        mlua::Error::ExternalError(e) => e
            .downcast_ref::<TimedOut>()
            .filter(|t| t.stalled)
            .map(|t| t.message.lines().next().unwrap_or_default().trim().to_owned()),
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => stalled_line(cause),
        _ => None,
    }
}

/// The bound that passed, when `err` is a wait's timeout, found by type down the error's own chain.
pub(crate) fn bound_of(err: &mlua::Error) -> Option<&'static str> {
    match err {
        mlua::Error::ExternalError(e) => e.downcast_ref::<TimedOut>().map(|t| t.bound),
        mlua::Error::CallbackError { cause, .. } | mlua::Error::WithContext { cause, .. } => bound_of(cause),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_is_found_by_type_and_reads_as_a_runtime_error_does() {
        let typed = past("idle_timeout", "recv: timed out after 5s");
        let plain = mlua::Error::RuntimeError("recv: timed out after 5s".into());
        assert_eq!(typed.to_string(), plain.to_string(), "the words are the same");
        assert_eq!(bound_of(&typed), Some("idle_timeout"));
        assert_eq!(bound_of(&plain), None, "its words alone are nothing");
        let lua = mlua::Lua::new();
        let wait =
            lua.create_function(|_, ()| -> mlua::Result<()> { Err(timeout("recv: timed out after 5s")) }).unwrap();
        let raised = wait.call::<()>(()).unwrap_err();
        assert!(matches!(raised, mlua::Error::CallbackError { .. }), "wrapped, as Lua raises it: {raised:?}");
        assert_eq!(bound_of(&raised), Some("timeout"));
        assert_eq!(stalled_line(&raised), None, "a plain timeout is no stall");
    }

    /// A timeout whose subject stalled on the host is still a timeout by type, and says its stall by type too, its
    /// first line the infra line (horai's gate 02c22f098960).
    #[test]
    fn a_stalled_timeout_is_a_timeout_and_a_stall() {
        let lua = mlua::Lua::new();
        let wait = lua
            .create_function(|_, ()| -> mlua::Result<()> {
                Err(past_stalled(
                    "timeout",
                    "shell.run timed out after 30s, stalled on the host: horai\n--- stderr",
                    true,
                ))
            })
            .unwrap();
        let raised = wait.call::<()>(()).unwrap_err();
        assert_eq!(bound_of(&raised), Some("timeout"));
        assert_eq!(stalled_line(&raised).as_deref(), Some("shell.run timed out after 30s, stalled on the host: horai"));
    }
}
