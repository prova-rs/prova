//! A full disk said as the host's, by name ([`crate::ledger::INFRA_DISK_FULL`]): the operating system's own words for
//! it in a failure's message decide, and the room on the volumes a test writes to is said beside them
//! (docs/design/gate-signals.md#a-full-disk-is-the-hosts).
//!
//! The room is never judged. A failing test gives its files back, so by the time its failure is read the disk may
//! look fine, and a check on it would turn a real full disk into a red. Nor is one volume blamed: the words name none.

use std::path::Path;

/// The system's words for a volume with no room, and for a quota reached, which is the same fault by another name.
/// Read in any case: Go and Node write them without the capital.
const WORDS: &[&str] = &["no space left on device", "disk quota exceeded", "disc quota exceeded"];

/// The same two by number, as Rust writes an error it had no words for.
#[cfg(unix)]
const NUMBERS: &[i32] = &[libc::ENOSPC, libc::EDQUOT];
/// `ERROR_DISK_FULL` and `ERROR_DISK_QUOTA_EXCEEDED`.
#[cfg(not(unix))]
const NUMBERS: &[i32] = &[112, 1295];

/// The first line of `message` that says a disk was full, or `None`.
fn said(message: &str) -> Option<&str> {
    let numbered = |line: &str| NUMBERS.iter().any(|n| line.contains(&format!("(os error {n})")));
    let worded = |line: &str| {
        let line = line.to_ascii_lowercase();
        WORDS.iter().any(|w| line.contains(w))
    };
    message.lines().find(|line| worded(line) || numbered(line)).map(str::trim)
}

/// Whether `message` says a disk was full.
pub(crate) fn is(message: &str) -> bool {
    said(message).is_some()
}

/// The one line a disk-full failure opens with, or `None` when `message` doesn't say a disk was full: the system's
/// words, then the room now on each volume a test writes to.
pub(crate) fn line(message: &str) -> Option<String> {
    let words = said(message)?;
    let cwd = std::env::current_dir().unwrap_or_default();
    let room = [("the temporary directory", std::env::temp_dir()), ("the working directory", cwd)]
        .iter()
        .map(|(what, dir)| format!("{what} {} has {}", dir.display(), room(dir)))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!("{}: a disk was full, the host's fault: {words} (now {room})", crate::ledger::INFRA_DISK_FULL))
}

/// `dir`'s volume, free of its size.
fn room(dir: &Path) -> String {
    match (fs2::available_space(dir), fs2::total_space(dir)) {
        (Ok(free), Ok(size)) => format!("{} free of {}", gib(free), gib(size)),
        (Err(e), _) | (_, Err(e)) => format!("a size that can't be read ({e})"),
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1 << 30))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_own_words_say_a_full_disk_and_no_near_miss_does() {
        for full in [
            "write /x/log: No space left on device (os error 28)",
            r#"Os { code: 28, kind: StorageFull, message: "No space left on device" }"#,
            "OSError: [Errno 28] No space left on device: '/x'",
            "ENOSPC: no space left on device, write",
            "write /x: no space left on device",
            "Disc quota exceeded (os error 69)",
            "Disk quota exceeded (os error 122)",
        ] {
            assert!(is(full), "{full}");
            assert!(is(&format!("the store opens\n  {full}\nstack traceback:")), "on any line: {full}");
        }
        for (n, yes) in NUMBERS.iter().map(|n| (*n, true)).chain([(2, false), (280, false)]) {
            assert_eq!(is(&format!("write failed (os error {n})")), yes, "{n}");
        }
        for other in ["expected 28, got 0", "the store is full", "no space between the words", "error 28"] {
            assert!(!is(other), "{other}");
        }
    }

    #[test]
    fn the_line_says_the_words_and_the_room_on_both_volumes() {
        let line = line("open: ok\nwrite /x/log: No space left on device (os error 28)\nmore").expect("a full disk");
        assert!(line.starts_with("disk-full: a disk was full"), "{line}");
        assert!(line.contains("write /x/log: No space left on device (os error 28)"), "{line}");
        assert_eq!(line.matches(" GiB free of ").count(), 2, "{line}");
        assert!(!line.contains('\n'), "one line: {line}");
        assert_eq!(super::line("expected 2, got 1"), None);
    }
}
