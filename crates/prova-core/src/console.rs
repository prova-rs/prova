//! What prova prints, masked (docs/design/gate-signals.md#console-is-redacted).
//!
//! In CI a run's console is the job log, which anyone who can read the repository can see, so it is
//! masked like every artifact: the same [`Redactor`](crate::redact::Redactor), applied to each line
//! before it is written. Nothing in prova reaches the terminal another way, by construction:
//! `clippy.toml` disallows `println!`, `print!`, `eprintln!`, `eprint!`, `std::io::stdout` and
//! `std::io::stderr`, and the workspace gates on clippy at `-D warnings`. Their masked twins are
//! [`outln!`](crate::outln), [`out!`](crate::out), [`errln!`](crate::errln) and [`err!`](crate::err),
//! and a writer is wrapped in [`Masked`] (or taken from [`stdout`] and [`stderr`]).
//!
//! One line passes whole: a GitHub Actions `::add-mask::<value>` command, which registers the value
//! with the runner (which never shows that line). Masking it would register the mask instead of the
//! secret, and the secret would then show unmasked wherever prova can't name it.
//!
//! What is written raw is written on purpose, with `#[allow(clippy::disallowed_…, reason = "…")]` at
//! the site, so every exception shows in its diff.

use std::fmt;
use std::io::{self, Write};

use crate::redact::Redactor;

/// The workflow command that registers a mask with GitHub Actions.
const ADD_MASK: &str = "::add-mask::";

/// `text` as it may be shown: each line through this process's redactor, except an `::add-mask::`
/// command, which passes whole.
pub fn mask(text: &str) -> String {
    let redactor = Redactor::from_env();
    text.split_inclusive('\n')
        .map(|line| if line.trim_start().starts_with(ADD_MASK) { line.to_string() } else { redactor.apply(line) })
        .collect()
}

/// This process's standard output, every line masked before it is written.
#[allow(clippy::disallowed_methods, reason = "the one place stdout is taken: wrapped in Masked")]
pub fn stdout() -> Masked<io::Stdout> {
    Masked::new(io::stdout())
}

/// This process's standard error, every line masked before it is written.
#[allow(clippy::disallowed_methods, reason = "the one place stderr is taken: wrapped in Masked")]
pub fn stderr() -> Masked<io::Stderr> {
    Masked::new(io::stderr())
}

/// Whether standard output is a terminal (masking doesn't change the answer).
#[allow(clippy::disallowed_methods, reason = "reads the stream's kind; writes nothing")]
pub fn stdout_is_terminal() -> bool {
    use std::io::IsTerminal as _;
    io::stdout().is_terminal()
}

/// Whether standard error is a terminal (masking doesn't change the answer).
#[allow(clippy::disallowed_methods, reason = "reads the stream's kind; writes nothing")]
pub fn stderr_is_terminal() -> bool {
    use std::io::IsTerminal as _;
    io::stderr().is_terminal()
}

/// A child's stream left on the terminal, unmasked. Only for a child prova runs for itself (a build, a
/// cargo listing, a stdio double's own server), never for a proof's command, which `shell.run` pipes; say
/// at the call why it is safe.
#[allow(clippy::disallowed_methods, reason = "the one named passthrough; each caller says why")]
pub fn passthrough() -> std::process::Stdio {
    std::process::Stdio::inherit()
}

/// Write `args` to standard output, masked, then a newline when `newline`. The body of `outln!` and `out!`.
#[doc(hidden)]
pub fn write_out(args: fmt::Arguments, newline: bool) {
    let mut out = stdout();
    let wrote = if newline { writeln!(out, "{args}") } else { write!(out, "{args}") };
    if let Err(e) = wrote.and_then(|()| out.flush()) {
        // As `println!` does, word for word: a caller that maps a closed pipe to its exit reads these words.
        panic!("failed printing to stdout: {e}");
    }
}

/// Write `args` to standard error, masked, then a newline when `newline`. The body of `errln!` and `err!`.
#[doc(hidden)]
pub fn write_err(args: fmt::Arguments, newline: bool) {
    let mut err = stderr();
    let wrote = if newline { writeln!(err, "{args}") } else { write!(err, "{args}") };
    if let Err(e) = wrote.and_then(|()| err.flush()) {
        panic!("failed printing to stderr: {e}");
    }
}

/// `println!`, masked.
#[macro_export]
macro_rules! outln {
    () => { $crate::console::write_out(format_args!(""), true) };
    ($($arg:tt)*) => { $crate::console::write_out(format_args!($($arg)*), true) };
}

/// `print!`, masked.
#[macro_export]
macro_rules! out {
    ($($arg:tt)*) => { $crate::console::write_out(format_args!($($arg)*), false) };
}

/// `eprintln!`, masked.
#[macro_export]
macro_rules! errln {
    () => { $crate::console::write_err(format_args!(""), true) };
    ($($arg:tt)*) => { $crate::console::write_err(format_args!($($arg)*), true) };
}

/// `eprint!`, masked.
#[macro_export]
macro_rules! err {
    ($($arg:tt)*) => { $crate::console::write_err(format_args!($($arg)*), false) };
}

/// A writer that masks each line before it reaches `inner`. Whole lines are written as they end; a
/// partial line waits for its newline or a [`flush`](Write::flush), so a secret written in two
/// pieces of one line is still masked whole. Dropping it flushes.
pub struct Masked<W: Write> {
    inner: W,
    pending: Vec<u8>,
}

impl<W: Write> Masked<W> {
    pub fn new(inner: W) -> Masked<W> {
        Masked { inner, pending: Vec::new() }
    }

    /// The wrapped writer.
    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    fn write_masked(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(bytes);
        self.inner.write_all(mask(&text).as_bytes())
    }
}

impl<W: Write> Write for Masked<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        if let Some(end) = self.pending.iter().rposition(|b| *b == b'\n') {
            let lines: Vec<u8> = self.pending.drain(..=end).collect();
            self.write_masked(&lines)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let partial = std::mem::take(&mut self.pending);
        self.write_masked(&partial)?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for Masked<W> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn through(chunks: &[&str]) -> String {
        let mut m = Masked::new(Vec::new());
        for c in chunks {
            m.write_all(c.as_bytes()).unwrap();
        }
        m.flush().unwrap();
        String::from_utf8(m.get_ref().clone()).unwrap()
    }

    #[test]
    fn a_token_shape_is_masked_even_split_across_writes_of_one_line() {
        let gh = format!("ghp_{}", "A1".repeat(18));
        let (a, b) = gh.split_at(10);
        assert_eq!(through(&["x ", a, b, " y\n"]), "x [redacted:github-token] y\n");
    }

    #[test]
    fn an_add_mask_command_passes_whole_and_its_neighbours_do_not() {
        let gh = format!("ghp_{}", "B2".repeat(18));
        let text = format!("::add-mask::{gh}\nsaw {gh}\n");
        assert_eq!(through(&[&text]), format!("::add-mask::{gh}\nsaw [redacted:github-token]\n"));
    }

    #[test]
    fn a_partial_line_waits_for_flush_and_is_masked_then() {
        let mut m = Masked::new(Vec::new());
        m.write_all(b"no newline yet").unwrap();
        assert!(m.get_ref().is_empty(), "held until its newline or a flush");
        m.flush().unwrap();
        assert_eq!(m.get_ref(), b"no newline yet");
    }
}
