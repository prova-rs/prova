//! The plant's journal: `.prova/plant/<id>.json` under the tree's root, written and fsynced BEFORE any
//! planted byte lands, holding every touched file's original bytes and digest, and EXCLUSIVELY
//! flocked by the planting process for its whole life.
//!
//! The flock is the liveness answer, never a pid: a journal whose lock can be taken belongs to a run
//! that is gone (killed, crashed, the host rebooted), so any prova starting in the tree restores it and
//! says so by name; a journal whose lock is held belongs to a live plant, and is never touched. A
//! restore writes the originals back (deleting what the plant created), verifies each digest, and
//! only then removes the journal. A file whose bytes are neither the plant's nor the original's was
//! edited after the plant: it is never overwritten, and the journal is kept for a person to read.
//!
//! A restorer holds the journal's flock while it puts the tree back, and to every other prova that looks exactly like a
//! live plant (D's must a-restore-in-flight-is-not-a-live-plant). So every restore, and every sweep that reads a
//! journal's flock, holds the tree's one restore lock ([`RESTORE_TOKEN`]) first: a restore in flight is waited out,
//! bounded by [`RESTORE_WITHIN`], and its tree then read restored. Under that lock, a journal whose flock is held can
//! only be a live plant's.
//!
//! The lock order, and why it can't deadlock (D's should say-the-lock-order): a plant takes its journal's flock first
//! and the restore lock only at its own restore; a sweep takes the restore lock first and then only TRIES each journal's
//! flock ([`recover`]), reading a held one as a live plant and never waiting on it. The two orders are opposite, so this
//! is deadlock-free only because the sweep's journal flock is a try. Never turn that try into a wait: a sweep blocked on
//! a live plant's journal, while holding the restore lock that plant needs to finish, waits on it forever.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::patch::Change;

/// The journal's shape; a reader refuses a higher one by name.
const SCHEMA: u32 = 1;

/// The tree's restore lock (`.prova/var/locks/plant-restore.lock`): held by every restore and every sweep.
pub(crate) const RESTORE_TOKEN: &str = "plant-restore";

/// How long a prova waits for another's restore of this tree: a restore writes a few files back, so past this the
/// restorer is wedged, and the wait ends refused by name, never read as a live plant.
pub(crate) const RESTORE_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);

/// Hold `root`'s restore lock, waiting out another prova's restore within [`RESTORE_WITHIN`].
pub(crate) fn restoring(root: &Path) -> Result<prova_core::locks::Hold, String> {
    if let Some(held) = prova_core::locks::try_hold(RESTORE_TOKEN, false, false, Some(root))
        .map_err(|e| format!("this tree's plant restore lock: {e}"))?
    {
        return Ok(held);
    }
    #[cfg(test)]
    tests::waiting_now();
    let policy = prova_core::locks::WaitPolicy { bound: Some(RESTORE_WITHIN), narrate_every: None };
    prova_core::locks::hold_with(RESTORE_TOKEN, false, false, Some(root), &policy).map_err(|e| {
        format!("another prova's restore of this tree's plant journal didn't end within {RESTORE_WITHIN:?}: {e}")
    })
}

/// One touched file: where, its original bytes (hex) and digests either side. `before_*` absent:
/// the plant created it, so a restore deletes it; `after_sha256` absent: the plant deleted it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Entry {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_sha256: Option<String>,
    /// The original's permission bits, so a deleted file comes back as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Journal {
    pub schema: u32,
    pub id: String,
    pub pid: u32,
    pub patch_sha256: String,
    pub files: Vec<Entry>,
    /// Directories the plant made to hold a file it created, root-relative, shallowest first. A
    /// restore removes them, deepest first, when empty: git tracks no empty directory, so one left
    /// behind reads clean while the tree differs. Absent in a journal from before it was kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_dirs: Vec<String>,
}

/// A journal this process holds: its path, the open file carrying the flock, and what it says.
pub(crate) struct Held {
    pub path: PathBuf,
    root: PathBuf,
    _lock: File,
    pub journal: Journal,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Where a tree's plant journals live.
pub(crate) fn dir(root: &Path) -> PathBuf {
    root.join(".prova").join("plant")
}

/// `plant-<ms>-<pid>`: sorts by age, and names the process.
pub(crate) fn new_id() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("plant-{ms}-{}", std::process::id())
}

fn mode_of(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).ok().map(|m| m.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// The journal for `changes` under `root`.
pub(crate) fn journal_for(root: &Path, id: &str, patch: &[u8], changes: &[Change]) -> Journal {
    let files = changes
        .iter()
        .map(|c| Entry {
            path: c.path.to_string_lossy().into_owned(),
            before_hex: c.before.as_deref().map(hex::encode),
            before_sha256: c.before.as_deref().map(sha256_hex),
            before_mode: c.before.as_ref().and_then(|_| mode_of(&root.join(&c.path))),
            after_sha256: c.after.as_deref().map(sha256_hex),
        })
        .collect();
    Journal {
        schema: SCHEMA,
        id: id.to_string(),
        pid: std::process::id(),
        patch_sha256: sha256_hex(patch),
        files,
        created_dirs: dirs_to_create(root, changes),
    }
}

/// The directories applying `changes` will make: each missing ancestor of a file the plant creates,
/// shallowest first, once each.
fn dirs_to_create(root: &Path, changes: &[Change]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for c in changes.iter().filter(|c| c.before.is_none() && c.after.is_some()) {
        let mut ancestors: Vec<&Path> = c.path.ancestors().skip(1).filter(|a| !a.as_os_str().is_empty()).collect();
        ancestors.reverse();
        for dir in ancestors {
            let rel = dir.to_string_lossy().into_owned();
            if !root.join(dir).exists() && !dirs.contains(&rel) {
                dirs.push(rel);
            }
        }
    }
    dirs
}

/// Write `journal` under `root` and hold it: written to a `.tmp` name, flocked, fsynced, then renamed
/// into place (the rename keeps the inode, and so the lock), so no prova ever sees a journal that is
/// half-written or unlocked while this process lives.
pub(crate) fn write(root: &Path, journal: Journal) -> Result<Held, String> {
    let dir = dir(root);
    prova_core::state::ensure_self_ignoring(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("{}.json", journal.id));
    let tmp = dir.join(format!("{}.json.tmp", journal.id));
    let text = serde_json::to_vec_pretty(&journal).map_err(|e| e.to_string())?;
    let fail = |e: std::io::Error| format!("the plant journal {}: {e}", path.display());
    let mut file = std::fs::OpenOptions::new().create_new(true).read(true).write(true).open(&tmp).map_err(fail)?;
    if !prova_core::locks::try_lock_exclusive(&file).map_err(fail)? {
        return Err(format!("the plant journal {} is locked by another process", tmp.display()));
    }
    file.write_all(&text).map_err(fail)?;
    file.sync_all().map_err(fail)?;
    std::fs::rename(&tmp, &path).map_err(fail)?;
    File::open(&dir).and_then(|d| d.sync_all()).map_err(fail)?;
    Ok(Held { path, root: root.to_path_buf(), _lock: file, journal })
}

/// Where plant `id` writes `path`'s next bytes before renaming them over it: beside it, under a name
/// only this plant uses, so a restore can remove one a crash left.
fn temp_for(root: &Path, id: &str, path: &str) -> PathBuf {
    let name = format!(".prova-{id}-{}.tmp", &sha256_hex(path.as_bytes())[..16]);
    root.join(path).with_file_name(name)
}

/// fsync `path`'s directory, so the rename or removal in it is on disk.
fn sync_parent(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Write `bytes` to `abs` whole: a temp file beside it, its mode set, fsynced, renamed over `abs`, and
/// the directory fsynced. A crash leaves `abs` with its bytes from before or from after, never a mix.
pub(super) fn write_whole(abs: &Path, tmp: &Path, bytes: &[u8], mode: Option<u32>) -> std::io::Result<()> {
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut file = File::create(tmp)?;
    file.write_all(bytes)?;
    #[cfg(unix)]
    if let Some(mode) = mode {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, abs)?;
    sync_parent(abs)
}

fn remove_whole(abs: &Path) -> std::io::Result<()> {
    std::fs::remove_file(abs)?;
    sync_parent(abs)
}

/// Write plant `id`'s bytes, each file whole. Every change was planned against the current bytes.
pub(crate) fn apply(root: &Path, id: &str, changes: &[Change]) -> Result<(), String> {
    for c in changes {
        let abs = root.join(&c.path);
        let tmp = temp_for(root, id, &c.path.to_string_lossy());
        let done = match &c.after {
            Some(bytes) => write_whole(&abs, &tmp, bytes, mode_of(&abs)),
            None => remove_whole(&abs),
        };
        done.map_err(|e| format!("planting {}: {e}", c.path.display()))?;
    }
    Ok(())
}

impl Held {
    /// Restore the tree and remove the journal (the lock goes with `self`).
    pub(crate) fn restore(self) -> Result<(), String> {
        let _restoring = restoring(&self.root)?;
        restore_files(&self.root, &self.journal, &self.path)?;
        std::fs::remove_file(&self.path).map_err(|e| format!("removing {}: {e}", self.path.display()))
    }
}

fn digest_of(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(sha256_hex(&bytes))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Put every entry back, verified: a file already at its original is left, one at the plant's bytes
/// is restored, and one at neither is refused by name, never overwritten. Every entry is tried, so one
/// refused file never strands the others planted.
///
/// A refusal says which journal (`at`), what to compare, and what ends it.
pub(crate) fn restore_files(root: &Path, journal: &Journal, at: &Path) -> Result<(), String> {
    let refused: Vec<String> = journal.files.iter().filter_map(|e| restore_one(root, journal, at, e).err()).collect();
    if refused.is_empty() {
        remove_created_dirs(root, journal);
        Ok(())
    } else {
        Err(refused.join("; "))
    }
}

/// Remove the directories the plant made, deepest first. One that is no longer empty now holds
/// something that isn't the plant's, so it stays; so does one already gone.
fn remove_created_dirs(root: &Path, journal: &Journal) {
    for dir in journal.created_dirs.iter().rev() {
        let abs = root.join(dir);
        if std::fs::remove_dir(&abs).is_ok() {
            let _ = sync_parent(&abs);
        }
    }
}

fn restore_one(root: &Path, journal: &Journal, at: &Path, e: &Entry) -> Result<(), String> {
    let abs = root.join(&e.path);
    let tmp = temp_for(root, &journal.id, &e.path);
    // A crash between a temp file's write and its rename leaves it: it is this plant's own, never the tree's.
    let _ = std::fs::remove_file(&tmp);
    let now = digest_of(&abs)?;
    if now == e.before_sha256 {
        return Ok(());
    }
    if now != e.after_sha256 {
        return Err(format!(
            "{path} changed after plant {id} was applied (it is neither the planted nor the original bytes), \
             so it is not overwritten. The journal is {journal}: compare {abs} (sha256 {now}) with the original \
             its `files` entry for {path} holds (`before_hex`; original sha256 {before}, planted {after}), \
             leave the file as you want it, then remove the journal: rm '{journal}'",
            path = e.path,
            id = journal.id,
            journal = at.display(),
            abs = abs.display(),
            now = said(&now),
            before = said(&e.before_sha256),
            after = said(&e.after_sha256),
        ));
    }
    put_back(&abs, &tmp, e).map_err(|why| format!("restoring {}: {why}", e.path))?;
    if digest_of(&abs)? != e.before_sha256 {
        return Err(format!("restoring {}: its digest does not match the original after the write", e.path));
    }
    Ok(())
}

/// A digest as a refusal spells it: an absent file has none.
fn said(digest: &Option<String>) -> &str {
    digest.as_deref().unwrap_or("none: no file")
}

fn put_back(abs: &Path, tmp: &Path, e: &Entry) -> Result<(), String> {
    let Some(hexed) = &e.before_hex else {
        return remove_whole(abs).map_err(|err| err.to_string());
    };
    let bytes = hex::decode(hexed).map_err(|err| format!("the journal's bytes do not decode: {err}"))?;
    write_whole(abs, tmp, &bytes, e.before_mode).map_err(|err| err.to_string())
}

/// What a prova starting in a tree found in its plant journals.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Found {
    /// Nothing, or only journals of dead runs, restored (their ids).
    Clear(Vec<String>),
    /// A live plant holds this journal: nothing here may run.
    Running(String),
}

/// Sweep `root`'s plant journals: restore every one whose lock can be taken, and stop at the first
/// one whose lock is held. A journal that cannot be read or restored is an error, never skipped.
pub(crate) fn sweep(root: &Path) -> Result<Found, String> {
    let dir = dir(root);
    if !dir.is_dir() {
        return Ok(Found::Clear(Vec::new()));
    }
    // Held before any journal's flock is read: a restore in flight is waited out, never read as a live plant.
    let _restoring = restoring(root)?;
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(Found::Clear(Vec::new()));
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    let mut restored = Vec::new();
    for path in paths {
        let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        match recover(root, &path)? {
            Recovered::Held => return Ok(Found::Running(id)),
            Recovered::Restored => restored.push(id),
            Recovered::Gone => {}
        }
    }
    Ok(Found::Clear(restored))
}

enum Recovered {
    Held,
    Restored,
    /// Removed between listing and locking: its owner finished.
    Gone,
}

fn recover(root: &Path, path: &Path) -> Result<Recovered, String> {
    let fail = |e: std::io::Error| format!("the plant journal {}: {e}", path.display());
    let mut file = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Recovered::Gone),
        Err(e) => return Err(fail(e)),
    };
    if !prova_core::locks::try_lock_settled(&file, false).map_err(fail)? {
        return Ok(Recovered::Held);
    }
    if !still_linked(&file, path) {
        return Ok(Recovered::Gone);
    }
    let mut text = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut text).map_err(fail)?;
    let journal: Journal = serde_json::from_slice(&text).map_err(|e| {
        format!(
            "the plant journal {p} does not read: {e}. Compare this tree with the commit it was planted on, put \
                 back what differs, then remove the journal: rm '{p}'",
            p = path.display()
        )
    })?;
    if journal.schema > SCHEMA {
        return Err(format!(
            "the plant journal {} is schema {} (this prova reads {SCHEMA})",
            path.display(),
            journal.schema
        ));
    }
    restore_files(root, &journal, path)?;
    std::fs::remove_file(path).map_err(fail)?;
    Ok(Recovered::Restored)
}

/// Whether `path` still names the file `file` has open: a journal its owner removed while this
/// process waited for its lock is finished, never restored a second time.
fn still_linked(file: &File, path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (file.metadata(), std::fs::metadata(path)) {
            (Ok(a), Ok(b)) => a.ino() == b.ino() && a.dev() == b.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        path.exists()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row's seam, by value (D's nit on fd3186e): a sweep that found the restore lock held says it's waiting here, so
    /// a row asserts on the wait itself, never on a sleep that hopes it began.
    static WAITING: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> = std::sync::Mutex::new(None);

    pub(super) fn waiting_now() {
        if let Some(tx) = WAITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
            let _ = tx.send(());
        }
    }

    fn tree(files: &[(&str, &[u8])]) -> PathBuf {
        crate::plant::test_tree("plant-journal", files)
    }

    const PATCH: &str = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+A\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+n\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-g\n";

    /// Plant PATCH under a fresh journal, returning the held journal.
    fn planted(root: &Path) -> Held {
        let changes = super::super::patch::plan(root, PATCH.as_bytes()).unwrap();
        let held = write(root, journal_for(root, &new_id(), PATCH.as_bytes(), &changes)).unwrap();
        apply(root, &held.journal.id, &changes).unwrap();
        held
    }

    fn originals(root: &Path) {
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"a\n");
        assert_eq!(std::fs::read(root.join("gone.txt")).unwrap(), b"g\n");
        assert!(!root.join("new.txt").exists(), "a created file is deleted on restore");
    }

    #[test]
    fn the_journal_holds_the_originals_before_the_plant_lands_and_a_restore_puts_them_back() {
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        let held = planted(&root);
        let on_disk: Journal = serde_json::from_slice(&std::fs::read(&held.path).unwrap()).unwrap();
        assert_eq!(on_disk, held.journal);
        assert_eq!(on_disk.files[1].before_sha256, None, "absent before: the plant created it");
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"A\n");
        assert!(root.join("new.txt").exists() && !root.join("gone.txt").exists());
        let path = held.path.clone();
        held.restore().unwrap();
        originals(&root);
        assert!(!path.exists(), "the journal goes once the tree is back");
    }

    #[test]
    fn a_dead_runs_journal_is_restored_by_the_next_start() {
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        let held = planted(&root);
        let id = held.journal.id.clone();
        // The owner dies: its open file (and so its flock) goes, the journal stays.
        drop(held);
        assert_eq!(sweep(&root).unwrap(), Found::Clear(vec![id]));
        originals(&root);
        assert_eq!(sweep(&root).unwrap(), Found::Clear(Vec::new()), "restored once, never twice");
    }

    #[test]
    fn a_held_journal_is_never_restored() {
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        let held = planted(&root);
        // The race: a start sweeps while the plant is live. Its own open file cannot take the lock.
        assert_eq!(sweep(&root).unwrap(), Found::Running(held.journal.id.clone()));
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"A\n", "the live plant's bytes stay");
        assert!(held.path.exists());
        held.restore().unwrap();
        originals(&root);
    }

    /// D's must a-restore-in-flight-is-not-a-live-plant: a restorer holds the dead plant's journal flock while it puts
    /// the tree back, and a second prova used to read that as a live plant. Held mid-way here (its restore lock and the
    /// journal's flock, as a restorer holds them), a second sweep waits, then reads the tree restored. RED with the
    /// sweep not taking the restore lock: it reads Running.
    #[test]
    fn a_restore_in_flight_is_waited_out_and_read_restored() {
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        let held = planted(&root);
        let (id, path) = (held.journal.id.clone(), held.path.clone());
        drop(held);
        // A restorer, mid-way: it holds the restore lock and the dead journal's flock, and hasn't put a byte back.
        let restore_lock = restoring(&root).unwrap();
        let journal = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
        assert!(prova_core::locks::try_lock_exclusive(&journal).unwrap(), "the dead plant's flock is free");
        let (tx, rx) = std::sync::mpsc::channel();
        *WAITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(tx);
        let second = {
            let root = root.clone();
            std::thread::spawn(move || sweep(&root))
        };
        // By value, never a sleep (D's nit): the second sweep says it's waiting on the restore lock.
        rx.recv_timeout(std::time::Duration::from_secs(20)).expect("the second prova waits on the restore");
        *WAITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        assert!(!second.is_finished(), "the second prova waits on the restore, never reads it as a live plant");
        let text = std::fs::read(&path).unwrap();
        let on_disk: Journal = serde_json::from_slice(&text).unwrap();
        restore_files(&root, &on_disk, &path).unwrap();
        std::fs::remove_file(&path).unwrap();
        drop((journal, restore_lock));
        assert_eq!(second.join().unwrap().unwrap(), Found::Clear(Vec::new()), "the restored tree, never Running({id})");
        originals(&root);
    }

    #[test]
    fn a_file_edited_after_the_plant_is_never_overwritten() {
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        let held = planted(&root);
        std::fs::write(root.join("a.txt"), b"someone's edit\n").unwrap();
        let path = held.path.clone();
        let err = held.restore().unwrap_err();
        assert!(err.contains("a.txt") && err.contains("not overwritten"), "{err}");
        assert!(err.contains(&format!("rm '{}'", path.display())), "names the journal and what removes it: {err}");
        assert!(err.contains(&sha256_hex(b"a\n")) && err.contains("before_hex"), "says what to compare: {err}");
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"someone's edit\n");
        assert!(path.exists(), "the journal is kept for a person to read");
    }

    /// A hard link shares the file's inode: a write in place shows through it, a rename over never does.
    #[cfg(unix)]
    #[test]
    fn every_write_is_whole_keeps_the_mode_and_leaves_no_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        std::fs::set_permissions(root.join("a.txt"), std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::hard_link(root.join("a.txt"), root.join("before.link")).unwrap();
        let held = planted(&root);
        assert_eq!(std::fs::read(root.join("before.link")).unwrap(), b"a\n", "planted over, never in place");
        std::fs::hard_link(root.join("a.txt"), root.join("after.link")).unwrap();
        held.restore().unwrap();
        assert_eq!(std::fs::read(root.join("after.link")).unwrap(), b"A\n", "restored over, never in place");
        assert_eq!(std::fs::metadata(root.join("a.txt")).unwrap().permissions().mode() & 0o777, 0o750);
        originals(&root);
        assert_eq!(leftovers(&root), Vec::<String>::new());
    }

    /// A crash between a temp file's write and its rename: the file is still its bytes from before, and
    /// the restore removes the half-written temp.
    #[test]
    fn a_temp_file_a_crash_left_goes_with_the_restore() {
        let root = tree(&[("a.txt", b"a\n"), ("gone.txt", b"g\n")]);
        let changes = super::super::patch::plan(&root, PATCH.as_bytes()).unwrap();
        let held = write(&root, journal_for(&root, &new_id(), PATCH.as_bytes(), &changes)).unwrap();
        std::fs::write(temp_for(&root, &held.journal.id, "a.txt"), b"hal").unwrap();
        assert_eq!(leftovers(&root).len(), 1);
        drop(held);
        sweep(&root).unwrap();
        originals(&root);
        assert_eq!(leftovers(&root), Vec::<String>::new());
    }

    fn leftovers(root: &Path) -> Vec<String> {
        let names = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned());
        names.filter(|n| n.ends_with(".tmp")).collect()
    }
}
