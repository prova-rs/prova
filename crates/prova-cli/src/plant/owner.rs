//! One tree, one owner: `.prova/plant/tree.lock` under the tree's root.
//!
//! Every ordinary run holds it SHARED for its life, and a plant holds it EXCLUSIVELY from before its
//! clean-tree check until the tree is restored: no run ever judges a half-planted tree, and no plant
//! lands under a run that is judging the clean one. Neither side waits: a refusal names the other.
//!
//! The flock is the only liveness answer; the file's text is the last owner's id, read only while the
//! lock is held exclusively. The plant's own runs, and the processes their rows start, carry that id
//! in `PROVA_PLANT`: they are the owner, so they neither take the lock nor are refused by it.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The plant a process runs under: set by the plant's driver, inherited by everything its rows start.
pub(crate) const ENV: &str = "PROVA_PLANT";

/// The plant id this process carries, if any. It names an owner; it never makes one: whoever reads it
/// compares it with a plant that is live in the tree at hand.
pub(crate) fn env_id() -> Option<String> {
    std::env::var(ENV).ok().filter(|id| !id.is_empty())
}

/// A tree held, released when dropped or when the process ends.
#[derive(Debug)]
pub(crate) struct Held {
    _file: Option<File>,
}

impl Held {
    /// Nothing held: a run in no repository.
    pub(crate) fn none() -> Held {
        Held { _file: None }
    }
}

fn path(root: &Path) -> PathBuf {
    super::journal::dir(root).join("tree.lock")
}

fn open(root: &Path) -> std::io::Result<File> {
    prova_core::state::ensure_self_ignoring(&super::journal::dir(root))?;
    std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path(root))
}

/// The id of the plant that holds `root`, as it wrote it. Read only while the lock is held exclusively.
fn holder(root: &Path) -> String {
    std::fs::read_to_string(path(root)).unwrap_or_default().trim().to_string()
}

/// Hold `root` for an ordinary run. A tree where prova can write no lock file can hold no plant either
/// (its journal lives beside the lock), so such a run proceeds unheld.
pub(crate) fn share(root: &Path) -> Result<Held, String> {
    let Ok(file) = open(root) else { return Ok(Held::none()) };
    let at = path(root);
    if prova_core::locks::try_lock_settled(&file, true).map_err(|e| format!("{}: {e}", at.display()))? {
        return Ok(Held { _file: Some(file) });
    }
    let id = holder(root);
    if env_id().is_some_and(|mine| mine == id) {
        return Ok(Held::none());
    }
    Err(format!(
        "a plant is running here: {id} (`prova tests falsify --patch` holds {}); wait for it to finish — \
         its tree is not the tree this run would judge",
        at.display()
    ))
}

/// Own `root` for plant `id`, exclusively. Refused by name, never waited for, while any run or any
/// other plant holds it (a plant's own children included: a plant is never planted on).
pub(crate) fn own(root: &Path, id: &str) -> Result<Held, String> {
    let at = path(root);
    let fail = |e: std::io::Error| format!("{}: {e}", at.display());
    let mut file = open(root).map_err(fail)?;
    if !prova_core::locks::try_lock_settled(&file, false).map_err(fail)? {
        // Only runs hold it shared, so a shared take tells a run from a plant.
        return Err(if prova_core::locks::try_lock_shared(&file).map_err(fail)? {
            format!(
                "a prova run is in flight in this tree (it holds {}), and a plant would change the tree under it — \
                 wait for it to finish",
                at.display()
            )
        } else {
            format!("a plant is running here: {} (it holds {}); wait for it to finish", holder(root), at.display())
        });
    }
    file.set_len(0).and_then(|()| file.write_all(id.as_bytes())).map_err(fail)?;
    Ok(Held { _file: Some(file) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lock just released is taken though children are being spawned: a child between its fork and its exec
    /// holds a copy of the lock's open file, so it looks held for a moment and is never read as a live owner.
    #[test]
    fn a_released_lock_is_taken_while_children_are_spawned() {
        let root = crate::plant::test_tree("plant-owner-forks", &[("a.txt", b"a\n")]);
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let spawning = {
            let stop = std::sync::Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = std::process::Command::new("/usr/bin/true").status();
                }
            })
        };
        let mut refused = Vec::new();
        for n in 0..300 {
            drop(share(&root).unwrap());
            if let Err(why) = own(&root, &format!("plant-{n}-1")) {
                refused.push(why);
            }
        }
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        spawning.join().unwrap();
        assert!(refused.is_empty(), "{} of 300 refused: {:?}", refused.len(), refused.first());
    }

    #[test]
    fn runs_share_a_tree_and_a_plant_owns_it_alone() {
        let root = crate::plant::test_tree("plant-owner", &[("a.txt", b"a\n")]);
        let (one, two) = (share(&root).unwrap(), share(&root).unwrap());
        let err = own(&root, "plant-1-1").unwrap_err();
        assert!(err.contains("a prova run is in flight") && err.contains("tree.lock"), "{err}");
        drop((one, two));
        let plant = own(&root, "plant-1-1").unwrap();
        assert!(own(&root, "plant-2-2").unwrap_err().contains("plant-1-1"));
        assert!(share(&root).unwrap_err().contains("plant-1-1"));
        drop(plant);
        assert!(share(&root).is_ok(), "the tree is free once the plant is gone, whatever the file still says");
    }
}
