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

/// Where every run's attachments live: `<package>/.prova/var/attachments`, absolute, so `[[ATTACHMENT|…]]` names a path
/// Jenkins can open. One spelling for the engine that writes them and the record that prunes them.
pub(crate) fn root(project_dir: Option<&Path>) -> PathBuf {
    let base = project_dir.map(Path::to_path_buf).unwrap_or_else(std::env::temp_dir);
    let root = base.join(".prova").join("var").join("attachments");
    std::path::absolute(&root).unwrap_or(root)
}

/// The directory a run's attachments go to, `<root>/<run>`.
pub(super) fn run_dir(root: &Path, run: &str) -> PathBuf {
    root.join(safe_name(run))
}

/// Remove every run's attachments under `root` but those of the runs in `kept`: a run's attachments go when its record
/// does, so the directory never grows for good. Best-effort: a sweep that fails costs disk, never a verdict.
pub(crate) fn sweep(root: &Path, kept: &std::collections::BTreeSet<String>) {
    let Ok(runs) = std::fs::read_dir(root) else { return };
    for run in runs.flatten() {
        let name = run.file_name().to_string_lossy().into_owned();
        if !kept.iter().any(|id| safe_name(id) == name) {
            drop(std::fs::remove_dir_all(run.path()));
        }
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
/// tail, unless the run's attachments would pass [`RUN_AT_MOST`] with it. Text (any bytes that are UTF-8) is redacted
/// as every artifact is, sparing `identity` (the leaf's path), since a describe or a pod log is where a secret turns up
/// and the file is uploaded as a CI artifact; other bytes are stored as they are. A name the leaf already attached is
/// refused by name, never overwritten.
pub(super) fn store(run_dir: &Path, dir: &Path, name: &str, source: Source, identity: &str) -> Result<Outcome, String> {
    let (bytes, left_out) = match source {
        Source::Text(b) => {
            let cut = (b.len() as u64).saturating_sub(AT_MOST);
            (b[cut as usize..].to_vec(), cut)
        }
        Source::Path(p) => read_tail(&p).map_err(|e| format!("t:attach: cannot read {}: {e}", p.display()))?,
    };
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => crate::redact::artifact(&text, [identity]).into_bytes(),
        Err(raw) => raw.into_bytes(),
    };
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

/// A file's last [`AT_MOST`] bytes, and how many came before them.
fn read_tail(path: &Path) -> std::io::Result<(Vec<u8>, u64)> {
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let skip = len.saturating_sub(AT_MOST);
    f.seek(SeekFrom::Start(skip))?;
    let mut bytes = Vec::with_capacity((len - skip) as usize);
    f.read_to_end(&mut bytes)?;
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
}
