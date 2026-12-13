//! Scopes & fixtures: the Scope vocabulary, fixture definitions/handles, per-scope
//! state and the teardown machinery.

use super::*;

// ---------------------------------------------------------------------------------------------
// Scopes & fixtures
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ScopeKind {
    Test,
    Flow,
    File,
    Suite,
    /// The whole run — one instance across every suite and worker
    /// (docs/plans/shared-deputies.md). Values are DATA (JSON-serializable), not shared Lua
    /// tables: each state deserializes its own copy, so a conduct's artifact path travels and a
    /// mutable counter does not.
    Run,
}

impl ScopeKind {
    pub(super) fn rank(self) -> u8 {
        match self {
            ScopeKind::Test => 0,
            ScopeKind::Flow => 1,
            ScopeKind::File => 2,
            ScopeKind::Suite => 3,
            ScopeKind::Run => 4,
        }
    }
    pub(super) fn label(self) -> &'static str {
        match self {
            ScopeKind::Test => "test",
            ScopeKind::Flow => "flow",
            ScopeKind::File => "file",
            ScopeKind::Suite => "suite",
            ScopeKind::Run => "run",
        }
    }
}

/// A typed fixture-scope value — the members of the `Scope` global (`Scope.Test`/`Scope.Flow`/
/// `Scope.File`/`Scope.Suite`). This is the only way to name a scope; discoverable and typo-safe.
#[derive(Clone, Copy)]
pub(super) struct ScopeRef {
    pub(super) kind: ScopeKind,
}

impl UserData for ScopeRef {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("scope", |_, this| Ok(this.kind.label()));
    }
}

/// Build the `Scope` global — the typed scope constants.
pub(super) fn make_scope_global(lua: &Lua) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("Test", ScopeRef { kind: ScopeKind::Test })?;
    t.set("Flow", ScopeRef { kind: ScopeKind::Flow })?;
    t.set("File", ScopeRef { kind: ScopeKind::File })?;
    t.set("Suite", ScopeRef { kind: ScopeKind::Suite })?;
    t.set("Run", ScopeRef { kind: ScopeKind::Run })?;
    Ok(t)
}

pub(super) fn parse_scope(v: Value) -> mlua::Result<ScopeKind> {
    match v {
        Value::UserData(ud) => ud.borrow::<ScopeRef>().map(|r| r.kind).map_err(|_| {
            mlua::Error::RuntimeError(
                "fixture scope must be a Scope value: Scope.Test / Scope.Flow / Scope.File / Scope.Suite / Scope.Run"
                    .into(),
            )
        }),
        _ => Err(mlua::Error::RuntimeError(
            "fixture scope must be a Scope value: Scope.Test / Scope.Flow / Scope.File / Scope.Suite / Scope.Run"
                .into(),
        )),
    }
}

#[derive(Clone)]
pub(super) struct FixtureDef {
    pub(super) name: String,
    pub(super) scope: ScopeKind,
    pub(super) factory: Function,
    /// True when this fixture was declared via `prova.topology` (rather than `prova.fixture`). A
    /// topology's factory context is "topology-capable": it exposes an ambient managed network on
    /// `ctx.network`. Ordinary fixtures leave it `false`, so `ctx.network` is nil for them.
    pub(super) is_topology: bool,
    /// What this fixture's conduct DEPENDS on, when the author declared it
    /// (docs/design/agent-ergonomics.md#dedupe-identical-deputy-conducts). Two `Scope.Run`
    /// fixtures with the same identity are the same question, so the run-wide store keys on the
    /// digest instead of the name and the second adopts the first's value. `None` — the default
    /// and every fixture already in the wild — keys by name, exactly as before.
    pub(super) identity: Option<IdentitySpec>,
}

/// An author's assertion that two conducts are the same question: the command they run, and the
/// files whose contents change the answer. Both are required — a command without inputs cannot
/// detect change, and inputs without a command would collapse two different tools over one tree,
/// handing one tool's verdict to the other's readers.
#[derive(Debug, Clone)]
pub(super) struct IdentitySpec {
    pub(super) command: String,
    pub(super) inputs: Vec<String>,
}

/// Opaque handle returned by `prova.fixture`; carries the registry id `ctx:use` resolves.
pub(super) struct FixtureHandle {
    pub(super) id: usize,
}
impl UserData for FixtureHandle {}

/// Opaque handle returned by `prova.test`/`flow`/`group` (and the builder variants); carries the
/// unit's arena index so `depends_on = { handle }` can resolve the edge. Treat as opaque.
#[derive(Clone, Copy)]
pub(super) struct UnitHandle {
    pub(super) ix: NodeIx,
}
impl UserData for UnitHandle {}

/// A typed resource reference from `prova.port`/`writes`/`reads`. Preferred over magic-format
/// strings (`"port:8080"`) — a constructor validates and can't be typo'd into a wrong-but-valid
/// token. A bare string in a `resources` list is accepted too and is exclusive by default.
#[derive(Clone)]
pub(super) struct ResourceRef {
    pub(super) token: String,
    pub(super) shared: bool,
    pub(super) machine: bool,
}
impl UserData for ResourceRef {}

/// Live state for one scope instance: cached fixture values, LIFO teardowns, temp dirs.
#[derive(Default)]
pub(super) struct ScopeState {
    pub(super) cache: HashMap<usize, Value>,
    /// Fixtures whose factory FAILED in this scope instance, with the recorded error
    /// (docs/design/lifecycle.md#fixture-failure-memoization). The factory runs at most once per
    /// scope instance whatever the outcome: later consumers replay this error as a named
    /// memoized verdict instead of re-paying the provision — nothing changes between attempts
    /// within one instance except the clock.
    pub(super) poisoned: HashMap<usize, (String, Option<crate::ledger::Infra>)>,
    pub(super) teardowns: Vec<Function>,
    /// `ctx:on_failure(fn)` handlers registered in this scope instance: each test that fails inside the scope calls
    /// them, with its own context, before its teardown ([`super::run::on_failure`]). Kept, not taken: a file's or a
    /// suite's handlers answer every failing test in it.
    pub(super) on_failure: Vec<Function>,
    pub(super) tempdirs: Vec<PathBuf>,
    /// This scope instance's temporary directories, one per key
    /// (docs/design/agent-ergonomics.md#context-tempdir-not-idempotent). `ctx:tempdir()` is the
    /// unnamed one; `ctx:tempdir("plugin")` is a second, `ctx:tempdir("consumer")` a third. Same
    /// key, same directory, forever — which is the property the defect violated.
    ///
    /// `ctx:tempdir()` reads as an accessor: it addresses the scope, the way `ctx:use`,
    /// `ctx:defer` and `ctx:log` do. It used to be a FACTORY, handing back a fresh empty directory
    /// per call, so `fs.write(t:tempdir() .. "/cookies.txt", …)` then `fs.read(t:tempdir() ..
    /// "/cookies.txt")` wrote one directory and read another. Nothing errored — a missing path in
    /// a fresh directory just yields nothing — and the proof failed much later on whatever
    /// consumed the result (a curl cookie jar, so a login flow looked like the identity provider
    /// was rejecting it).
    ///
    /// The key is what carries the "I need several" case that made the old factory useful, and it
    /// carries it WITHOUT giving up idempotence: there is no spelling of `tempdir` that answers
    /// differently to two identical calls. Callers previously hand-rolled the difference with a
    /// counter and a subdirectory — fifteen copies of the same six lines, which is the shape of a
    /// missing primitive.
    pub(super) tempdirs_by_key: HashMap<String, String>,
    /// The topology's ambient managed network (a `docker.network` handle), created lazily on the
    /// first `ctx.network` access inside a topology factory and cached here on the topology's own
    /// scope instance so repeated reads return the same handle. Its teardown is registered on this
    /// same scope right after creation, so LIFO order reaps it *after* the containers joined to it.
    pub(super) network: Option<Value>,
}

/// Shared across the whole suite run: the fixture registry, the one suite-scope instance, and a lazy
/// **per-file** scope instance (a suite may load several files into one state, and each gets its own
/// `Scope.File`). A single file just has one entry (index 0).
pub(super) struct RunState {
    pub(super) defs: Vec<FixtureDef>,
    pub(super) suite: Rc<RefCell<ScopeState>>,
    pub(super) files: RefCell<HashMap<usize, Rc<RefCell<ScopeState>>>>,
    /// Source path per file index (from the collector), so a test's snapshot assertion can place its
    /// `.snap` beside the file it ran from. Empty for the topology (`up`/`watch`) paths.
    pub(super) file_paths: Vec<PathBuf>,
    /// When set, `matches_snapshot` writes/overwrites snapshots instead of comparing (`--update-snapshots`).
    pub(super) update_snapshots: bool,
    /// Shared registry of referenced `.snap` files, for unreferenced-snapshot reconciliation.
    pub(super) snapshot_registry: Option<SnapshotRegistry>,
    /// The falsification pass is active: apply each leaf's declared mutation before its body and
    /// invert the verdict.
    pub(super) falsify: bool,
    /// The falsifier is a planted defect (`--patch`): every leaf inverts, and no Lua falsifier runs.
    pub(super) planted: bool,
    /// The run-scoped `--timeout` cap, applied to every unit in place of its own.
    pub(super) timeout_cap: Option<std::time::Duration>,
    /// The run-wide conduct store (docs/plans/shared-deputies.md): one slot per `Scope.Run`
    /// fixture NAME, shared across every suite and worker via the `RunConfig` registry pattern.
    /// Cloned from the config at state construction, exactly as `snapshot_registry` is.
    pub(super) conducts: crate::engine::ConductRegistry,
    /// The package root, for resolving a declared identity's relative input globs.
    pub(super) project_dir: Option<PathBuf>,
    /// This run's identity, when it has one: names the run's attachment directory ([`super::attach`]).
    pub(super) run_id: Option<String>,
    /// Where every run's attachments live ([`super::attach::root`]).
    pub(super) attachments: PathBuf,
    /// The run-wide topology pool, when this run has one
    /// (docs/design/topologies.md#run-wide-topology-is-provisioned-once): a declaring file's
    /// `t:use` of a run-wide name binds the pool's single instance instead of running the factory.
    /// Cloned from the config exactly as `conducts` is.
    pub(super) interned: Option<crate::engine::InternedTopologies>,
    /// The run's progress channel, so a fixture that WAITS can say so
    /// (docs/design/agent-ergonomics.md#narrate-lock-waits) — a `Scope.Run` reader queued behind
    /// another worker's conduct is the one wait that lands inside the reader's own duration.
    pub(super) progress: std::sync::Arc<dyn crate::progress::Progress>,
}

impl RunState {
    /// The directory a test's `.snap` files live in: `<source-file-dir>/snapshots`, or `None` if the
    /// file index has no recorded path (e.g. an ad-hoc topology run).
    /// The source path for a file index as a display string, or `None` when the index has no
    /// recorded path (an `eval`/topology run) — feeds the reported per-leaf source location.
    pub(super) fn file_path_str(&self, file: usize) -> Option<String> {
        self.file_paths.get(file).filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_string_lossy().into_owned())
    }

    pub(super) fn snapshot_dir(&self, file: usize) -> Option<PathBuf> {
        let p = self.file_paths.get(file)?;
        if p.as_os_str().is_empty() {
            return None;
        }
        Some(p.parent().unwrap_or(Path::new(".")).join("snapshots"))
    }

    /// The `Scope.File` instance for file `idx`, created on first use.
    pub(super) fn file_scope(&self, idx: usize) -> Rc<RefCell<ScopeState>> {
        self.files.borrow_mut().entry(idx).or_insert_with(|| Rc::new(RefCell::new(ScopeState::default()))).clone()
    }
}

/// Async so a `ctx:defer` callback can `await` (e.g. `proc:stop()` to kill a spawned process, or any
/// async resource cleanup). Sync callbacks just complete immediately under `call_async`.
///
/// Returns whatever raised, so the caller can report it. **Teardown errors used to be discarded**
/// (`let _ = …`), which mattered far more than "a TODO": `ctx:manage` teardown is what stops
/// containers, so a cleanup that raised was a *leaked container the run reported as green*. The
/// failure could not be seen, only noticed later as a stray container.
///
/// Every teardown still runs even if an earlier one raises. One bad `defer` must not strand the
/// cleanups registered around it, or a single mistake leaks every resource behind it.
#[must_use = "teardown errors must be reported, not dropped — that was the bug this returns to fix"]
pub(super) async fn teardown_scope(scope: &Rc<RefCell<ScopeState>>) -> Vec<String> {
    let (teardowns, tempdirs) = {
        let mut s = scope.borrow_mut();
        (std::mem::take(&mut s.teardowns), std::mem::take(&mut s.tempdirs))
    };
    let mut errors = Vec::new();
    // LIFO: last registered runs first, so a fixture's cleanup runs before its dependencies'.
    for f in teardowns.into_iter().rev() {
        if let Err(e) = f.call_async::<()>(()).await {
            errors.push(e.to_string());
        }
    }
    for dir in tempdirs.into_iter().rev() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    errors
}

/// A scope's teardown failures, as their own reported leaf.
///
/// **Why separate leaves rather than blaming a test** (resolving `docs/design/api.md` §Open
/// questions #2). A `Scope.File` fixture tears down after *every* test in the file, so no single
/// test owns the failure — attributing it to one would blame whichever test happened to sort last.
/// And a teardown failure is not the test's fault: it happened *after* the body passed, so turning
/// that test red would report a defect in the wrong place. It is its own event, so it gets its own
/// node: `<scope> ⟶ teardown`, counted in `failed` like any other. That needs no new reporting
/// concept — `Event::NodeFinished` already carries a path, an outcome, and a message.
/// Tear every scope down and report failures to **stderr**, for the paths with no reporter: `eval`,
/// `up`, `watch`, `down`, and partial-provision cleanup.
///
/// They must go somewhere. These are exactly the paths that stop containers, so a swallowed teardown
/// error is a resource still running after prova said it was done — the operator's machine quietly
/// accumulating what a green run promised it had reaped.
pub(super) async fn teardown_all_and_warn(state: &RunState) {
    let mut late = teardown_file_scopes(state).await;
    late.extend(teardown_results("suite", teardown_scope(&state.suite).await, None, None));
    for r in &late {
        eprintln!("prova: {} failed: {}", r.path, r.message.as_deref().unwrap_or("(no message)"));
    }
    if !late.is_empty() {
        eprintln!("prova: {} teardown failure(s) — resources may still be running; check `docker ps`", late.len());
    }
}

pub(super) fn teardown_results(
    label: &str,
    errors: Vec<String>,
    file: Option<&str>,
    line: Option<u32>,
) -> Vec<NodeResult> {
    errors
        .into_iter()
        .map(|message| NodeResult {
            advice: Vec::new(),
            logs: Vec::new(),
            attachments: Vec::new(),
            path: format!("{label} ⟶ teardown"),
            tags: Vec::new(),
            outcome: Outcome::Failed,
            duration: Duration::ZERO,
            assertions: 0,
            message: Some(message),
            file: file.map(str::to_string),
            line,
            teardown: true,
            promises: None,
            cause: None,
        })
        .collect()
}

pub(crate) fn make_tempdir() -> std::io::Result<PathBuf> {
    make_labeled_tempdir("")
}

/// The same, with a caller's label in the directory name.
///
/// The label is what makes a failed run's scratch tree readable: a proof holding three sandboxes
/// leaves `prova-…-plugin`, `prova-…-consumer` and `prova-…-registry` rather than three
/// indistinguishable hex names, so "which one did it read?" is answered by `ls` instead of by
/// re-deriving the proof. That question is precisely what
/// docs/design/agent-ergonomics.md#context-tempdir-not-idempotent cost an hour to.
///
/// The label is sanitized to `[A-Za-z0-9_]`, with every other run of characters collapsed to a
/// single `-` and the ends trimmed. It arrives from Lua and lands in a filesystem path, so a `/`
/// would silently nest the directory somewhere else — but rejecting only the dangerous characters
/// is not enough. `"../escape hatch"` sanitized character-by-character yields `..-escape-hatch`,
/// which is *safe* (one component, not a traversal) and unreadable: nobody scanning a temp root
/// can tell at a glance that it did not escape. A name whose safety needs explaining is a bad
/// name, so the collapse produces `escape-hatch` and the guarantee is visible.
///
/// Empty after sanitizing is fine — it degrades to the unlabeled name.
pub(crate) fn make_labeled_tempdir(label: &str) -> std::io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut safe = String::new();
    for c in label.chars().take(64) {
        if c.is_ascii_alphanumeric() || c == '_' {
            safe.push(c);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    let safe = safe.trim_matches('-');
    // ONE ROOT PER RUN, named for the process that owns it
    // (docs/design/agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down).
    //
    // Removal used to live only on the teardown path, which is exactly the path a killed or
    // crashed run does not take — 6,683 orphaned scope directories from 1,543 dead pids, measured
    // 2026-09-14. Scattering them across `$TMPDIR` also made them unidentifiable: nothing could
    // tell a live run's scratch from a dead one's without parsing pids out of sibling names.
    // Gathering them under `run-<pid>/` makes the ownership question answerable from the name, so
    // the sweep below is possible at all.
    let mut path = run_root()?;
    let base = format!("{nanos}-{n}");
    path.push(if safe.is_empty() { base } else { format!("{base}-{safe}") });
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

/// This run's scratch root.
///
/// The SWEEP deliberately does not live here. Hanging it off first use looked elegant and was
/// wrong: a run that never makes a scope directory never sweeps, and `prova eval` — the verb an
/// agent runs constantly — is exactly such a run. A leak that is only collected when something
/// happens to need scratch is not a startup sweep. It runs once per process in `scratch::boot`.
fn run_root() -> std::io::Result<PathBuf> {
    static ROOT: std::sync::OnceLock<std::io::Result<PathBuf>> = std::sync::OnceLock::new();
    let made = ROOT.get_or_init(|| crate::scratch::ensure(crate::scratch::owned_root("run")));
    match made {
        Ok(p) => Ok(p.clone()),
        Err(e) => Err(std::io::Error::new(e.kind(), e.to_string())),
    }
}

#[cfg(test)]
mod tempdir_label_tests {
    use super::*;

    fn name_of(label: &str) -> String {
        let p = make_labeled_tempdir(label).unwrap();
        let n = p.file_name().unwrap().to_string_lossy().to_string();
        let _ = std::fs::remove_dir_all(&p);
        n
    }

    /// The label is what makes a failed run's scratch tree readable — three sandboxes under three
    /// hex names leave "which one did it write to?" to be re-derived from the proof.
    #[test]
    fn a_label_reaches_the_directory_name() {
        assert!(name_of("plugin").ends_with("-plugin"), "{}", name_of("plugin"));
        assert!(name_of("consumer").ends_with("-consumer"));
    }

    /// A label arrives from Lua and lands in a path. Rejecting only the dangerous characters is not
    /// enough: character-by-character sanitizing turns `../escape hatch` into `..-escape-hatch`,
    /// which is SAFE (one component, not a traversal) and unreadable — nobody scanning a temp root
    /// can tell at a glance that it did not escape. A name whose safety needs explaining is a bad
    /// name, so runs collapse and the ends are trimmed.
    #[test]
    fn a_hostile_label_is_made_readable_not_merely_safe() {
        let n = name_of("../escape hatch");
        assert!(!n.contains(".."), "no traversal-looking text survives: {n}");
        assert!(!n.contains('/'), "and nothing that would nest it elsewhere: {n}");
        assert!(n.ends_with("-escape-hatch"), "it reads as what was meant: {n}");
    }

    /// Degrades to the unlabeled name rather than leaving a trailing separator.
    ///
    /// The `prova-` prefix moved to the PARENT when scope directories were gathered under one
    /// per-run root (agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down): the
    /// leaf is `<nanos>-<n>[-<label>]` inside `<base>/run-<pid>/`. Asserting the leaf starts with
    /// a timestamp is the same property the old prefix check was after — that an unusable label
    /// degrades to the plain name rather than to an empty or dangling one.
    #[test]
    fn a_label_with_nothing_usable_leaves_the_plain_name() {
        let n = name_of("///");
        assert!(!n.ends_with('-'), "no dangling separator: {n}");
        assert!(n.chars().next().is_some_and(|c| c.is_ascii_digit()), "degrades to the bare `<nanos>-<n>` name: {n}");
    }

    /// Long labels are bounded, because a path has a length limit and the interesting part is the
    /// front of the name.
    #[test]
    fn a_long_label_is_bounded() {
        let n = name_of(&"x".repeat(500));
        assert!(n.len() < 200, "bounded: {} chars", n.len());
    }
}
