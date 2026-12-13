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

/// The directory a run's attachments go to, `<root>/<run>`. Made the first time, and then every other run's older than
/// the reuse store keeps its records ([`crate::reuse::MAX_AGE`]) is removed: attachments are evidence of a run, kept
/// as long as its record can be read again, never forever.
pub(super) fn run_dir(root: &Path, run: &str, now: std::time::SystemTime) -> PathBuf {
    let dir = root.join(safe_name(run));
    if !dir.exists() {
        prune(root, crate::reuse::MAX_AGE, now);
    }
    dir
}

/// Remove each run directory under `root` last written more than `max_age` before `now`. Best-effort: a prune that
/// fails costs disk, never a verdict.
fn prune(root: &Path, max_age: std::time::Duration, now: std::time::SystemTime) {
    let Ok(runs) = std::fs::read_dir(root) else { return };
    for run in runs.flatten() {
        let modified = run.metadata().and_then(|m| m.modified()).ok();
        if modified.and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > max_age) {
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
/// tail, unless the run's attachments would pass [`RUN_AT_MOST`] with it. A name used twice by one leaf gets `-2`,
/// `-3`, … rather than overwriting the first.
pub(super) fn store(run_dir: &Path, dir: &Path, name: &str, source: Source) -> Result<Outcome, String> {
    let (bytes, left_out) = match source {
        Source::Text(b) => {
            let cut = (b.len() as u64).saturating_sub(AT_MOST);
            (b[cut as usize..].to_vec(), cut)
        }
        Source::Path(p) => read_tail(&p).map_err(|e| format!("t:attach: cannot read {}: {e}", p.display()))?,
    };
    if size_of(run_dir) + bytes.len() as u64 > RUN_AT_MOST {
        return Ok(Outcome::RunCap);
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("t:attach: cannot make {}: {e}", dir.display()))?;
    let base = safe_name(name);
    let mut path = dir.join(&base);
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{base}-{n}"));
        n += 1;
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
    fn a_name_used_twice_keeps_both_and_a_large_one_keeps_its_tail() {
        let dir = std::env::temp_dir().join(format!("prova-attach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let stored = |name: &str, source| match store(&dir, &dir, name, source).expect("stored") {
            Outcome::Stored(s) => s,
            Outcome::RunCap => panic!("under the run cap"),
        };
        let one = stored("out", Source::Text(b"first".to_vec()));
        let two = stored("out", Source::Text(b"second".to_vec()));
        assert_ne!(one.file, two.file);
        assert_eq!(std::fs::read(&one.file).expect("read"), b"first");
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

    /// Past the run's cap nothing is written; an old run's directory is pruned when a new run's is first made, and a
    /// young one is kept.
    #[test]
    fn a_run_past_its_cap_drops_and_an_old_run_is_pruned() {
        let root = std::env::temp_dir().join(format!("prova-attach-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let run = root.join("run-a");
        std::fs::create_dir_all(&run).expect("run dir");
        // A sparse file the run's size counts at its length, 4 bytes short of the cap: 4 more fit, 5 don't.
        std::fs::File::create(run.join("filler")).and_then(|f| f.set_len(RUN_AT_MOST - 4)).expect("filler");
        assert!(matches!(
            store(&run, &run.join("leaf"), "fits", Source::Text(b"abcd".to_vec())),
            Ok(Outcome::Stored(_))
        ));
        std::fs::remove_dir_all(run.join("leaf")).expect("clear");
        assert!(matches!(store(&run, &run.join("leaf"), "big", Source::Text(b"abcde".to_vec())), Ok(Outcome::RunCap)));
        assert!(!run.join("leaf").exists(), "nothing written past the cap");
        let now = std::time::SystemTime::now();
        let _ = run_dir(&root, "run-b", now);
        assert!(run.exists(), "a young run is kept");
        let _ = run_dir(&root, "run-c", now + crate::reuse::MAX_AGE + std::time::Duration::from_secs(60));
        assert!(!run.exists(), "a run older than the reuse store's age is pruned");
        let _ = std::fs::remove_dir_all(&root);
    }
}
