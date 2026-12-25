//! Input-keyed reuse — a verdict carried across trees when what it reads is unchanged
//! (docs/plans/resume.md#phase-2).
//!
//! `--resume` keys a verdict on the WHOLE tree, so any move of `main` re-runs every proof. A leaf
//! that declares `inputs = { … }` narrows its own key to what it reads: the key ([`key::Key`]) is a
//! digest of its declared inputs' bytes (root-relative, so two checkouts of the same bytes agree), its
//! declaring file, its qualified path, the host's toolchain and the prova and package versions. A
//! PASS is filed under that key; under `--reuse` a later run whose key matches carries it forward
//! as reused-by-inputs, naming the run that executed it.
//!
//! This is opt-in by construction — the line incremental-prova.md drew ("cache conducts, never
//! proofs") still holds for every leaf that says nothing: an undeclared leaf always executes. The
//! declaration is the author's claim that the verdict reads nothing else, and the record says the
//! verdict was carried on that claim rather than pretending it ran.
//!
//! The STORE is one small JSON record per key, [`Kind::Reuse`] of a [`StateStore`] (the file store
//! keeps one file per key, written to a temp name and renamed, so a killed run leaves no torn entry),
//! only ever for a pass, pruned by age.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::state_store::{Kind, StateResult, StateStore};

pub mod across;
pub mod key;

/// The key's version tag: bump it whenever what a key covers changes, so no old entry can match.
/// v3: a leaf's declared `tools` (their stdout) join the key.
/// v4: a `cargo:dep-info` leaf's reads are the ones its own run left, stored with its pass and
/// re-digested at lookup, never the build dir's at plan time (L m/60180, D m/60195).
/// v5: a declared input reached through a link is read through it; it was left out, so a pass was
/// carried over a change behind the link.
/// v6: the verdict key ([`key::Key`]): the toolchain, the Xcode, the Nix profiles, what cargo reads
/// from the environment, the variables a leaf names and the run's packages join it.
pub const KEY_VERSION: &str = "inputs-v6";

/// Ends the key of a leaf whose reads are stored with its pass (`cargo:dep-info`): its entry
/// carries only while those stored reads still digest as they did when it passed.
pub const READS_SUFFIX: &str = "+reads";

/// How long one declared tool may take to answer: a version query, never work. Past it the tool is
/// unanswered, and the leaf that declared it is not keyed (it executes), said once by name.
pub const TOOL_WITHIN: Duration = Duration::from_secs(30);

/// Entries older than this are pruned when a run records: a store that only grows is a disk leak,
/// and a pass this old is a poor warrant anyway.
pub const MAX_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What a run hands the engine for input-keyed reuse: the store its passes are filed in and whether
/// this run may CARRY from it (`--reuse`). Keys are computed whenever a store exists, so a plain run
/// seeds what a later `--reuse` may carry.
#[derive(Debug, Clone)]
pub struct InputReuse {
    pub store: std::sync::Arc<dyn StateStore>,
    pub carry: bool,
    /// The writers whose greens other hosts earned this package takes ([`across`]): none, the
    /// default, takes this host's passes alone and asks no one.
    pub take_from: Vec<String>,
}

/// One filed pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub schema: u32,
    /// The file-qualified leaf path, checked again on lookup: a key names one leaf.
    pub path: String,
    /// The run that EXECUTED the pass — never a run that itself reused it.
    pub run_id: String,
    /// RFC 3339, for the person reading the store.
    pub at: String,
    /// For a [`READS_SUFFIX`] key: what the leaf's own run read, as cargo recorded it after the run.
    /// A lookup re-digests it, and an entry without it never carries such a key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reads: Option<Reads>,
    /// How many cases the leaf adopted from a deputy when it passed: a run that carries it adopts none, and says
    /// where they are by this. 0 in an entry an older build filed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub adopted: u64,
}

/// Whether a count is 0, so it is left unwritten.
#[allow(clippy::trivially_copy_pass_by_ref)] // serde hands it a reference
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// What one passing execution read: the paths (root-relative, or absolute outside the root), the
/// environment variables its builds declared, and their digest when it passed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reads {
    pub paths: Vec<String>,
    pub env: Vec<String>,
    pub digest: String,
}

/// The digest of a read set now: its paths' names and bytes, each variable's current value
/// (`<unset>` when unset), and cargo's config as read from `root` (crate::cargo_deps::config_digest).
/// The path list itself is in the digest, so another read set is another answer.
pub fn reads_digest(
    paths: &[String],
    env_names: &[String],
    root: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> String {
    let files = inputs_digest(paths, root);
    let config = crate::cargo_deps::config_digest(root);
    let lines: Vec<String> =
        env_names.iter().map(|v| format!("{v}={}", env(v).unwrap_or_else(|| "<unset>".to_string()))).collect();
    let mut parts = vec![files.as_str(), config.as_str()];
    parts.extend(lines.iter().map(String::as_str));
    crate::modules::digest_of_parts(&parts)
}

/// What one declared tool answered: its stdout, or why it gave none (it failed to start, exited
/// non-zero, or did not answer within its bound). Only an answer keys a leaf; anything else is the
/// leaf's reason to execute, never an empty string keyed as if it were the tool's version.
pub type ToolAnswer = Result<String, String>;

/// Run `command` (split on whitespace, no shell) from `root`, bounded by `within`, and return its
/// stdout. The child leads its own process group, which is killed whole if it outlives the bound,
/// so a version query that hangs never holds the run.
pub fn ask_tool(command: &str, root: &Path, within: Duration) -> ToolAnswer {
    use std::io::Read as _;
    let mut argv = command.split_whitespace();
    let Some(program) = argv.next() else { return Err(format!("tool {command:?} names no program")) };
    let mut cmd = std::process::Command::new(program);
    cmd.args(argv)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| format!("tool {command:?} did not start: {e}"))?;
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(s) = stdout.as_mut() {
            let _ = s.read_to_end(&mut out);
        }
        out
    });
    let deadline = std::time::Instant::now() + within;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() >= deadline => {
                kill_group(&mut child);
                let _ = child.wait();
                return Err(format!("tool {command:?} did not answer within {}s", within.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("tool {command:?} could not be waited on: {e}")),
        }
    };
    let out = reader.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("tool {command:?} exited {status}"));
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn kill_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        if let Ok(pid) = libc::pid_t::try_from(child.id()) {
            // SAFETY: killpg on the group this function created with process_group(0); an
            // already-gone group answers ESRCH, which is fine.
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
            return;
        }
    }
    let _ = child.kill();
}

/// The digest of a leaf's declared tools' answers, in declared order, or the first tool's reason
/// it gave none. No tools digests as a fixed empty marker, so a leaf without them keys as before.
pub fn tools_digest(tools: &[String], answers: &BTreeMap<String, ToolAnswer>) -> Result<String, String> {
    if tools.is_empty() {
        return Ok("no-tools".to_string());
    }
    let mut parts: Vec<String> = Vec::with_capacity(tools.len() * 2);
    for tool in tools {
        match answers.get(tool) {
            Some(Ok(out)) => {
                parts.push(tool.clone());
                parts.push(out.clone());
            }
            Some(Err(why)) => return Err(why.clone()),
            None => return Err(format!("tool {tool:?} was not asked")),
        }
    }
    let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
    Ok(crate::modules::digest_of_parts(&refs))
}

/// The root-relative digest of a leaf's declared inputs (see `modules::digest_paths_relative`).
pub fn inputs_digest(patterns: &[String], root: &Path) -> String {
    crate::modules::digest_paths_relative(patterns, root)
}

/// The digest of one file's bytes (a declaring `.prova.lua`). A file that cannot be read digests as
/// its absence, which matches no stored pass.
pub fn file_digest(path: &Path) -> String {
    use sha2::Digest as _;
    match std::fs::read(path) {
        Ok(bytes) => hex::encode(sha2::Sha256::digest(bytes)),
        Err(_) => "unreadable".to_string(),
    }
}

/// The pass filed under `key` for `path`, if any. An entry for another path (a collision, a
/// hand-edit), one that does not parse, or one the store cannot read is no pass.
pub fn lookup(store: &dyn StateStore, key: &str, path: &str) -> Option<Entry> {
    let bytes = store.get(Kind::Reuse, key).ok()??;
    let entry: Entry = serde_json::from_str(std::str::from_utf8(&bytes).ok()?).ok()?;
    (entry.path == path && entry.schema == 1).then_some(entry)
}

/// File a PASS under `key`, whole (the store never shows a reader half an entry). Overwrites: a
/// later execution of the same question is the fresher witness.
pub fn record(store: &dyn StateStore, key: &str, entry: &Entry) -> StateResult<()> {
    let text = serde_json::to_string(entry).map_err(std::io::Error::other)?;
    store.put(Kind::Reuse, key, text.as_bytes())
}

/// The selection: of the leaves whose keys this run computed (path → key), those with a filed pass
/// — path → the run that executed it. Paths already carried another way (`--resume`, the stronger
/// warrant) are left to that way, so a reused leaf is attributed to exactly one kind.
///
/// A [`READS_SUFFIX`] key carries only when its entry holds the reads its run left and they digest
/// now as they did then: an entry without reads, or with reads that moved, executes.
pub fn carried(
    store: &dyn StateStore,
    root: &Path,
    keys: &BTreeMap<String, String>,
    already: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let env = |v: &str| std::env::var(v).ok();
    keys.iter()
        .filter(|(path, _)| !already.contains(*path))
        .filter_map(|(path, key)| {
            let e = lookup(store, key, path)?;
            if key.ends_with(READS_SUFFIX) {
                let r = e.reads.as_ref()?;
                (reads_digest(&r.paths, &r.env, root, &env) == r.digest).then_some(())?;
            }
            Some((path.clone(), e.run_id))
        })
        .collect()
}

/// File every leaf of this run that EXECUTED and PASSED (`passed`), under its key. A failure, a
/// skip, a promise, or a leaf carried rather than executed is never filed: reuse only ever carries
/// a pass forward, and only from the run that earned it. Returns how many were filed.
///
/// A [`READS_SUFFIX`] key is filed with what cargo recorded after this run (`reads`, the run's own
/// expansion of `cargo:dep-info` from `root`), read once for every such leaf. When it can't be read,
/// those leaves are not filed, said once by name: they execute next time, never carried blind.
/// `run_began` is when the run started: the expansion judges each unit against the tree as it stood
/// then (crate::cargo_deps::expand).
pub fn file_passes(
    store: &dyn StateStore,
    root: Option<&Path>,
    keys: &BTreeMap<String, String>,
    passed: &BTreeMap<String, u64>,
    run_id: &str,
    (run_began, elsewhere): (SystemTime, Option<&str>),
    now: SystemTime,
) -> StateResult<usize> {
    let at = humantime::format_rfc3339_seconds(now).to_string();
    let env = |v: &str| std::env::var(v).ok();
    let mut reads: Option<Result<Reads, String>> = None;
    let mut n = 0;
    for (path, key) in keys {
        let Some(&adopted) = passed.get(path) else { continue };
        let (path, run_id, at) = (path.clone(), run_id.to_string(), at.clone());
        let mut entry = Entry { schema: 1, path, run_id, at, reads: None, adopted };
        if key.ends_with(READS_SUFFIX) {
            let r = reads.get_or_insert_with(|| {
                let root = root.ok_or_else(|| "no package root".to_string())?;
                if let Some(why) = elsewhere {
                    return Err(format!("{why}, so its cargo may have built outside the dir prova reads"));
                }
                let m = crate::cargo_deps::metadata(root)?;
                let e = crate::cargo_deps::expand(root, &m, run_began)?;
                let digest = reads_digest(&e.paths, &e.env, root, &env);
                Ok(Reads { paths: e.paths, env: e.env, digest })
            });
            match r {
                Ok(r) => entry.reads = Some(r.clone()),
                Err(_) => continue,
            }
        }
        record(store, key, &entry)?;
        n += 1;
    }
    if let Some(Err(why)) = &reads {
        crate::errln!(
            "prova: --reuse: {}: {why}: its passes are not filed, so they execute next time",
            crate::cargo_deps::DEP_INFO
        );
    }
    if n > 0 {
        prune(store, MAX_AGE, now);
    }
    Ok(n)
}

/// Drop entries (and stray temp files) older than `max_age` as of `now` (the caller's clock, never
/// the store's). Best-effort: a prune that fails costs disk, never a verdict.
pub fn prune(store: &dyn StateStore, max_age: Duration, now: SystemTime) {
    store.prune(Kind::Reuse, max_age, now);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state_store::FileStore;
    use std::path::PathBuf;

    fn store_in(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prova-reuse-ut-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// The file store whose reuse directory is `dir`.
    fn files(dir: &Path) -> FileStore {
        FileStore::new(dir.join("var"), dir)
    }

    fn entry(path: &str, run: &str) -> Entry {
        Entry {
            schema: 1,
            path: path.into(),
            run_id: run.into(),
            at: "2026-10-29T00:00:00Z".into(),
            reads: None,
            adopted: 0,
        }
    }

    /// The key of a leaf whose host parts and packages are fixed: these rows move the leaf's own parts.
    fn leaf_key(path: &str, rel: &str, definition: &str, inputs: &str, tools: &str) -> String {
        let host = key::HostFacts::default();
        let k = key::Key {
            version: KEY_VERSION,
            leaf: path,
            file: rel,
            definition,
            inputs,
            tools,
            env: "no-env",
            host: &host,
            packages: "no-packages",
            prova: env!("CARGO_PKG_VERSION"),
        };
        k.digest()
    }

    /// Every part of the key is part of the question: change any one and no stored pass matches.
    #[test]
    fn every_part_of_the_key_changes_it() {
        let base = leaf_key("f › a", "proofs/f.prova.lua", "fd", "id", "td");
        assert_eq!(base, leaf_key("f › a", "proofs/f.prova.lua", "fd", "id", "td"), "deterministic");
        for other in [
            leaf_key("f › b", "proofs/f.prova.lua", "fd", "id", "td"),
            leaf_key("f › a", "proofs/g.prova.lua", "fd", "id", "td"),
            leaf_key("f › a", "proofs/f.prova.lua", "fd2", "id", "td"),
            leaf_key("f › a", "proofs/f.prova.lua", "fd", "id2", "td"),
            leaf_key("f › a", "proofs/f.prova.lua", "fd", "id", "td2"),
        ] {
            assert_ne!(base, other);
        }
    }

    /// A tool's answer is part of the question: another compiler's version is another key, the
    /// same answer is the same key, and a tool that gives none keys nothing (its leaf executes).
    #[test]
    fn a_tools_answer_keys_the_leaf_and_a_missing_one_refuses() {
        let tools = vec!["rustc -vV".to_string()];
        let answer = |out: &str| BTreeMap::from([("rustc -vV".to_string(), Ok(out.to_string()))]);
        let one = tools_digest(&tools, &answer("rustc 1.100.0-nightly (34baba539 2026-08-16)")).unwrap();
        let same = tools_digest(&tools, &answer("rustc 1.100.0-nightly (34baba539 2026-08-16)")).unwrap();
        let other = tools_digest(&tools, &answer("rustc 1.100.0-nightly (67854e511 2026-08-15)")).unwrap();
        assert_eq!(one, same, "the same toolchain is the same question");
        assert_ne!(one, other, "another nightly is another question");
        assert_eq!(tools_digest(&[], &BTreeMap::new()).unwrap(), "no-tools", "no tools keys as before");
        let failed = BTreeMap::from([("rustc -vV".to_string(), Err("tool \"rustc -vV\" exited 1".to_string()))]);
        assert_eq!(tools_digest(&tools, &failed).unwrap_err(), "tool \"rustc -vV\" exited 1");
        assert!(tools_digest(&tools, &BTreeMap::new()).is_err(), "an unasked tool is no answer");
    }

    /// A tool is run bounded, without a shell: its stdout answers, a non-zero exit or a missing
    /// program is a named refusal, and one that outlives its bound is killed and said so.
    #[cfg(unix)]
    #[test]
    fn a_tool_is_asked_bounded_and_its_failures_are_named() {
        let root = std::env::temp_dir();
        assert_eq!(ask_tool("echo v1", &root, TOOL_WITHIN).unwrap(), "v1\n");
        assert!(ask_tool("false", &root, TOOL_WITHIN).unwrap_err().contains("exited"));
        assert!(ask_tool("no-such-prova-tool-xyz", &root, TOOL_WITHIN).unwrap_err().contains("did not start"));
        let slow = ask_tool("sleep 5", &root, Duration::from_millis(200)).unwrap_err();
        assert!(slow.contains("did not answer within"), "{slow}");
    }

    /// Two checkouts of the same bytes at different places compute the same key — the property
    /// that lets a gate on a moved `main` carry a pass from the checkout that earned it.
    #[test]
    fn the_same_bytes_at_two_locations_share_a_key() {
        let mk = |tag: &str| {
            let d = store_in(tag);
            std::fs::create_dir_all(d.join("src")).unwrap();
            std::fs::write(d.join("src/a.txt"), "alpha").unwrap();
            std::fs::write(d.join("f.prova.lua"), "prova.test(...)").unwrap();
            d
        };
        let (one, two) = (mk("loc1"), mk("loc2"));
        let key = |d: &Path| {
            leaf_key(
                "f › a",
                "f.prova.lua",
                &file_digest(&d.join("f.prova.lua")),
                &inputs_digest(&["src/a.txt".to_string()], d),
                "no-tools",
            )
        };
        assert_eq!(key(&one), key(&two));
        std::fs::write(two.join("src/a.txt"), "beta").unwrap();
        assert_ne!(key(&one), key(&two), "an input edit is a different question");
        std::fs::write(two.join("src/a.txt"), "alpha").unwrap();
        std::fs::write(two.join("f.prova.lua"), "prova.test(... edited)").unwrap();
        assert_ne!(key(&one), key(&two), "so is an edit to the declaring file");
        let _ = std::fs::remove_dir_all(&one);
        let _ = std::fs::remove_dir_all(&two);
    }

    /// A declared input reached through a link is read through it, whether the pattern is relative or
    /// absolute and whether the link stands for a file, a directory or a directory further down; a
    /// link that leads nowhere, or back to where it is, stands for where it points.
    #[cfg(unix)]
    #[test]
    fn an_input_behind_a_link_is_an_input() {
        use std::os::unix::fs::symlink;
        let d = store_in("links");
        for dir in ["proto/sub", "kit"] {
            std::fs::create_dir_all(d.join(dir)).unwrap();
        }
        let write = |rel: &str, text: &str| std::fs::write(d.join(rel), text).unwrap();
        write("proto/sub/a.proto", "one");
        write("proto/b.proto", "one");
        symlink("../proto", d.join("kit/dir")).unwrap();
        symlink("../proto/b.proto", d.join("kit/file.proto")).unwrap();
        symlink("..", d.join("kit/back")).unwrap();
        symlink("gone-1", d.join("kit/nowhere")).unwrap();
        let absolute = d.join("kit").to_string_lossy().into_owned();
        let patterns = ["kit/**".to_string(), "kit".to_string(), "kit/dir/sub".to_string(), absolute];
        let now = || patterns.clone().map(|p| inputs_digest(&[p], &d));
        let first = now();
        assert_eq!(now(), first, "the same bytes are the same answer");
        write("proto/sub/a.proto", "two");
        let behind = now();
        for (i, pattern) in patterns.iter().enumerate() {
            assert_ne!(behind[i], first[i], "{pattern}: a file changed behind a linked directory");
        }
        write("proto/b.proto", "two");
        assert_ne!(now()[0], behind[0], "and behind a linked file");
        let before = now();
        std::fs::remove_file(d.join("kit/nowhere")).unwrap();
        symlink("gone-2", d.join("kit/nowhere")).unwrap();
        for i in [0, 1, 3] {
            assert_ne!(now()[i], before[i], "{}: a link that leads nowhere points elsewhere", patterns[i]);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A filed pass is found under its key for its own path, and nowhere else.
    #[test]
    fn a_recorded_pass_is_found_only_under_its_key_and_path() {
        let store = store_in("roundtrip");
        assert!(lookup(&files(&store), "k1", "f › a").is_none(), "an empty store lends nothing");
        record(&files(&store), "k1", &entry("f › a", "run-1")).unwrap();
        assert_eq!(lookup(&files(&store), "k1", "f › a").unwrap().run_id, "run-1");
        assert!(lookup(&files(&store), "k2", "f › a").is_none(), "another key is another question");
        assert!(lookup(&files(&store), "k1", "f › b").is_none(), "a key names one leaf");
        record(&files(&store), "k1", &entry("f › a", "run-2")).unwrap();
        assert_eq!(lookup(&files(&store), "k1", "f › a").unwrap().run_id, "run-2", "the fresher witness");
        std::fs::write(files(&store).path_of(Kind::Reuse, "k3"), "{\"schema\":1,\"pa").unwrap();
        assert!(lookup(&files(&store), "k3", "f › a").is_none(), "a torn entry is no pass");
        let _ = std::fs::remove_dir_all(&store);
    }

    /// Only an executed PASS is filed — the failure beside it is not — and the selection then
    /// carries exactly the filed one, leaving a path already carried by `--resume` to that kind.
    #[test]
    fn a_pass_is_filed_a_failure_is_not_and_only_filed_passes_are_carried() {
        let store = store_in("select");
        let keys: BTreeMap<String, String> = [("f › ok", "k-ok"), ("f › red", "k-red"), ("f › res", "k-res")]
            .into_iter()
            .map(|(p, k)| (p.to_string(), k.to_string()))
            .collect();
        let passed: BTreeMap<String, u64> = [("f › ok".to_string(), 3), ("f › res".to_string(), 0)].into();
        // One moment for both: when the run began and when its passes are filed are the same instant here.
        let at = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_797_000_000);
        assert_eq!(file_passes(&files(&store), None, &keys, &passed, "run-1", (at, None), at).unwrap(), 2);
        assert!(lookup(&files(&store), "k-red", "f › red").is_none(), "a failure is never reusable");

        let resumed: BTreeSet<String> = ["f › res".to_string()].into();
        let got = carried(&files(&store), &store, &keys, &resumed);
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got["f › ok"], "run-1", "carried, naming the run that executed it");

        let mut moved = keys.clone();
        moved.insert("f › ok".into(), "k-ok-after-an-input-edit".into());
        let after = carried(&files(&store), &store, &moved, &BTreeSet::new());
        assert!(!after.contains_key("f › ok"), "a new key carries nothing");
        let _ = std::fs::remove_dir_all(&store);
    }

    /// A `+reads` key carries only on the reads its run stored, re-digested now: none stored, or a
    /// stored file edited since, executes (L m/60180 must 2: never the build dir's reads at lookup).
    #[test]
    fn a_reads_key_carries_only_while_its_stored_reads_hold() {
        let store = store_in("reads");
        let root = store.join("tree");
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/x.rs"), "fn a() {}\n").unwrap();
        let none = |_: &str| None;
        let paths = vec!["tests/x.rs".to_string()];
        let key = format!("k{READS_SUFFIX}");
        let keys: BTreeMap<String, String> = [("f › t".to_string(), key.clone())].into();

        record(&files(&store), &key, &entry("f › t", "run-0")).unwrap();
        assert!(carried(&files(&store), &root, &keys, &BTreeSet::new()).is_empty(), "no stored reads: never carried");

        let digest = reads_digest(&paths, &[], &root, &none);
        let mut e = entry("f › t", "run-1");
        e.reads = Some(Reads { paths: paths.clone(), env: vec![], digest });
        record(&files(&store), &key, &e).unwrap();
        assert_eq!(carried(&files(&store), &root, &keys, &BTreeSet::new())["f › t"], "run-1", "unchanged: carried");

        std::fs::write(root.join("tests/x.rs"), "fn a() { panic!() }\n").unwrap();
        assert!(carried(&files(&store), &root, &keys, &BTreeSet::new()).is_empty(), "a stored read edited: executes");
        let _ = std::fs::remove_dir_all(&store);
    }

    /// Pruning drops what is older than the bound and keeps the rest.
    #[test]
    fn prune_drops_only_old_entries() {
        let store = store_in("prune");
        record(&files(&store), "fresh", &entry("f › a", "run-1")).unwrap();
        let now = SystemTime::now();
        prune(&files(&store), MAX_AGE, now);
        assert!(lookup(&files(&store), "fresh", "f › a").is_some(), "a fresh entry survives");
        prune(&files(&store), Duration::ZERO, now + Duration::from_secs(60));
        assert!(lookup(&files(&store), "fresh", "f › a").is_none(), "an expired one goes");
        let _ = std::fs::remove_dir_all(&store);
    }
}
