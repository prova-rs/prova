//! End-to-end (hermetic: git, no docker, no network): `prova tests falsify --patch <diff>` plants a
//! defect in a clean tree, runs the selection under it `--runs` times, inverts the verdict, restores
//! the tree byte for byte and says what it left on its last line; a planted run's record names the
//! planted tree; a dirty tree or a patch that does not apply exactly is refused before anything is
//! written; and a journal a dead run left is restored by the next prova, while a live one is not. A
//! plant proves only what it turns red: a row not green on the clean tree, a row that only fails because
//! a child `prova` was refused, and a conduct that does not build are no proof. One plant or any number
//! of runs holds a tree, never both; and a signalled plant restores it.

use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};

use sha2::{Digest, Sha256};

const GOOD: &str = "good\n";
const PATCH: &str = "--- a/value.txt\n+++ b/value.txt\n@@ -1 +1 @@\n-good\n+bad\n";

/// A scratch git repository holding a one-file package, committed clean; removed on drop.
struct Repo {
    base: PathBuf,
}

impl Repo {
    fn new(tag: &str) -> Repo {
        let base = std::env::temp_dir().join(format!("prova-plant-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = Repo { base };
        let dir = repo.dir();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        std::fs::write(dir.join("prova.toml"), "[run]\nproofs = [\"tests\"]\n").unwrap();
        std::fs::write(dir.join(".gitignore"), "/.x/\n/.luarc.json\n").unwrap();
        std::fs::write(dir.join("value.txt"), GOOD).unwrap();
        std::fs::write(
            dir.join("tests/value_test.lua"),
            "prova.test(\"the value is good\", function(t)\n  t:expect(fs.read(prova.root .. \"/value.txt\")):equals(\"good\\n\")\nend)\n\n\
             prova.test(\"one is one\", function(t)\n  t:expect(1):equals(1)\nend)\n",
        )
        .unwrap();
        repo.git(&["init", "-q"]);
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "clean"]);
        std::fs::write(repo.patch(), PATCH).unwrap();
        repo
    }

    fn dir(&self) -> PathBuf {
        self.base.join("repo")
    }

    /// Outside the repository, so the patch itself never dirties the tree.
    fn patch(&self) -> PathBuf {
        self.base.join("plant.diff")
    }

    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(self.dir())
            .output()
            .expect("git starts");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Another package in place of the one `new` made: `files` (path, text), committed clean.
    fn with(tag: &str, files: &[(&str, &str)]) -> Repo {
        let repo = Repo::new(tag);
        for (path, text) in files {
            let path = repo.dir().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-q", "-m", "the row's own files"]);
        repo
    }

    fn prova(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run prova")
    }

    fn command(&self, args: &[&str]) -> Command {
        let x = self.base.join("xdg");
        let mut command = Command::new(env!("CARGO_BIN_EXE_prova"));
        command
            .current_dir(self.dir())
            .args(args)
            .env("XDG_CACHE_HOME", x.join("cache"))
            .env("XDG_DATA_HOME", x.join("data"))
            .env("XDG_CONFIG_HOME", x.join("config"))
            .env_remove("PROVA_PROFILE")
            .env_remove("PROVA_VAR_DIR")
            .env_remove("GITHUB_ACTIONS")
            .env_remove("PROVA_PLANT")
            // A conduct's build goes with the scratch repository, never to the host's shared build dirs.
            .env("CARGO_TARGET_DIR", self.base.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", self.base.join("target"))
            // A crate of one file takes none of the host's build slots: these rows would wait behind its real builds.
            .env("PROVA_HORAI", "0");
        command
    }

    fn falsify(&self, extra: &[&str]) -> Output {
        self.falsify_command(extra).output().expect("run prova")
    }

    fn falsify_command(&self, extra: &[&str]) -> Command {
        let patch = self.patch();
        let mut args = vec!["tests", "falsify", "--patch", patch.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.command(&args)
    }

    /// `command` started, and waited for (bounded) until its row has touched `<base>/up`.
    fn in_flight(&self, mut command: Command) -> Child {
        let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("start prova");
        let up = self.base.join("up");
        if !polled(|| up.exists()) {
            let _ = child.kill();
            panic!("the row never came up: {}", said(&child.wait_with_output().unwrap()));
        }
        child
    }

    /// Let the row `in_flight` waits in go on, and the whole run end.
    fn release(&self, child: Child) -> Output {
        std::fs::write(self.base.join("go"), "").unwrap();
        child.wait_with_output().expect("the run ends")
    }

    /// Clean again: the file's bytes, no journal, nothing changed or left over.
    fn assert_restored(&self) {
        assert_eq!(self.value(), GOOD, "restored byte for byte");
        assert!(self.journals().is_empty(), "no journal is left");
        assert_eq!(self.git(&["status", "--porcelain", "--untracked-files=normal"]), "", "the tree is clean");
    }

    fn value(&self) -> String {
        std::fs::read_to_string(self.dir().join("value.txt")).unwrap()
    }

    fn journals(&self) -> Vec<PathBuf> {
        match std::fs::read_dir(self.dir().join(".prova/plant")) {
            Ok(rd) => rd
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

/// Whether `done` came true within a minute, looked at every 25 ms.
fn polled(done: impl Fn() -> bool) -> bool {
    (0..2400).any(|_| {
        done() || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            false
        }
    })
}

/// A row that says it is up (`<base>/up`) and waits, bounded, for `<base>/go`, whenever `when` holds.
/// Its shell ends with its directory too: a row whose prova was killed has nothing left to bound it.
fn waiting_row(when: &str) -> String {
    format!(
        "prova.test(\"waits\", function(t)\n  local base = prova.root .. \"/..\"\n  local value = fs.read(prova.root .. \"/value.txt\")\n  \
         if {when} then\n    shell.run({{ \"sh\", \"-c\", \"touch up; until [ -e go ] || [ ! -e up ]; do sleep 0.05; done\" }}, {{ cwd = base, timeout = \"120s\" }})\n  end\n  \
         t:expect(value):equals(\"good\\n\")\nend)\n"
    )
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn last_line(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).lines().last().unwrap_or_default().to_string()
}

/// The run ids a `red on …` last line names.
fn run_ids(line: &str) -> Vec<String> {
    line.split(['(', ')', ',', ' ']).filter(|w| w.starts_with("run-")).map(str::to_string).collect()
}

#[test]
fn a_plant_that_bites_is_red_on_every_run_and_the_tree_comes_back() {
    let repo = Repo::new("bites");
    let out = repo.falsify(&["-k", "value is good", "--runs", "2"]);
    let line = last_line(&out);
    assert!(out.status.success(), "{}", said(&out));
    assert!(
        line.starts_with("plant plant-")
            && line.contains(": red on 2 of 2 runs (")
            && line.ends_with("; tree restored"),
        "{line}"
    );
    assert_eq!(repo.value(), GOOD, "restored byte for byte");
    assert!(repo.journals().is_empty(), "the journal goes with the plant");
    assert_eq!(repo.git(&["status", "--porcelain", "--untracked-files=normal"]), "", "the tree is clean again");

    let ids = run_ids(&line);
    assert_eq!(ids.len(), 2, "each run its own id: {line}");
    assert_ne!(ids[0], ids[1]);
    let clean = String::from_utf8_lossy(&repo.prova(&["tree", "--rev", "HEAD"]).stdout).trim().to_string();
    let planted = format!("{clean}+plant:{}", hex::encode(Sha256::digest(PATCH.as_bytes())));
    for id in &ids {
        let shown = repo.prova(&["run", "show", id, "--format", "json"]);
        let json: serde_json::Value =
            serde_json::from_slice(&shown.stdout).unwrap_or_else(|e| panic!("{e}: {}", said(&shown)));
        assert_eq!(json["tree"].as_str(), Some(planted.as_str()), "{json}");
    }
}

#[test]
fn a_row_that_survives_the_plant_is_vacuous_and_the_run_is_red() {
    let repo = Repo::new("survives");
    let out = repo.falsify(&[]);
    let line = last_line(&out);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        line.contains("red on 0 of 1 run;") && line.contains("VACUOUS on run-") && line.contains("one is one"),
        "{line}"
    );
    assert!(line.ends_with("; tree restored"), "{line}");
    assert_eq!(repo.value(), GOOD);
}

#[test]
fn a_dirty_tree_is_refused_by_name_before_anything_is_written() {
    let repo = Repo::new("dirty");
    std::fs::write(repo.dir().join("scratch.txt"), "untracked").unwrap();
    let out = repo.falsify(&[]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
    let text = said(&out);
    assert!(text.contains("scratch.txt") && text.contains("commit or stash"), "{text}");
    assert_eq!(repo.value(), GOOD);
    assert!(repo.journals().is_empty());
}

#[test]
fn a_patch_that_does_not_apply_exactly_plants_nothing() {
    let repo = Repo::new("mismatch");
    std::fs::write(repo.patch(), "--- a/value.txt\n+++ b/value.txt\n@@ -1 +1 @@\n-gooood\n+bad\n").unwrap();
    let out = repo.falsify(&[]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
    assert!(said(&out).contains("value.txt: hunk 1 does not match"), "{}", said(&out));
    assert_eq!(repo.value(), GOOD);
    assert!(repo.journals().is_empty());
}

/// A journal as a dead plant leaves it: the planted bytes on disk, the originals in the journal.
fn dead_plant(repo: &Repo, id: &str) -> PathBuf {
    std::fs::write(repo.dir().join("value.txt"), "bad\n").unwrap();
    let dir = repo.dir().join(".prova/plant");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".gitignore"), "*\n").unwrap();
    let journal = serde_json::json!({
        "schema": 1, "id": id, "pid": 1, "patch_sha256": "00",
        "files": [{
            "path": "value.txt",
            "before_hex": hex::encode(GOOD),
            "before_sha256": hex::encode(Sha256::digest(GOOD.as_bytes())),
            "after_sha256": hex::encode(Sha256::digest(b"bad\n")),
        }],
    });
    let path = dir.join(format!("{id}.json"));
    std::fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    path
}

#[test]
fn the_next_prova_restores_a_dead_runs_plant_by_name() {
    let repo = Repo::new("dead");
    let path = dead_plant(&repo, "plant-1-1");
    let out = repo.prova(&["tests"]);
    assert!(said(&out).contains("restored plant plant-1-1 left by a dead run"), "{}", said(&out));
    assert!(out.status.success(), "the command then runs: {}", said(&out));
    assert_eq!(repo.value(), GOOD);
    assert!(!path.exists());
}

#[test]
fn a_live_plant_is_never_restored_and_nothing_runs_beside_it() {
    use fs2::FileExt;
    let repo = Repo::new("live");
    let path = dead_plant(&repo, "plant-2-2");
    let held = std::fs::OpenOptions::new().read(true).write(true).open(&path).unwrap();
    held.lock_exclusive().unwrap();
    let out = repo.prova(&["tests"]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(said(&out).contains("a plant is running here: plant-2-2"), "{}", said(&out));
    assert_eq!(repo.value(), "bad\n", "the live plant's bytes stay");
    assert!(path.exists());
    drop(held);
}

#[test]
fn the_plants_flags_belong_to_falsify() {
    let repo = Repo::new("flags");
    let patch = repo.patch();
    let out = repo.prova(&["--patch", patch.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
    assert!(said(&out).contains("prova tests falsify --patch"), "{}", said(&out));
    let out = repo.prova(&["--runs", "2"]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
}

/// The plant's own children run in its tree: a row that shells out to `prova` there is judged on what
/// it asserts, never turned red by a refusal of its own child (a red the inversion would call a proof).
#[test]
fn a_row_that_runs_prova_in_the_planted_tree_is_vacuous_when_it_never_reads_the_plant() {
    let row = |name: &str, args: &str| {
        format!(
            "prova.test(\"{name}\", function(t)\n  local r = shell.run({{ \"{bin}\", {args} }}, {{ cwd = prova.root }})\n  \
             t:expect(r.code):equals(0)\nend)\n",
            bin = env!("CARGO_BIN_EXE_prova")
        )
    };
    let learns = row("child learns", "\"learn\"");
    let runs = row("child runs", "\"-k\", \"one is one\"");
    let repo = Repo::with("children", &[("tests/child_test.lua", &format!("{learns}{runs}"))]);
    let clean = repo.prova(&["-k", "child"]);
    assert!(clean.status.success(), "green on the clean tree: {}", said(&clean));
    let out = repo.falsify(&["-k", "child"]);
    let line = last_line(&out);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    for name in ["child learns", "child runs"] {
        assert!(line.contains("VACUOUS on run-") && line.contains(&format!("{name} survived the plant")), "{line}");
    }
    repo.assert_restored();
}

#[test]
fn a_row_red_on_the_clean_tree_refuses_the_plant_by_name() {
    let repo = Repo::with(
        "baseline",
        &[
            ("tests/red_test.lua", "prova.test(\"always red\", function(t)\n  t:expect(1):equals(2)\nend)\n"),
            ("notes.txt", "a\n"),
        ],
    );
    std::fs::write(repo.patch(), "--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-a\n+b\n").unwrap();
    let out = repo.falsify(&["-k", "always red"]);
    let text = said(&out);
    assert_eq!(out.status.code(), Some(78), "{text}");
    assert!(
        text.contains("not green on the clean tree, so nothing was planted") && text.contains("always red is failed"),
        "{text}"
    );
    assert!(!text.contains("file(s) planted"), "{text}");
    repo.assert_restored();
}

#[test]
fn a_run_in_flight_refuses_a_plant_by_name() {
    let repo = Repo::with("run-first", &[("tests/wait_test.lua", &waiting_row("true"))]);
    let run = repo.in_flight(repo.command(&["-k", "waits"]));
    let out = repo.falsify(&["-k", "value is good"]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert!(said(&out).contains("a prova run is in flight in this tree"), "{}", said(&out));
    let ran = repo.release(run);
    assert!(ran.status.success(), "{}", said(&ran));
    let out = repo.falsify(&["-k", "value is good"]);
    assert!(out.status.success(), "the tree is free once the run is over: {}", said(&out));
}

/// The plant owns the tree from before its clean run: no journal is there yet, and nothing else runs.
#[test]
fn a_plant_in_flight_refuses_a_second_plant_and_a_run_by_name() {
    let repo = Repo::with("plant-first", &[("tests/wait_test.lua", &waiting_row("true"))]);
    let plant = repo.in_flight(repo.falsify_command(&["-k", "waits"]));
    assert!(repo.journals().is_empty(), "still in the run of the clean tree");
    for out in [repo.falsify(&["-k", "value is good"]), repo.prova(&["-k", "one is one"])] {
        assert_eq!(out.status.code(), Some(2), "{}", said(&out));
        assert!(said(&out).contains("a plant is running here: plant-"), "{}", said(&out));
    }
    let planted = repo.release(plant);
    assert!(planted.status.success(), "{}", said(&planted));
    repo.assert_restored();
}

#[cfg(unix)]
#[test]
fn a_signalled_plant_restores_the_tree_and_leaves_no_journal() {
    let repo = Repo::with("sigint", &[("tests/wait_test.lua", &waiting_row("value ~= \"good\\n\""))]);
    let mut plant = repo.in_flight(repo.falsify_command(&["-k", "waits"]));
    assert_eq!(repo.value(), "bad\n", "planted");
    assert_eq!(repo.journals().len(), 1);
    // SAFETY: a signal to the child this test started and has not yet reaped.
    assert_eq!(unsafe { libc::kill(plant.id() as i32, libc::SIGINT) }, 0);
    let ended = std::cell::Cell::new(None);
    let child = std::cell::RefCell::new(&mut plant);
    polled(|| {
        ended.set(child.borrow_mut().try_wait().unwrap());
        ended.get().is_some()
    });
    std::fs::write(repo.base.join("go"), "").unwrap();
    assert_eq!(ended.get().and_then(|s| s.code()), Some(130));
    let out = plant.wait_with_output().unwrap();
    assert!(said(&out).contains("stopped by a signal; tree restored"), "{}", said(&out));
    repo.assert_restored();
}

#[test]
fn a_journal_that_cannot_be_restored_says_what_to_do_and_stops_only_what_reads_the_tree() {
    let repo = Repo::new("broken");
    let path = dead_plant(&repo, "plant-3-3");
    std::fs::write(repo.dir().join("value.txt"), "someone's edit\n").unwrap();
    for judged in [repo.prova(&["tests"]), repo.prova(&[])] {
        assert_eq!(judged.status.code(), Some(2), "{}", said(&judged));
        assert!(
            said(&judged).contains(&format!("{}'", path.file_name().unwrap().to_string_lossy())),
            "{}",
            said(&judged)
        );
        assert!(said(&judged).contains("rm '") && said(&judged).contains("before_hex"), "{}", said(&judged));
    }
    for args in [&["learn"][..], &["--help"], &["--version"], &["tests", "falsify", "--help"]] {
        let out = repo.prova(args);
        assert!(out.status.success() && !out.stdout.is_empty(), "{args:?} answers: {}", said(&out));
    }
    assert_eq!(repo.value(), "someone's edit\n");
    std::fs::write(&path, "{ not json").unwrap();
    assert!(repo.prova(&["learn"]).status.success());
    let out = repo.prova(&["tests"]);
    assert!(out.status.code() == Some(2) && said(&out).contains("rm '"), "{}", said(&out));
}

#[cfg(unix)]
#[test]
fn a_patch_through_a_symlink_is_refused_by_name() {
    let repo = Repo::new("symlink");
    let outside = repo.base.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("a.txt"), "a\n").unwrap();
    std::os::unix::fs::symlink(&outside, repo.dir().join("linked")).unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "a link"]);
    std::fs::write(repo.patch(), "--- a/linked/a.txt\n+++ b/linked/a.txt\n@@ -1 +1 @@\n-a\n+b\n").unwrap();
    let out = repo.falsify(&[]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
    assert!(said(&out).contains("linked/a.txt: linked is a symlink"), "{}", said(&out));
    assert_eq!(std::fs::read_to_string(outside.join("a.txt")).unwrap(), "a\n");
}

/// A one-crate cargo workspace whose `ut` proof adopts its two cases (`cargo.verify`), or `None` (said)
/// where this host has no cargo-nextest.
fn nextest_repo(tag: &str) -> Option<Repo> {
    if !Command::new("cargo").args(["nextest", "--version"]).output().is_ok_and(|o| o.status.success()) {
        prova_core::errln!("skipped: this host has no cargo-nextest");
        return None;
    }
    let repo = Repo::with(
        tag,
        &[
            ("prova.toml", "[run]\nproofs = [\"proofs\"]\n[modules]\nfrom = [\"cargo\"]\n"),
            (".gitignore", "/.x/\n/.luarc.json\ntarget/\n"),
            ("Cargo.toml", "[workspace]\nmembers = [\"a\"]\nresolver = \"2\"\n"),
            (".config/nextest.toml", "[profile.prova]\njunit = { path = \"junit.xml\" }\n"),
            ("a/Cargo.toml", "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("a/src/lib.rs", "#[cfg(test)]\nmod tests {\n#[test]\nfn breaks() { assert_eq!(1, 1); }\n#[test]\nfn holds() {}\n}\n"),
            (
                "a/proofs/a_test.lua",
                "local cargo = require(\"prova.cargo\")\ncargo.configure{ profile = \"prova\" }\n\
                 prova.test(\"a's cases pass\", { locks = { prova.writes(\"cargo\") } }, function(t) cargo.verify(t) end)\n",
            ),
        ],
    );
    let locked = Command::new("cargo").args(["generate-lockfile", "--offline"]).current_dir(repo.dir()).output();
    let locked = locked.expect("cargo starts");
    assert!(locked.status.success(), "{}", said(&locked));
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "the lock file"]);
    Some(repo)
}

/// `nextest_repo`'s patch: `breaks`'s body becomes `body`.
fn plant_body(repo: &Repo, body: &str) {
    let patch = format!(
        "--- a/a/src/lib.rs\n+++ b/a/src/lib.rs\n@@ -4 +4 @@\n-fn breaks() {{ assert_eq!(1, 1); }}\n+fn breaks() {{ {body} }}\n"
    );
    std::fs::write(repo.patch(), patch).unwrap();
}

#[test]
fn a_named_case_of_a_real_conduct_is_judged_alone() {
    let Some(repo) = nextest_repo("case") else { return };
    plant_body(&repo, "assert_eq!(1, 2);");
    let out = repo.falsify(&["--case", "tests::breaks"]);
    let line = last_line(&out);
    assert!(out.status.success(), "{}", said(&out));
    assert!(line.contains("red on 1 of 1 run (run-") && line.ends_with("; tree restored"), "{line}");
    assert!(!line.contains("holds"), "the unnamed case, green under the plant, is not judged: {line}");
    let out = repo.falsify(&["--case", "tests::holds"]);
    let line = last_line(&out);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(line.contains("tests::holds passed under the plant"), "{line}");
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_plant_that_does_not_build_is_no_proof_with_or_without_a_case() {
    let Some(repo) = nextest_repo("no-build") else { return };
    plant_body(&repo, "let _n: u32 = \"words\";");
    for extra in [&[][..], &["--case", "tests::breaks"][..]] {
        let out = repo.falsify(extra);
        let line = last_line(&out);
        assert_eq!(out.status.code(), Some(1), "{}", said(&out));
        assert!(line.contains("the plant does not build on run-") && line.contains("a adopted no case"), "{line}");
        assert!(line.contains("red on 0 of 1 run"), "{line}");
    }
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_file_the_clean_run_itself_changes_is_never_planted_on() {
    let row = "prova.test(\"rewrites notes\", function(t)\n  fs.write(prova.root .. \"/notes.txt\", \"a\\nb\\nmine\\n\")\n  t:expect(1):equals(1)\nend)\n";
    let repo = Repo::with("rewrites", &[("notes.txt", "a\nb\n"), ("tests/rewrite_test.lua", row)]);
    std::fs::write(repo.patch(), "--- a/notes.txt\n+++ b/notes.txt\n@@ -1 +1 @@\n-a\n+A\n").unwrap();
    let out = repo.falsify(&["-k", "rewrites notes"]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
    assert!(said(&out).contains("changed during the run of the clean tree"), "{}", said(&out));
    assert_eq!(std::fs::read_to_string(repo.dir().join("notes.txt")).unwrap(), "a\nb\nmine\n");
    assert!(repo.journals().is_empty());
}

#[test]
fn the_help_and_the_topic_say_a_planted_hang_meets_the_thirty_minute_wall() {
    let repo = Repo::new("wall");
    for args in [&["tests", "falsify", "--help"][..], &["learn", "plant"]] {
        let text = said(&repo.prova(args));
        assert!(text.contains("30-minute wall") && !text.contains("only bound"), "{args:?}: {text}");
    }
}

/// E m/55684: a row green on the clean tree that skips under the plant was never judged, so another row's red
/// is no proof of it; the plant is vacuous and names it.
#[test]
fn a_row_that_skips_under_the_plant_is_named_and_the_plant_is_vacuous() {
    let repo = Repo::with(
        "vanished",
        &[(
            "tests/value_test.lua",
            "prova.test(\"the value is good\", function(t)\n  t:expect(fs.read(prova.root .. \"/value.txt\")):equals(\"good\\n\")\nend)\n\n\
             prova.test(\"the planted tree has nothing for me\", function(t)\n  if fs.read(prova.root .. \"/value.txt\") ~= \"good\\n\" then t:skip(\"the value moved\") end\n  t:expect(1):equals(1)\nend)\n",
        )],
    );
    let out = repo.falsify(&[]);
    let line = last_line(&out);
    assert!(!out.status.success(), "one row's red is no proof of the other: {}", said(&out));
    assert!(line.contains("the planted tree has nothing for me did not run under the plant"), "{line}");
    assert!(line.contains("the value moved"), "with the skip's own reason: {line}");
    assert_eq!(std::fs::read_to_string(repo.dir().join("value.txt")).unwrap(), GOOD, "the tree comes back");
}

impl Repo {
    /// `prova run show <id> --format json`.
    fn show(&self, id: &str) -> serde_json::Value {
        let out = self.prova(&["run", "show", id, "--format", "json"]);
        assert!(out.status.success(), "{}", said(&out));
        serde_json::from_slice(&out.stdout).expect("run show says JSON")
    }

    /// The kept runs whose tree carries `mark`, as `run show` says them.
    fn shown_on(&self, mark: &str) -> Vec<serde_json::Value> {
        let runs = self.dir().join(".prova/var/runs");
        let mut ids: Vec<String> = std::fs::read_dir(runs)
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().to_str()?.strip_suffix(".json").map(str::to_string))
            .collect();
        ids.sort();
        ids.iter().map(|id| self.show(id)).filter(|r| r["tree"].as_str().is_some_and(|t| t.contains(mark))).collect()
    }

    fn patches(&self) -> Vec<PathBuf> {
        let dir = std::fs::read_dir(self.dir().join(".prova/var/runs/patches"));
        dir.into_iter().flatten().map(|e| e.unwrap().path()).collect()
    }
}

/// What `run` says of the row (or case) named `name`: its stored outcome, and the plant's word on it.
fn row_of<'a>(run: &'a serde_json::Value, name: &str) -> (&'a str, Option<&'a str>) {
    let rows = run["rows"].as_array().unwrap();
    let row = rows.iter().find(|r| r["name"].as_str().unwrap().ends_with(name)).unwrap_or_else(|| panic!("{run}"));
    (row["outcome"].as_str().unwrap(), row["plant"].as_str())
}

/// E m/55849: the record says by value which rows went red, so no reader undoes the inversion.
#[test]
fn run_show_says_what_the_plant_proved_of_each_row_and_what_was_planted() {
    let repo = Repo::new("stamp");
    repo.falsify(&["--runs", "2"]);
    let runs = repo.shown_on("+plant:");
    assert_eq!(runs.len(), 2);
    for run in &runs {
        assert_eq!(row_of(run, "the value is good"), ("passed", Some("red")), "stored inverted");
        assert_eq!(row_of(run, "one is one"), ("failed", Some("survived")), "stored inverted");
        let plant = &run["plant"];
        assert_eq!((plant["verdict"].as_str(), plant["restored"].as_bool()), (Some("vacuous"), Some(true)));
        assert_eq!((plant["red_on"].as_u64(), plant["of"].as_u64()), (Some(0), Some(2)));
        assert_eq!(plant["runs"], serde_json::json!([runs[0]["id"], runs[1]["id"]]));
        assert_eq!(plant["files"], serde_json::json!([{ "path": "value.txt", "change": "modified" }]));
        assert_eq!(plant["patch"]["text"].as_str(), Some(PATCH), "the defect itself, read back");
        let sha = hex::encode(Sha256::digest(PATCH.as_bytes()));
        assert_eq!(plant["patch"]["sha256"].as_str(), Some(sha.as_str()));
        assert!(run["tree"].as_str().unwrap().ends_with(&format!("+plant:{sha}")));
    }
    let clean = repo.shown_on("+baseline:");
    assert_eq!((clean.len(), &clean[0]["plant"]), (1, &serde_json::Value::Null), "the clean run is no plant's proof");
    assert_eq!(row_of(&clean[0], "the value is good"), ("passed", None));

    // A kept patch that is not the one planted is never shown as it.
    std::fs::write(&repo.patches()[0], "another\n").unwrap();
    let patch = repo.show(runs[0]["id"].as_str().unwrap())["plant"]["patch"].clone();
    assert!(patch["text"].is_null() && patch["why"].as_str().unwrap().contains("sha256 differs"), "{patch}");
}

#[test]
fn a_row_red_in_one_run_of_two_is_never_red() {
    let row = "prova.test(\"flaps\", function(t)\n  local n = prova.root .. \"/../ran\"\n  local had = fs.exists(n)\n  \
               local bad = fs.read(prova.root .. \"/value.txt\") ~= \"good\\n\"\n  if bad then fs.write(n, \"\") end\n  \
               t:expect(bad and not had):equals(false)\nend)\n";
    let repo = Repo::with("flaps", &[("tests/value_test.lua", row)]);
    let out = repo.falsify(&["--runs", "2"]);
    assert!(last_line(&out).contains("red on 1 of 2 runs"), "{}", said(&out));
    let runs = repo.shown_on("+plant:");
    assert_eq!(row_of(&runs[0], "flaps"), ("passed", Some("survived")), "red in this run, and still no proof");
    assert_eq!((runs[0]["plant"]["red_on"].as_u64(), runs[0]["plant"]["of"].as_u64()), (Some(1), Some(2)));
}

/// A red on one run of a plant that never ended is no proof: its record is there, and not stamped.
#[cfg(unix)]
#[test]
fn a_plant_stopped_before_its_end_stamps_nothing() {
    for signal in [libc::SIGKILL, libc::SIGINT] {
        let row = waiting_row("value ~= \"good\\n\" and fs.exists(base .. \"/ran\")").replace(
            "  t:expect(value)",
            "  if value ~= \"good\\n\" then fs.write(base .. \"/ran\", \"\") end\n  t:expect(value)",
        );
        let repo = Repo::with("unstamped", &[("tests/wait_test.lua", &row)]);
        let mut plant = repo.in_flight(repo.falsify_command(&["-k", "waits", "--runs", "2"]));
        // SAFETY: a signal to the child this test started and has not yet reaped.
        assert_eq!(unsafe { libc::kill(plant.id() as i32, signal) }, 0);
        plant.wait().unwrap();
        std::fs::write(repo.base.join("go"), "").unwrap();
        repo.prova(&["ps"]);
        assert_eq!(repo.value(), GOOD, "the tree is back");
        let runs = repo.shown_on("+plant:");
        assert_eq!(runs.len(), 1, "its first run ended, and was red");
        assert_eq!(row_of(&runs[0], "waits"), ("passed", None));
        assert!(runs[0]["plant"].is_null() && repo.patches().is_empty(), "{}", runs[0]["plant"]);
    }
}

/// The reaper sidecar never restores a plant: a killed plant's own reaper, started by its first conduct, was still
/// starting when the plant died, took the journal and restored the tree, and under load the next prova read it as a
/// live plant's with the tree still planted (horai sweep of c084db3a55ef). The next prova that reads the tree is the
/// one restorer. RED while `reap` swept like every other verb.
#[cfg(unix)]
#[test]
fn a_reaper_never_restores_a_plant() {
    let repo = Repo::with("reaper", &[("tests/wait_test.lua", &waiting_row("value ~= \"good\\n\""))]);
    let mut plant = repo.in_flight(repo.falsify_command(&["-k", "waits"]));
    // SAFETY: a signal to the child this test started and has not yet reaped.
    assert_eq!(unsafe { libc::kill(plant.id() as i32, libc::SIGKILL) }, 0);
    plant.wait().unwrap();
    let reap = repo.command(&["reap"]).stdin(Stdio::null()).output().expect("run prova reap");
    assert!(reap.status.success(), "{}", said(&reap));
    assert_eq!(repo.value(), "bad\n", "a reaper leaves the dead plant's tree as it found it");
    assert_eq!(repo.journals().len(), 1, "and its journal");
    std::fs::write(repo.base.join("go"), "").unwrap();
    repo.prova(&["ps"]);
    assert_eq!(repo.value(), GOOD, "the next prova restores it");
    assert!(repo.journals().is_empty(), "and removes the journal");
}

#[test]
fn a_plant_that_does_not_build_stamps_nothing_red() {
    let Some(repo) = nextest_repo("stamp-no-build") else { return };
    plant_body(&repo, "let _n: u32 = \"words\";");
    repo.falsify(&[]);
    let runs = repo.shown_on("+plant:");
    assert_eq!(runs[0]["plant"]["verdict"].as_str(), Some("no-build"));
    let rows = runs[0]["rows"].as_array().unwrap();
    assert!(!rows.is_empty() && rows.iter().all(|r| r["plant"].as_str() == Some("unjudged")), "{:?}", rows);
    assert!(
        rows.iter().any(|r| r["outcome"].as_str() == Some("passed")),
        "its conduct's row is stored as a red one is"
    );
}

#[test]
fn a_real_conducts_cases_are_stamped_one_by_one() {
    let Some(repo) = nextest_repo("stamp-cases") else { return };
    plant_body(&repo, "assert_eq!(1, 2);");
    repo.falsify(&["--case", "tests::breaks"]);
    let runs = repo.shown_on("+plant:");
    assert_eq!(row_of(&runs[0], "tests::breaks"), ("failed", Some("red")), "a case is stored as it came out");
    assert_eq!(row_of(&runs[0], "tests::holds"), ("passed", Some("survived")));
}

#[test]
fn a_patch_too_large_to_keep_is_refused_and_unused_ones_go() {
    let repo = Repo::new("kept-patches");
    let mut big = PATCH.to_string();
    big.push_str(&format!("# {}\n", "x".repeat(1024 * 1024)));
    std::fs::write(repo.patch(), big).unwrap();
    let out = repo.falsify(&["-k", "value is good"]);
    assert_eq!(out.status.code(), Some(78), "{}", said(&out));
    assert!(said(&out).contains("kept as its evidence") && repo.patches().is_empty(), "{}", said(&out));

    std::fs::write(repo.patch(), PATCH).unwrap();
    repo.falsify(&["-k", "value is good"]);
    assert_eq!(repo.patches().len(), 1);
    for run in repo.shown_on("+plant:") {
        std::fs::remove_file(repo.dir().join(format!(".prova/var/runs/{}.json", run["id"].as_str().unwrap()))).unwrap();
    }
    std::fs::write(repo.patch(), PATCH.replace("+bad", "+worse")).unwrap();
    repo.falsify(&["-k", "value is good"]);
    assert_eq!(repo.patches().len(), 1, "a patch no kept run was planted with goes");
    assert!(std::fs::read_to_string(&repo.patches()[0]).unwrap().contains("+worse"));
}

/// A plant whose tree is not back stamps nothing: the row edits the planted file, so it is never overwritten.
#[test]
fn a_plant_whose_tree_is_not_restored_stamps_nothing() {
    let row = "prova.test(\"meddles\", function(t)\n  local at = prova.root .. \"/value.txt\"\n  local value = fs.read(at)\n  \
               if value ~= \"good\\n\" then fs.write(at, \"mine\\n\") end\n  t:expect(value):equals(\"good\\n\")\nend)\n";
    let repo = Repo::with("unrestored", &[("tests/value_test.lua", row)]);
    let out = repo.falsify(&[]);
    assert!(!out.status.success() && said(&out).contains("NOT restored"), "{}", said(&out));
    // `run show` reads no tree to judge, but it is refused beside a journal nobody restored: read the record itself.
    let runs = repo.dir().join(".prova/var/runs");
    let texts: Vec<String> =
        std::fs::read_dir(runs).unwrap().filter_map(|e| std::fs::read_to_string(e.unwrap().path()).ok()).collect();
    let planted: Vec<&String> = texts.iter().filter(|t| t.contains("+plant:")).collect();
    assert_eq!(planted.len(), 1);
    assert!(!planted[0].contains("\"plant\": {") && repo.patches().is_empty(), "{}", planted[0]);
}

/// E m/55865: a row that fails through `prova.infra` under the plant failed for the environment, never for its
/// assertion: it is unjudged, in every run or in one, and the plant is no proof.
#[test]
fn a_row_that_fails_for_the_environment_under_the_plant_is_never_red() {
    let row = |when: &str| {
        format!(
            "prova.test(\"needs a daemon\", function(t)\n  local base = prova.root .. \"/..\"\n  \
             local bad = fs.read(prova.root .. \"/value.txt\") ~= \"good\\n\"\n  local again = fs.exists(base .. \"/ran\")\n  \
             if bad then fs.write(base .. \"/ran\", \"\") end\n  \
             if bad and {when} then prova.infra(\"the docker daemon is down\") end\n  t:expect(bad):equals(false)\nend)\n"
        )
    };
    for (tag, when, red_on) in [("infra", "true", 0), ("infra-once", "again", 1)] {
        let repo = Repo::with(tag, &[("tests/value_test.lua", &row(when))]);
        let out = repo.falsify(&["--runs", "2"]);
        let line = last_line(&out);
        assert_eq!(out.status.code(), Some(1), "{}", said(&out));
        assert!(line.contains(&format!("red on {red_on} of 2 runs")), "{line}");
        assert!(line.contains("could not be judged under the plant (infra: the docker daemon is down"), "{line}");
        let runs = repo.shown_on("+plant:");
        assert_eq!(row_of(&runs[1], "needs a daemon"), ("failed", Some("unjudged")), "kept as it failed");
        assert_eq!(row_of(&runs[0], "needs a daemon").1, Some("unjudged"), "in every run's stamp");
        assert_eq!(runs[0]["plant"]["verdict"].as_str(), Some("vacuous"));
    }
}

/// The plant breaks a tool's input, and the row raises infra for the tool: nothing was judged, and no account says so.
#[cfg(unix)]
#[test]
fn a_row_that_raises_infra_for_a_tool_the_plant_broke_is_never_red() {
    let row = "prova.test(\"its tool reads\", function(t)\n  \
               local r = shell.run({ \"sh\", \"-n\", prova.root .. \"/value.txt\" }, { merge_stderr = true })\n  \
               if r.code ~= 0 then prova.infra(\"sh cannot read it: \" .. r.stdout) end\n  t:expect(r.code):equals(0)\nend)\n";
    let repo = Repo::with("infra-input", &[("tests/value_test.lua", row)]);
    std::fs::write(repo.patch(), PATCH.replace("+bad", "+if then (")).unwrap();
    let out = repo.falsify(&[]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(
        last_line(&out).contains("could not be judged under the plant (infra: sh cannot read it"),
        "{}",
        said(&out)
    );
    assert_eq!(row_of(&repo.shown_on("+plant:")[0], "its tool reads"), ("failed", Some("unjudged")));
}

/// And through cargo, whose accounts are gone too: the plant breaks what cargo reads, so the row raises infra for it.
#[test]
fn a_plant_that_breaks_a_tools_input_judged_nothing() {
    let Some(repo) = nextest_repo("infra-tool") else { return };
    std::fs::write(
        repo.patch(),
        "--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,3 +1,3 @@\n [workspace]\n-members = [\"a\"]\n+members = [\"a\n resolver = \"2\"\n",
    )
    .unwrap();
    let out = repo.falsify(&[]);
    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    assert!(last_line(&out).contains("red on 0 of 1 run"), "{}", said(&out));
    let runs = repo.shown_on("+plant:");
    assert_eq!(runs.len(), 1);
    assert!(runs[0]["rows"].as_array().unwrap().iter().all(|r| r["plant"].as_str() == Some("unjudged")), "{}", runs[0]);
}

/// E m/55865: a row that only reads a conduct's account and adopts nothing, selected alone, judged nothing where
/// the build broke; where a case failed, its own assertion is a red.
#[test]
fn a_row_that_only_reads_an_account_is_unjudged_where_the_build_broke() {
    let Some(repo) = nextest_repo("reader") else { return };
    let reader = "local cargo = require(\"prova.cargo\")\ncargo.configure{ profile = \"prova\" }\n\
                  local opts = { locks = { prova.writes(\"cargo\") } }\n\
                  prova.test(\"reads its account\", opts, function(t)\n  local r = junit.load(cargo.account(t))\n  \
                  t:expect(r.passed):equals(2)\nend)\n\
                  prova.test(\"reads the file\", opts, function(t)\n  pcall(function() cargo.account(t) end)\n  \
                  local r = junit.load(prova.root .. \"/../target/prova-cargo/pid-\" .. prova.run_id:match(\"%-(%d+)$\") .. \"/a.xml\")\n  t:expect(r.passed):equals(2)\nend)\n";
    std::fs::write(repo.dir().join("a/proofs/reads_test.lua"), reader).unwrap();
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-q", "-m", "readers"]);
    for name in ["reads its account", "reads the file"] {
        plant_body(&repo, "let _n: u32 = \"words\";");
        let out = repo.falsify(&["-k", name]);
        assert!(last_line(&out).contains("the plant does not build"), "{name}: {}", said(&out));
        assert_eq!(out.status.code(), Some(1));
        let runs = repo.shown_on("+plant:");
        assert_eq!(row_of(runs.last().unwrap(), name).1, Some("unjudged"));
        plant_body(&repo, "assert_eq!(1, 2);");
        let out = repo.falsify(&["-k", name]);
        assert!(out.status.success(), "{name}: a case that failed is a red its reader sees: {}", said(&out));
        assert_eq!(row_of(repo.shown_on("+plant:").last().unwrap(), name).1, Some("red"));
    }
}
