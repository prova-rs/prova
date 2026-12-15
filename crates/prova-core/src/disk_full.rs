//! A host out of room said as the host's, by name: a full disk ([`crate::ledger::INFRA_DISK_FULL`]) or a full file
//! table ([`crate::ledger::INFRA_FILES_FULL`]). The operating system's own words for it in a failure's message decide,
//! and for a disk the room on the volumes a test writes to is said beside them
//! (docs/design/gate-signals.md#a-full-disk-is-the-hosts).
//!
//! The room is never judged. A failing test gives its files back, so by the time its failure is read the disk may
//! look fine, and a check on it would turn a real full disk into a red. Nor is one volume blamed: the words name none.

use std::path::Path;

/// The room a host ran out of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    /// A volume with no room, or a quota reached, which is the same fault by another name.
    Disk,
    /// No file to open: the process's table (EMFILE) or the system's (ENFILE). A host whose other work holds every
    /// file fails a change that opened one more, so it is the host's, as a full disk is (two gates bounced so, 12-15).
    Files,
}

/// The system's words for each room. Read in any case: Go and Node write them without the capital. "too many open
/// files" is both tables' (the system's adds "in system").
const WORDS: &[(Room, &str)] = &[
    (Room::Disk, "no space left on device"),
    (Room::Disk, "disk quota exceeded"),
    (Room::Disk, "disc quota exceeded"),
    (Room::Files, "too many open files"),
];

/// The same by number, as Rust writes an error it had no words for.
#[cfg(unix)]
const NUMBERS: &[(Room, i32)] =
    &[(Room::Disk, libc::ENOSPC), (Room::Disk, libc::EDQUOT), (Room::Files, libc::EMFILE), (Room::Files, libc::ENFILE)];
/// `ERROR_DISK_FULL`, `ERROR_DISK_QUOTA_EXCEEDED` and `ERROR_TOO_MANY_OPEN_FILES`.
#[cfg(not(unix))]
const NUMBERS: &[(Room, i32)] = &[(Room::Disk, 112), (Room::Disk, 1295), (Room::Files, 4)];

/// The first line of `message` that says the host ran out of room, with the room, or `None`.
fn said(message: &str) -> Option<(Room, &str)> {
    message.lines().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let worded = WORDS.iter().find(|(_, w)| lower.contains(w)).map(|(room, _)| *room);
        let numbered =
            || NUMBERS.iter().find(|(_, n)| line.contains(&format!("(os error {n})"))).map(|(room, _)| *room);
        worded.or_else(numbered).map(|room| (room, line.trim()))
    })
}

/// Whether `message` says the host ran out of room.
pub(crate) fn is(message: &str) -> bool {
    said(message).is_some()
}

/// The infra a message that says the host ran out of room is, or `None`: its kind, and the one line its failure opens
/// with: the system's words, then for a disk the room now on each volume a test writes to.
pub(crate) fn infra(message: &str) -> Option<crate::ledger::Infra> {
    let (out_of, words) = said(message)?;
    let (kind, line) = match out_of {
        Room::Disk => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let now = [("the temporary directory", std::env::temp_dir()), ("the working directory", cwd)]
                .iter()
                .map(|(what, dir)| format!("{what} {} has {}", dir.display(), room(dir)))
                .collect::<Vec<_>>()
                .join(", ");
            let kind = crate::ledger::INFRA_DISK_FULL;
            (kind, format!("{kind}: a disk was full, the host's fault: {words} (now {now})"))
        }
        Room::Files => {
            let kind = crate::ledger::INFRA_FILES_FULL;
            (kind, format!("{kind}: no file could be opened, the host's fault: {words}"))
        }
    };
    Some(crate::ledger::Infra { line, kind: Some(kind.to_owned()) })
}

/// The one line a failure that says the host ran out of room opens with, or `None`.
#[cfg(test)]
fn line(message: &str) -> Option<String> {
    infra(message).map(|i| i.line)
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
        for (n, yes) in NUMBERS.iter().map(|(_, n)| (*n, true)).chain([(2, false), (280, false)]) {
            assert_eq!(is(&format!("write failed (os error {n})")), yes, "{n}");
        }
        for other in ["expected 28, got 0", "the store is full", "no space between the words", "error 28"] {
            assert!(!is(other), "{other}");
        }
    }

    #[test]
    fn a_full_file_table_is_its_own_kind_by_words_or_number_and_no_near_miss_is() {
        for full in [
            "open /x/log: Too many open files (os error 24)",
            "Too many open files in system (os error 23)",
            "EMFILE: too many open files, open '/x'",
            "accept tcp: too many open files",
            "spawn failed (os error 24)",
            "read failed (os error 23)",
        ] {
            let infra = infra(full).expect(full);
            assert_eq!(infra.kind.as_deref(), Some(crate::ledger::INFRA_FILES_FULL), "{full}");
            assert!(infra.line.starts_with("files-full: no file could be opened"), "{}", infra.line);
            assert!(infra.line.contains(full.trim()), "the words said: {}", infra.line);
            assert!(!infra.line.contains(" GiB "), "no disk room said for a file table: {}", infra.line);
        }
        for other in ["too many files changed", "open files: 3", "expected 24, got 0", "error 24"] {
            assert!(!is(other), "{other}");
        }
        let disk = infra("No space left on device (os error 28)").expect("a full disk");
        assert_eq!(disk.kind.as_deref(), Some(crate::ledger::INFRA_DISK_FULL));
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
