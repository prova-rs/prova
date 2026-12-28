use super::*;

/// A root of the test's own under the system's temp dir, removed when dropped (this crate's tests take no tempfile).
struct Root(PathBuf);

impl Root {
    fn new(name: &str) -> Root {
        let root = std::env::temp_dir().join(format!("prova-gate-tmpdir-{name}-{}", std::process::id()));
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

/// A dead run's dir that takes its time to remove never holds the probe: the probe answers with it claimed, its old name
/// gone, and the run's end gives the reap no more than its bound. Red with the claimed dirs removed inside the probe, as
/// they were (the Studio, 2026-12-23: 13 gates refused as tmpdir infra by one dead run's 29,142 files).
#[test]
fn a_reap_that_never_ends_holds_neither_the_probe_nor_the_run() {
    let root = Root::new("stalled");
    std::fs::create_dir(root.path().join("prova-7ffffffe")).expect("a dead run's dir");
    let (dir, claimed) = probed(root.path(), "PROVA_GATE_TMPDIR=", Duration::from_secs(5)).expect("the probe answers");
    assert!(!root.path().join("prova-7ffffffe").exists(), "the dead run's dir is claimed by its rename");
    assert_eq!(claimed.len(), 1, "{claimed:?}");

    // A remove that never returns until the test lets it go.
    let (free, held) = mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let gate = GateDir::reaping(
        dir.clone(),
        claimed.clone(),
        Box::new(move |_| {
            let _ = held.lock().map(|held| held.recv());
        }),
    );
    drop(gate);
    assert!(!dir.exists(), "the run's own dir goes with it, whatever the reap is doing");
    assert!(claimed[0].exists(), "what the reap didn't finish is left, claimed by a pid gone with the run");
    drop(free);
}

/// The claimed dirs are removed once the probe has answered, and the run's own is made afresh: a dead run's dir with the
/// run's own pid is claimed too, never written into.
#[test]
fn what_was_claimed_is_removed_and_the_runs_own_dir_is_fresh() {
    let root = Root::new("fresh");
    let me = std::process::id();
    let own = root.path().join(format!("prova-{me:x}"));
    std::fs::create_dir(&own).expect("a dead run's dir with this pid");
    std::fs::write(own.join("left"), "by the dead run").expect("its leavings");
    std::fs::create_dir(root.path().join("prova-7ffffffe")).expect("a dead run's dir");
    let (dir, claimed) = probed(root.path(), "PROVA_GATE_TMPDIR=", Duration::from_secs(5)).expect("the probe answers");
    assert_eq!(dir, own);
    assert!(!own.join("left").exists(), "the run's dir is its own, not the dead run's");
    assert_eq!(claimed.len(), 2, "{claimed:?}");
    drop(GateDir::reaping(dir, claimed.clone(), Box::new(|path| drop(std::fs::remove_dir_all(path)))));
    for path in &claimed {
        assert!(!path.exists(), "{} is reaped within the run's end", path.display());
    }
}

/// A claim is its claimer's while it lives, so two runs never remove the same dir; a claim of a dead run's is taken,
/// and a name prova didn't give never is.
#[test]
fn a_live_runs_claim_is_its_own_and_a_dead_ones_is_taken() {
    let root = Root::new("claims");
    for name in ["prova-10.reap-0", "prova-20.reap-3", "prova-30", "cafe", "prova-zz", "prova-40.reap-x"] {
        std::fs::create_dir(root.path().join(name)).expect("a dir");
    }
    let live = |pid: u32| pid == 0x10 || pid == 0x30;
    let claimed = claim_dead(root.path(), 0x99, |pid| !live(pid));
    let names: Vec<String> =
        claimed.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into()).collect();
    assert_eq!(names, vec!["prova-99.reap-0".to_owned()], "only the dead claimer's dir is taken");
    for kept in ["prova-10.reap-0", "prova-30", "cafe", "prova-zz", "prova-40.reap-x"] {
        assert!(root.path().join(kept).exists(), "{kept} is kept");
    }
}

/// The names the reap reads: a run's own, a claim of one, and nothing else.
#[test]
fn a_dir_is_named_by_its_runs_pid_or_by_none() {
    assert_eq!(named_pid("prova-7ffffffe"), Some(0x7fff_fffe));
    assert_eq!(named_pid("prova-1a.reap-12"), Some(0x1a));
    for none in ["cafe", "prova-", "prova-zz", "prova-1a.reap-", "prova-1a.reap-x", "prova-1a.other"] {
        assert_eq!(named_pid(none), None, "{none}");
    }
}

/// L's should: the claims are renames into the dir being read, and POSIX leaves unsaid whether a read already open
/// lists a name made after it began. The names are read whole first, so each dead run's dir is claimed once, however
/// many there are.
#[test]
fn each_dead_runs_dir_is_claimed_once() {
    let root = Root::new("once");
    const DEAD: u32 = 2000;
    for pid in 1..=DEAD {
        std::fs::create_dir(root.path().join(format!("prova-{pid:x}"))).expect("a dead run's dir");
    }
    let claimed = claim_dead(root.path(), 0x9999, |_| true);
    let unique: std::collections::BTreeSet<&PathBuf> = claimed.iter().collect();
    assert_eq!(unique.len(), claimed.len(), "no claim is said twice");
    assert_eq!(claimed.len(), usize::try_from(DEAD).expect("fits"), "each dead run's dir, once");
}

/// A host file names the root, a missing key names none, and a key this build doesn't know is a WARN, never a refusal.
/// A newer schema, a schema that isn't a number, and a root that isn't a path are refused by name.
#[test]
fn a_host_file_names_its_root_and_refuses_what_it_cant_read() {
    let file = Path::new("/h/.config/prova/host.toml");
    let (root, warns) = host_root_of("scratch_root = \"/Volumes/AIML/prova/scratch\"\n", file).expect("it reads");
    assert_eq!((root, warns.len()), (Some(PathBuf::from("/Volumes/AIML/prova/scratch")), 0));
    assert_eq!(host_root_of("", file).expect("empty reads"), (None, Vec::new()));
    let (root, warns) = host_root_of("schema = 1\nscratch_root = \"/r\"\nlater = true\n", file).expect("it reads");
    assert_eq!(root, Some(PathBuf::from("/r")));
    assert!(warns.len() == 1 && warns[0].contains("`later`"), "{warns:?}");
    for (text, says) in [
        ("schema = 2\nscratch_root = \"/r\"\n", "is schema 2"),
        ("schema = \"one\"\n", "schema is"),
        ("scratch_root = 3\n", "scratch_root is 3"),
        ("scratch_root = \"\"\n", "scratch_root is"),
        ("scratch_root = \"/r\n", "isn't TOML"),
    ] {
        let refused = host_root_of(text, file).expect_err(text);
        assert!(refused.contains(says) && refused.contains("host.toml"), "{text}: {refused}");
    }
}

/// A root that isn't there is told apart from one that is there and can't hold a dir: only the first is absent, which a
/// host file's root answers with the default.
#[test]
fn only_a_root_that_isnt_there_reads_as_absent() {
    let root = Root::new("absent");
    let gone = root.path().join("unmounted");
    let absent = probed(&gone, "scratch_root in host.toml: ", Duration::from_secs(5)).expect_err("no root");
    assert!(absent.absent, "{}", absent.why);
    let file = root.path().join("a-file");
    std::fs::write(&file, b"x").expect("a file");
    let there = probed(&file, "scratch_root in host.toml: ", Duration::from_secs(5)).expect_err("not a dir");
    assert!(!there.absent, "{}", there.why);
    assert!(there.why.contains("is not a directory"), "{}", there.why);
}
