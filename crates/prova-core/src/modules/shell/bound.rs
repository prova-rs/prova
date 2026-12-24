//! A bounded command that finished, or the bound that ended it, as the error naming its kind: idle, wall or mute,
//! and whether the host stalled it rather than its own code.

use super::{sampler, tail, CommandSpec, RunOpts, Supervised};

/// The heading of a killed conduct's last section: its processes' states and stacks, read after the
/// bound fired and before the kill, so a hang no one can reproduce still says where it waited.
const WHERE_IT_WAS: &str = "--- where it was, before the kill ---\n";

/// The output of a bounded command that finished, or the bound that ended it, as an error naming its kind. A bound
/// that ended a command stalled on the host ([`host_stall`]) is said as that, and is infra by its type as well as a
/// timeout: its code never ran to be judged.
pub(super) fn finished(supervised: Supervised, cmd: &CommandSpec, o: &RunOpts) -> mlua::Result<std::process::Output> {
    match supervised {
        Supervised::Finished(output) => Ok(output),
        Supervised::Idle { stdout, stderr, seen } => {
            let idle = o.idle_timeout.unwrap_or_default();
            let stall = host_stall(&stdout, &stderr, &seen);
            Err(crate::timed_out::past_stalled(
                "idle_timeout",
                format!(
                    "shell.run: no output and no CPU progress for {idle:?} (idle_timeout) — \
                     killed as dead{}: {cmd}\n\
                     --- stderr tail ---\n{}\n--- stdout tail ---\n{}\n{WHERE_IT_WAS}{}",
                    if stall { STALLED } else { "" },
                    tail(&String::from_utf8_lossy(&stderr), 4096),
                    tail(&String::from_utf8_lossy(&stdout), 4096),
                    seen.text,
                ),
                stall,
            ))
        }
        Supervised::Wall { stdout, stderr, seen } => {
            let budget = o.timeout.unwrap_or_default();
            let stall = host_stall(&stdout, &stderr, &seen);
            Err(crate::timed_out::past_stalled(
                "timeout",
                format!(
                    "shell.run timed out after {budget:?}{}: {cmd}\n\
                     --- stderr tail ---\n{}\n--- stdout tail ---\n{}\n{WHERE_IT_WAS}{}",
                    if stall { STALLED } else { "" },
                    tail(&String::from_utf8_lossy(&stderr), 4096),
                    tail(&String::from_utf8_lossy(&stdout), 4096),
                    seen.text,
                ),
                stall,
            ))
        }
        // No tails to show, and their absence IS the report: this command never spoke, so it
        // never started. Said as a different sentence from a timeout on purpose — "slow" and
        // "never answered" send an operator to different places.
        Supervised::Mute { seen } => {
            let bound = o.first_byte.unwrap_or_default();
            let stall = host_stall(&[], &[], &seen);
            Err(crate::timed_out::past_stalled(
                "first_byte",
                format!(
                    "shell.run: no output at all within {bound:?} (first_byte){} — the command never \
                     answered, so it never started: {cmd}\n{WHERE_IT_WAS}{}",
                    if stall { STALLED } else { "" },
                    seen.text,
                ),
                stall,
            ))
        }
    }
}

/// How a bound's first line says a command stalled on the host.
const STALLED: &str =
    ", stalled on the host (an uninterruptible wait, no word, no stack: its code never ran to be judged)";

/// Whether a command killed at its bound was stalled on the host, never its own: its process sat in an uninterruptible
/// wait and gave up no stack ([`sampler::stalled`]), and it said nothing on either stream. Pure. A word on stdout or
/// stderr is the command's own, so it stays a timeout the proof judges.
fn host_stall(stdout: &[u8], stderr: &[u8], seen: &sampler::Seen) -> bool {
    let silent = |b: &[u8]| b.iter().all(u8::is_ascii_whitespace);
    seen.stalled && silent(stdout) && silent(stderr)
}
