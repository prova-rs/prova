//! A command asked one question, within a bound: what version control says of a tree, and the bytes of a pinned page.

use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// Why a command gave no output to use: `why`, and the `code` it exited with when it ended by itself.
pub(crate) struct Failed {
    pub why: String,
    pub code: Option<i32>,
}

impl From<String> for Failed {
    fn from(why: String) -> Failed {
        Failed { why, code: None }
    }
}

/// [`answer`], for a caller to whom every failure is one.
pub(crate) fn output(cmd: &mut Command, input: Option<Vec<u8>>, patience: Duration) -> Result<Vec<u8>, String> {
    answer(cmd, input, patience).map_err(|failed| failed.why)
}

/// `cmd`'s stdout, `input` written to its stdin, within `patience`: past it the command, and whatever it started, is
/// killed and the wait is an error naming the bound, never a hang. A nonzero exit is an error with its first stderr line.
pub(crate) fn answer(cmd: &mut Command, input: Option<Vec<u8>>, patience: Duration) -> Result<Vec<u8>, Failed> {
    answer_at_most(cmd, input, patience, u64::MAX)
}

/// [`answer`], keeping at most `at_most` bytes of its stdout: one past that, the command and whatever it started are
/// killed at once and the answer is an error naming the size, so a command that streams is never held whole in memory
/// until its time bound.
pub(crate) fn answer_at_most(
    cmd: &mut Command,
    input: Option<Vec<u8>>,
    patience: Duration,
    at_most: u64,
) -> Result<Vec<u8>, Failed> {
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let deadline = Instant::now() + patience;
    let mut child = cmd.spawn().map_err(|e| format!("could not start: {e}"))?;
    if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let out = read_aside(child.stdout.take().ok_or_else(|| "no stdout".to_string())?, at_most);
    let err = read_aside(child.stderr.take().ok_or_else(|| "no stderr".to_string())?, u64::MAX);
    let left = || deadline.saturating_duration_since(Instant::now());
    let stopped = |child: &mut Child| {
        kill_group(child);
        let _ = child.wait();
        format!("gave no answer within {patience:?}, so it was stopped")
    };
    let Ok(read) = out.recv_timeout(left()) else { return Err(stopped(&mut child).into()) };
    // Past its size the command is stopped now: it is still writing, so waiting for its end would wait out the bound.
    if let Err(past) = &read {
        if past.kind() == std::io::ErrorKind::FileTooLarge {
            kill_group(&mut child);
            let _ = child.wait();
            return Err(format!("it answered {past}, so it was stopped").into());
        }
    }
    let Some(status) = ended_by(&mut child, deadline)? else { return Err(stopped(&mut child).into()) };
    let out = read.map_err(|e| format!("reading its output: {e}"))?;
    if status.success() {
        return Ok(out);
    }
    // A child it left behind may keep stderr open: the words are worth that wait, never more than the bound.
    let said = err.recv_timeout(left()).ok().and_then(Result::ok).unwrap_or_default();
    let why = format!("{status}: {}", String::from_utf8_lossy(&said).lines().next().unwrap_or(""));
    Err(Failed { why, code: status.code() })
}

/// Everything `from` gives, read to its end on a thread of its own, up to `at_most` bytes: one past them is an error of
/// kind `FileTooLarge` naming the size, and the read stops there.
fn read_aside(from: impl Read + Send + 'static, at_most: u64) -> Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let read = from.take(at_most.saturating_add(1)).read_to_end(&mut out).and_then(|_| {
            if u64::try_from(out.len()).unwrap_or(u64::MAX) > at_most {
                Err(std::io::Error::new(std::io::ErrorKind::FileTooLarge, format!("more than {at_most} bytes")))
            } else {
                Ok(out)
            }
        });
        // Unheard only once the asker has stopped waiting.
        let _ = tx.send(read);
    });
    rx
}

/// How `child` ended, or `None` when it is still running at `deadline`. Its output is already at its end, so it has
/// nearly always ended too: the poll is for one that closes its output and runs on.
fn ended_by(child: &mut Child, deadline: Instant) -> Result<Option<ExitStatus>, String> {
    loop {
        match child.try_wait().map_err(|e| format!("waiting on it: {e}"))? {
            Some(status) => return Ok(Some(status)),
            None if Instant::now() >= deadline => return Ok(None),
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Kill `child` and everything in the group it leads.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: the group is the one `output` made this child lead, and the child isn't reaped yet, so its id is
        // still its own; a group already gone answers ESRCH.
        unsafe {
            libc::killpg(pid, libc::SIGKILL);
        }
        return;
    }
    let _ = child.kill();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str, patience: Duration) -> Result<Vec<u8>, String> {
        output(Command::new("sh").args(["-c", script]), None, patience)
    }

    /// A command past its bound is stopped and named, never waited on.
    #[test]
    fn a_command_past_its_bound_is_stopped_and_named() {
        let err = sh("exec sleep 30", Duration::from_millis(50)).unwrap_err();
        assert!(err.contains("within 50ms"), "{err}");
    }

    /// One that closes its output and runs on is past its bound too. Red with the wait after the output unbounded.
    #[test]
    fn a_command_that_closes_its_output_and_runs_on_is_stopped() {
        let err = sh("exec >&- 2>&-; exec sleep 30", Duration::from_millis(50)).unwrap_err();
        assert!(err.contains("within 50ms"), "{err}");
    }

    /// What it started goes with it. Red with only the child killed: its sleep keeps the fifo's write end open, so the
    /// read of it never ends. Judged by value after the stop, whenever the shell got to its fork: the row opens and
    /// closes a write end of its own, so the read ends at once unless a survivor still holds one. A loaded host once
    /// stopped the shell before it forked, and the read waited for a writer that never came.
    #[test]
    fn what_a_stopped_command_started_is_stopped_too() {
        what_a_stopped_command_started(Duration::from_millis(300));
    }

    /// The same, stopped before the shell can have forked its sleep: nothing was started, so nothing is left, and the
    /// row still ends. Red with the read waiting for a writer of the command's.
    #[test]
    fn a_command_stopped_before_it_started_anything_leaves_nothing() {
        what_a_stopped_command_started(Duration::ZERO);
    }

    fn what_a_stopped_command_started(patience: Duration) {
        let fifo =
            std::env::temp_dir().join(format!("prova-bounded-ut-{}-{}", std::process::id(), patience.as_millis()));
        let _ = std::fs::remove_file(&fifo);
        assert!(Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        // The read end is open before anything can write, so no writer, ours or the command's, can come and go unseen.
        // A read whose end opened only after the last writer closed waits for a writer that never comes: macOS doesn't
        // call that the end (seen 4 in 60 with the read opened on a thread of its own).
        let mut read_end = {
            use std::os::unix::fs::OpenOptionsExt as _;
            std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(&fifo).unwrap()
        };
        let err = sh(&format!("sleep 30 > '{}' & wait", fifo.display()), patience).unwrap_err();
        assert!(err.contains("so it was stopped"), "{err}");
        // Our own writer, opened and closed, so the read has had a writer whatever the command reached: it ends at our
        // close unless one of the command's still holds the fifo.
        drop(std::fs::OpenOptions::new().write(true).open(&fifo).unwrap());
        {
            use std::os::fd::AsRawFd as _;
            let fd = read_end.as_raw_fd();
            // SAFETY: fcntl on a descriptor this row opened and still holds, clearing O_NONBLOCK so the read waits.
            unsafe { libc::fcntl(fd, libc::F_SETFL, libc::fcntl(fd, libc::F_GETFL) & !libc::O_NONBLOCK) };
        }
        let (tx, held) = channel();
        std::thread::spawn(move || tx.send(std::io::Read::read_to_end(&mut read_end, &mut Vec::new()).map(|_| ())));
        assert!(held.recv_timeout(Duration::from_secs(10)).is_ok(), "the sleep it left holds the fifo open");
        let _ = std::fs::remove_file(&fifo);
    }

    /// A command that answers more than the bytes asked for is stopped at once and named by its cap, never held whole
    /// until its time bound. Red with the output read to its end: the stream runs to the 10 s bound, said by time.
    #[test]
    fn an_answer_past_its_size_is_stopped_and_named() {
        let clock = prova_clock::Clock::system();
        let started = clock.now_mono();
        let err =
            answer_at_most(Command::new("sh").args(["-c", "exec cat /dev/zero"]), None, Duration::from_secs(10), 4096)
                .err()
                .map(|f| f.why)
                .unwrap_or_default();
        assert!(err.contains("more than 4096 bytes"), "{err}");
        let took = clock.now_mono().saturating_since(started);
        assert!(took < Duration::from_secs(5), "stopped at its size, not its time: {took:?}");
        let small = answer_at_most(Command::new("sh").args(["-c", "printf abc"]), None, Duration::from_secs(10), 3);
        assert_eq!(small.ok(), Some(b"abc".to_vec()), "an answer of exactly its size is kept");
    }

    /// A refusal carries the command's own first word on it.
    #[test]
    fn a_refusal_says_its_first_stderr_line() {
        let err = sh("echo 'no such page' >&2; echo more >&2; exit 3", Duration::from_secs(10)).unwrap_err();
        assert!(err.contains("no such page") && !err.contains("more"), "{err}");
        assert_eq!(sh("printf abc", Duration::from_secs(10)).unwrap(), b"abc");
    }
}
