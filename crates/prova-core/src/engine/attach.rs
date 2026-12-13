//! `t:attach(name, text | { path = p })`: what a test (or its `ctx:on_failure` handler) hands the report beside its
//! verdict. The bytes are copied at once into the run's own directory, so a teardown that deletes the source loses
//! nothing, and the report names the copy (docs/design/kubernetes-stress-test.md, Gap 2).

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The most bytes one attachment keeps. A larger one keeps its tail (a log's end is where it failed) and says so.
pub(super) const AT_MOST: u64 = 10 * 1024 * 1024;

/// The most bytes one run's attachments hold together, so a failure loop over many leaves can't fill the host's disk.
/// Past it an attachment is dropped and said. Parallel workers check it apart, so a run may pass it by at most one
/// attachment per worker.
pub(super) const RUN_AT_MOST: u64 = 256 * 1024 * 1024;

/// What `t:attach` was handed.
pub(super) enum Source {
    Text(Vec<u8>),
    Path(PathBuf),
}

/// One stored attachment: the copy's path, and how many bytes were left out of its head.
pub(super) struct Stored {
    pub(super) file: String,
    pub(super) left_out: u64,
}

/// What [`store`] did.
pub(super) enum Outcome {
    Stored(Stored),
    /// The run's attachments already hold [`RUN_AT_MOST`]: nothing was written.
    RunCap,
}

/// `name` made safe as one path segment: `[A-Za-z0-9._-]` kept, anything else `_`, never empty, never `.`/`..`.
pub(super) fn safe_name(name: &str) -> String {
    let s: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let s: String = s.chars().take(100).collect();
    if s.is_empty() || s.chars().all(|c| c == '.') {
        format!("attachment{s}")
    } else {
        s
    }
}

/// Where every run's attachments live: `attachments` under the package's state directory, as the CLI resolves it
/// (`PROVA_VAR_DIR` moves it with the rest), or with no package under this process's own scratch root, which is reaped
/// once the process is gone. Absolute, so `[[ATTACHMENT|…]]` names a path Jenkins can open. One spelling for the
/// engine that writes them and the record that sweeps them.
pub(crate) fn root(var_dir: Option<&Path>) -> PathBuf {
    let root = match var_dir {
        Some(var) => var.join("attachments"),
        None => crate::scratch::owned_root("run").join("attachments"),
    };
    std::path::absolute(&root).unwrap_or(root)
}

/// The directory a run's attachments go to, `<root>/<run>`.
pub(super) fn run_dir(root: &Path, run: &str) -> PathBuf {
    root.join(safe_name(run))
}

/// Remove every run's attachments under `root` but those of the runs in `kept` and of runs still going: a run's
/// attachments go when its record does, so the directory never grows for good. Best-effort: a sweep that fails costs
/// disk, never a verdict.
pub(crate) fn sweep(root: &Path, kept: &std::collections::BTreeSet<String>) {
    let Ok(runs) = std::fs::read_dir(root) else { return };
    for run in runs.flatten() {
        let name = run.file_name().to_string_lossy().into_owned();
        if !kept.iter().any(|id| safe_name(id) == name) && !spared(&name) {
            drop(std::fs::remove_dir_all(run.path()));
        }
    }
}

/// Whether a run directory with no record is spared: a run of this host whose pid is alive is still going, and a run
/// of another host is never this host's to judge by pid. A name that isn't a run id is swept.
fn spared(name: &str) -> bool {
    let Some(id) = crate::run_id::parse(name) else { return false };
    match id.node {
        Some(node) if node != crate::run_id::node_label() => true,
        _ => u32::try_from(id.pid).is_ok_and(crate::scratch::is_alive),
    }
}

/// The directory a leaf's attachments go to under its run's: `<file stem>.<leaf>-<hash>`, the readable part cut, the
/// hash telling apart two leaves whose readable parts meet.
pub(super) fn leaf_dir(run_dir: &Path, file: Option<&str>, leaf: &str) -> PathBuf {
    let stem =
        file.and_then(|f| Path::new(f).file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let readable: String = safe_name(&format!("{stem}.{leaf}")).chars().take(80).collect();
    let hash = crate::modules::digest_of_parts(&[file.unwrap_or(""), leaf]);
    run_dir.join(format!("{readable}-{}", &hash[..hash.len().min(10)]))
}

/// The bytes the files under `dir` hold, every level down.
fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size_of(&e.path()),
            _ => e.metadata().map(|m| m.len()).unwrap_or(0),
        })
        .sum()
}

/// Copy `source` into `dir` (a leaf's, under `run_dir`) as `name` (made safe), keeping at most [`AT_MOST`] bytes, its
/// tail, unless the run's attachments would pass [`RUN_AT_MOST`] with it. Bytes with a NUL in them are binary and stored
/// as they are; anything else is text, read lossily (one stray byte never turns redaction off) and redacted as every
/// artifact is, sparing `identity` (the leaf's path), since a describe or a pod log is where a secret turns up and the
/// file is uploaded as a CI artifact. A text cut to its tail also drops what precedes its first newline, so a secret
/// on one line is never kept in part. A name the leaf already attached is refused by name, never overwritten.
pub(super) fn store(run_dir: &Path, dir: &Path, name: &str, source: Source, identity: &str) -> Result<Outcome, String> {
    let (bytes, left_out) = match source {
        Source::Text(b) => {
            let cut = (b.len() as u64).saturating_sub(AT_MOST);
            (b[cut as usize..].to_vec(), cut)
        }
        Source::Path(p) => read_tail(&p)?,
    };
    let (bytes, left_out) = as_kept(bytes, left_out, identity);
    if size_of(run_dir) + bytes.len() as u64 > RUN_AT_MOST {
        return Ok(Outcome::RunCap);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("t:attach: cannot make {}: {e}", dir.display()))?;
    let path = dir.join(safe_name(name));
    if path.exists() {
        return Err(format!("t:attach: this test already attached {name:?}; give each attachment its own name"));
    }
    std::fs::write(&path, &bytes).map_err(|e| format!("t:attach: cannot write {}: {e}", path.display()))?;
    Ok(Outcome::Stored(Stored { file: crate::modules::emit_path(&path), left_out }))
}

/// The bytes an attachment keeps, and how many it left out: binary (a NUL in it) as it is; text from the first line
/// whole when its head was cut, read lossily and redacted.
fn as_kept(bytes: Vec<u8>, left_out: u64, identity: &str) -> (Vec<u8>, u64) {
    if bytes.contains(&0) {
        return (bytes, left_out);
    }
    let start = match bytes.iter().position(|b| *b == b'\n') {
        Some(nl) if left_out > 0 => nl + 1,
        _ => 0,
    };
    let text = String::from_utf8_lossy(&bytes[start..]);
    (crate::redact::artifact(&text, [identity]).into_bytes(), left_out + start as u64)
}

/// A regular file's last [`AT_MOST`] bytes, and how many came before them. Anything else (a fifo, a device, a
/// directory) is refused by name: a read of a fifo blocks where no bound can cut it.
fn read_tail(path: &Path) -> Result<(Vec<u8>, u64), String> {
    let cannot = |e: std::io::Error| format!("t:attach: cannot read {}: {e}", path.display());
    let meta = std::fs::metadata(path).map_err(cannot)?;
    if !meta.is_file() {
        return Err(format!(
            "t:attach: {} is not a regular file (a fifo, a device or a directory); attach a regular file, or its text",
            path.display()
        ));
    }
    let mut f = std::fs::File::open(path).map_err(cannot)?;
    let len = meta.len();
    let skip = len.saturating_sub(AT_MOST);
    f.seek(SeekFrom::Start(skip)).map_err(cannot)?;
    let mut bytes = Vec::with_capacity((len - skip) as usize);
    f.read_to_end(&mut bytes).map_err(cannot)?;
    Ok((bytes, skip))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_one_safe_segment() {
        assert_eq!(safe_name("pod logs/api.txt"), "pod_logs_api.txt");
        assert_eq!(safe_name(".."), "attachment..");
        assert_eq!(safe_name(""), "attachment");
        assert_eq!(safe_name("événement"), "_v_nement");
    }

    #[test]
    fn two_leaves_whose_readable_parts_meet_get_two_directories() {
        let run = Path::new("/r/run-1");
        let a = leaf_dir(run, Some("/p/a_test.lua"), "x/y");
        let b = leaf_dir(run, Some("/p/a_test.lua"), "x y");
        assert_ne!(a, b);
        assert!(a.starts_with("/r/run-1"), "{a:?}");
    }

    #[test]
    fn a_name_used_twice_is_refused_text_is_redacted_and_a_large_one_keeps_its_tail() {
        let dir = std::env::temp_dir().join(format!("prova-attach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stored = |name: &str, source| match store(&dir, &dir, name, source, "leaf").expect("stored") {
            Outcome::Stored(s) => s,
            Outcome::RunCap => panic!("under the run cap"),
        };
        let one = stored("out", Source::Text(b"first".to_vec()));
        let again = store(&dir, &dir, "out", Source::Text(b"second".to_vec()), "leaf");
        assert!(again.as_ref().err().is_some_and(|e| e.contains("already attached \"out\"")), "refused by name");
        assert_eq!(std::fs::read(&one.file).expect("read"), b"first", "the first kept");
        let token = format!("ghp_{}", "a".repeat(36));
        let masked = stored("describe", Source::Text(format!("auth: {token}").into_bytes()));
        assert!(
            !String::from_utf8(std::fs::read(&masked.file).expect("read")).expect("utf8").contains(&token),
            "redacted"
        );
        let raw = stored("core", Source::Text(vec![0xff, 0xfe, 0x00, 0x01]));
        assert_eq!(std::fs::read(&raw.file).expect("read"), [0xff, 0xfe, 0x00, 0x01], "bytes kept as they are");
        let mut big = vec![b'a'; AT_MOST as usize];
        big.extend_from_slice(b"END");
        let src = dir.join("big.log");
        std::fs::write(&src, &big).expect("write");
        let kept = stored("big", Source::Path(src));
        assert_eq!(kept.left_out, 3);
        let bytes = std::fs::read(&kept.file).expect("read");
        assert_eq!(bytes.len() as u64, AT_MOST);
        assert!(bytes.ends_with(b"END"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Past the run's cap nothing is written; a sweep keeps only the runs it is told still have records.
    #[test]
    fn a_run_past_its_cap_drops_and_a_sweep_keeps_only_runs_with_records() {
        let root = std::env::temp_dir().join(format!("prova-attach-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let run = run_dir(&root, "run-a");
        std::fs::create_dir_all(&run).expect("run dir");
        // A sparse file the run's size counts at its length, 4 bytes short of the cap: 4 more fit, 5 don't.
        std::fs::File::create(run.join("filler")).and_then(|f| f.set_len(RUN_AT_MOST - 4)).expect("filler");
        let fits = store(&run, &run.join("leaf"), "fits", Source::Text(b"abcd".to_vec()), "leaf");
        assert!(matches!(fits, Ok(Outcome::Stored(_))));
        std::fs::remove_dir_all(run.join("leaf")).expect("clear");
        let big = store(&run, &run.join("leaf"), "big", Source::Text(b"abcde".to_vec()), "leaf");
        assert!(matches!(big, Ok(Outcome::RunCap)));
        assert!(!run.join("leaf").exists(), "nothing written past the cap");
        std::fs::create_dir_all(run_dir(&root, "run-b")).expect("run b");
        sweep(&root, &["run-b".to_string()].into_iter().collect());
        assert!(!run.exists(), "a run with no record left is swept");
        assert!(run_dir(&root, "run-b").exists(), "a run with a record is kept");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Text is decided by content: one stray byte beside a token still has it redacted, and a large text whose cut
    /// falls inside a character keeps its tail from the first whole line, redacted.
    #[test]
    fn a_stray_byte_or_a_cut_character_never_turns_redaction_off() {
        let dir = std::env::temp_dir().join(format!("prova-attach-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stored = |name: &str, source| match store(&dir, &dir, name, source, "leaf").expect("stored") {
            Outcome::Stored(s) => s,
            Outcome::RunCap => panic!("under the run cap"),
        };
        let token = format!("ghp_{}", "b".repeat(36));
        let mut stray = vec![0xff];
        stray.extend_from_slice(format!(" auth: {token}").as_bytes());
        let kept = std::fs::read(stored("stray", Source::Text(stray)).file).expect("read");
        assert!(!String::from_utf8_lossy(&kept).contains(&token), "redacted beside a stray byte");
        // "é" is two bytes; the cut lands between them, then a half-line, then a line with the token.
        let mut big = "é".repeat(AT_MOST as usize / 2 + 1).into_bytes();
        big.extend_from_slice(format!("x\nauth: {token}\n").as_bytes());
        let cut = stored("big", Source::Text(big.clone()));
        let kept = String::from_utf8(std::fs::read(&cut.file).expect("read")).expect("whole lines are utf8");
        assert!(!kept.contains(&token), "redacted after a cut inside a character");
        assert!(kept.starts_with("auth: "), "the tail starts at the first whole line: {:?}", &kept[..20]);
        assert_eq!(
            cut.left_out as usize + "auth: ".len() + token.len() + 1,
            big.len(),
            "left out counts the dropped line"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sweep spares a run still going on this host, and a run of another host, record or none.
    #[test]
    fn a_sweep_spares_live_runs_and_other_hosts() {
        let root = std::env::temp_dir().join(format!("prova-attach-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let node = crate::run_id::node_label();
        let live = format!("run-1-{node}-{}", std::process::id());
        let gone = format!("run-1-{node}-{}", 99_999_999);
        let other = format!("run-1-another-host-{}", std::process::id());
        for run in [&live, &gone, &other] {
            std::fs::create_dir_all(run_dir(&root, run)).expect("run dir");
        }
        sweep(&root, &std::collections::BTreeSet::new());
        assert!(run_dir(&root, &live).exists(), "a live run of this host is spared");
        assert!(!run_dir(&root, &gone).exists(), "an ended run with no record is swept");
        assert!(run_dir(&root, &other).exists(), "another host's run is never judged by pid");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_by_name_never_read() {
        let dir = std::env::temp_dir().join(format!("prova-attach-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let fifo = dir.join("pipe");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).expect("path");
        // SAFETY: mkfifo reads a NUL-terminated path we own.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
        let refused = store(&dir, &dir.join("leaf"), "pipe", Source::Path(fifo), "leaf");
        assert!(refused.as_ref().err().is_some_and(|e| e.contains("is not a regular file")), "refused by name");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
