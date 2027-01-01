use std::path::{Path, PathBuf};

use super::made;

/// A root of the test's own under the system's temp dir, removed when dropped (this crate's tests take no tempfile).
struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Root {
        let root = std::env::temp_dir().join(format!("prova-git-template-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a root");
        Root(root)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_template_is_empty_hooks_and_info_and_is_made_again_in_place() {
    let root = Root::new("made");
    let dir = root.path().join("cache").join("git-template");
    assert_eq!(made(&dir).expect("made"), dir);
    let mut parts: Vec<String> = std::fs::read_dir(&dir)
        .expect("read")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    parts.sort();
    assert_eq!(parts, ["hooks", "info"]);
    for part in &parts {
        assert_eq!(std::fs::read_dir(dir.join(part)).expect("read").count(), 0, "{part} is empty");
    }
    assert_eq!(made(&dir).expect("made again"), dir, "a template already there is taken as it is");
}

#[test]
fn a_cache_that_cant_hold_it_is_said_by_its_path() {
    let root = Root::new("blocked");
    let file = root.path().join("a-file");
    std::fs::write(&file, "").expect("write");
    let why = made(&file.join("git-template")).expect_err("a file stands where the template goes");
    assert!(why.contains(&file.display().to_string()), "{why}");
}

#[test]
fn a_template_holding_anything_else_is_refused_by_its_path() {
    let root = Root::new("dropped");
    let dir = root.path().join("git-template");
    made(&dir).expect("made");
    let dropped = dir.join("hooks").join("pre-commit");
    std::fs::write(&dropped, "#!/bin/sh\n").expect("write");
    let why = made(&dir).expect_err("a hook someone dropped in would reach every repository");
    assert!(why.contains(&dropped.display().to_string()), "{why}");
    std::fs::remove_file(&dropped).expect("remove");
    std::fs::write(dir.join("description"), "").expect("write");
    assert!(made(&dir).expect_err("a file beside hooks/ and info/").contains("description"));
}
