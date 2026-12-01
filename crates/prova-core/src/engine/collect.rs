//! The collection model: the definition tree (Node), the Collector behind the
//! registration surface, and the option/flag parsers.

use super::*;

// ---------------------------------------------------------------------------------------------
// Collection model
// ---------------------------------------------------------------------------------------------

pub(super) enum NodeKind {
    Group,
    Flow,
    Test,
}

pub(super) struct Node {
    pub(super) name: String,
    pub(super) kind: NodeKind,
    pub(super) params: Params,
    pub(super) opts: UnitOpts,
    pub(super) children: Vec<NodeIx>,
    pub(super) body: Option<Function>,
    /// The declared mutation that must turn `body` red (`falsified_by`). Lives beside the body
    /// rather than in `UnitOpts` because it is a Lua value, and `UnitOpts` stays plain data.
    pub(super) falsifier: Option<Function>,
    /// A `test_each` case, delivered to the body as its second argument and as `t.case`. `None` for
    /// ordinary tests (the body simply ignores the extra nil argument).
    pub(super) case: Option<Value>,
    /// Index of the source file this node was collected from (a suite may load several files into one
    /// state). Set by `Collector::add`; drives per-file `Scope.File`. Always 0 for a single file.
    pub(super) file: usize,
    /// 1-based line of the declaration call (`prova.test(...)`, `flow:step(...)`) in that file,
    /// captured from the Lua stack at registration. `None` when no frame in the current file was
    /// on the stack (a synthetic node, or a declaration made entirely from a helper chunk).
    pub(super) line: Option<u32>,
}

/// One `prova.remind(name, { when = fn }, message)` declaration, as collected. Not a node: a
/// reminder never enters the plan, the selection, or the tally — it is harvested by the
/// attention-account pass ([`evaluate_reminders`]) after the proofs complete.
pub(super) struct ReminderDef {
    pub(super) name: String,
    /// The trigger — plain Lua over the same primitives tests use. Receives the run's account.
    pub(super) when: Function,
    /// The instruction: what to DO when this fires (the discharge is an act, not an assertion).
    pub(super) message: String,
    /// Capability expressions gating evaluation, `requires`-style. Unmet → `Unevaluated`, never
    /// `Quiet` — a tripwire that could not look must not report that it saw nothing.
    pub(super) requires: Vec<String>,
    /// Free-form tags, the same grammar tests use — so a reminder is addressable by name OR tag when
    /// a context chooses which DUE reminders to heed (`--heed <selector>`, a profile's `heed` list).
    pub(super) tags: Vec<String>,
    pub(super) file: usize,
    pub(super) line: Option<u32>,
}

pub(super) struct Collector {
    pub(super) nodes: Vec<Node>,
    pub(super) fixtures: Vec<FixtureDef>,
    /// Reminders declared while loading (`prova.remind`). Collected beside the nodes, reported in a
    /// separate account — see docs/design/reminders.md.
    pub(super) reminders: Vec<ReminderDef>,
    /// Named topologies (`prova.topology`) → their fixture id, so `prova up <name>` can address a
    /// whole environment by name. A topology is a fixture that is *also* addressable by the `up`/
    /// `start` verbs; in test mode it is used exactly like any other fixture (`t:use(handle)`).
    pub(super) topologies: BTreeMap<String, usize>,
    /// The stack of ambient parents for *bare* top-level declarations (`prova.test`/`test_each`/
    /// `group`/`flow`). `prova.describe` pushes its labeling group so bare declarations inside its
    /// body nest under it (dynamic scoping); everything pops back to the file root (index 0).
    pub(super) parent_stack: Vec<NodeIx>,
    /// How many `group`/`flow` builder bodies are currently executing. Non-zero means bare
    /// declarations are a misuse (they would silently register at the file root, outside the unit
    /// being built) — children belong on the builder (`g:test`/`flow:step`), so the bare forms
    /// error instead of registering somewhere the author did not mean.
    pub(super) builder_depth: usize,
    /// The index of the file currently being loaded (a suite loads several files into one collector).
    /// Every node added while this is set records it, so `Scope.File` can reset per file.
    pub(super) current_file: usize,
    /// True when this state loads ONE ungrouped file — a singleton suite. `Scope.Suite` there is
    /// legal but behaves as `Scope.File`, which is almost never what the author meant; fixture
    /// registration warns, naming the fix (docs/plans/shared-deputies.md).
    pub(super) singleton_suite: bool,
    /// Source path per file index (`file_paths[i]` is the file loaded as index `i`), so a snapshot
    /// assertion can colocate its `.snap` beside the test file it ran from. Grown as files load.
    pub(super) file_paths: Vec<PathBuf>,
    /// The parent of each node (`parents[ix]`; the root is its own), so a registration can name the
    /// path it lands under without the plan walk.
    pub(super) parents: Vec<NodeIx>,
    /// Every test full name registered in THIS collection → its declaration site (file index,
    /// line). Lives in the collection being built, so a warm re-run, a re-collection, or the same
    /// file in another collection starts empty and is never refused (`check_unique_test`).
    pub(super) test_names: HashMap<String, (usize, Option<u32>)>,
}

impl Collector {
    pub(super) fn new(root_name: String) -> Self {
        Collector {
            nodes: vec![Node {
                name: root_name,
                kind: NodeKind::Group,
                params: Params::default(),
                opts: UnitOpts::default(),
                children: vec![],
                body: None,
                falsifier: None,
                case: None,
                file: 0,
                line: None,
            }],
            fixtures: vec![],
            reminders: vec![],
            topologies: BTreeMap::new(),
            parent_stack: vec![0],
            builder_depth: 0,
            current_file: 0,
            singleton_suite: false,
            file_paths: Vec::new(),
            parents: vec![0],
            test_names: HashMap::new(),
        }
    }

    /// Record the source path for a file index (idempotent-ish: grows the vec so `file_paths[idx]` is
    /// set). Called as each file loads, before its nodes are collected.
    pub(super) fn set_file_path(&mut self, idx: usize, path: &Path) {
        if self.file_paths.len() <= idx {
            self.file_paths.resize(idx + 1, PathBuf::new());
        }
        self.file_paths[idx] = path.to_path_buf();
    }

    pub(super) fn add(&mut self, parent: NodeIx, mut node: Node) -> NodeIx {
        node.file = self.current_file; // stamp every node with the file being loaded
        let ix = self.nodes.len();
        self.nodes.push(node);
        self.parents.push(parent);
        self.nodes[parent].children.push(ix);
        ix
    }

    /// The path segments of `ix` as the plan spells them (`collect_leaves`): every named group and
    /// every flow from the collection root down, the root itself and unnamed groups excluded.
    pub(super) fn path_segments(&self, mut ix: NodeIx) -> Vec<String> {
        let mut segs = Vec::new();
        while ix != 0 {
            let node = &self.nodes[ix];
            let named = match node.kind {
                NodeKind::Group => !node.name.is_empty(),
                NodeKind::Flow | NodeKind::Test => true,
            };
            if named {
                segs.push(format!("{}{}", node.name, node.params.suffix()));
            }
            ix = self.parents.get(ix).copied().unwrap_or(0);
        }
        segs.reverse();
        segs
    }

    /// Claim a test's full name in this collection, or refuse a second claim
    /// (ergon:E/prova-duplicate-test-name).
    ///
    /// The full name is the leaf path every surface keys on — `--node`, `-k`, reuse, the flake
    /// ledger, junit: the parent's path (named groups/describes/flows) joined with ` › `, plus the
    /// test's own title, file-qualified the way prova prints it (`stem › describe › test`). Two
    /// tests sharing one are not two proofs but one ambiguous address: selecting it runs both, a
    /// reuse or a flake record for one is read for the other. So the second is refused at
    /// registration, by name, naming both sites. The same title under different parents is a
    /// different full name, and fine.
    pub(super) fn check_unique_test(&mut self, parent: NodeIx, name: &str, line: Option<u32>) -> mlua::Result<()> {
        let parent_segs = self.path_segments(parent);
        let mut segs = parent_segs.clone();
        segs.push(name.to_string());
        let key = segs.join(" › ");
        let file = self.current_file;
        if let Some(&(first_file, first_line)) = self.test_names.get(&key) {
            let stem_path = self.file_paths.get(file).map(PathBuf::as_path);
            let full = qualify_leaf_path(&key, stem_path);
            let under = if parent_segs.is_empty() {
                stem_path
                    .and_then(Path::file_stem)
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| self.nodes[0].name.clone())
            } else {
                qualify_leaf_path(&parent_segs.join(" › "), stem_path)
            };
            return Err(mlua::Error::RuntimeError(format!(
                "test {full:?} is already registered under {under:?} (first at {}; again at {}): give it a \
                 distinct title — a full name is the one address `--node`, reuse and the flake ledger \
                 read, so two tests cannot share it (test_each names each case from its template's \
                 `{{key}}` placeholders: name one whose value differs per case)",
                self.site(first_file, first_line),
                self.site(file, line),
            )));
        }
        self.test_names.insert(key, (file, line));
        Ok(())
    }

    /// A declaration site for a message: `path:line` where both are known.
    fn site(&self, file: usize, line: Option<u32>) -> String {
        let path = self.file_paths.get(file).filter(|p| !p.as_os_str().is_empty()).map(|p| p.display().to_string());
        match (path, line) {
            (Some(p), Some(l)) => format!("{p}:{l}"),
            (Some(p), None) => p,
            (None, Some(l)) => format!("line {l}"),
            (None, None) => "an unknown site".to_string(),
        }
    }

    /// The current ambient parent for a bare top-level declaration.
    pub(super) fn current_parent(&self) -> NodeIx {
        *self.parent_stack.last().unwrap_or(&0)
    }
}

/// Reject a bare declaration (`prova.test`/`test_each`/`group`/`flow`/`describe`) made while a
/// `group`/`flow` builder body is executing. The bare form would register at the ambient parent —
/// the file root — not inside the unit being built, so the flow would run zero of "its" steps and
/// the tests would lose the parent's ordering/opts. Silently-wrong structure; error instead.
pub(super) fn reject_bare_in_builder(col: &SharedCollector, what: &str) -> mlua::Result<()> {
    if col.borrow().builder_depth > 0 {
        return Err(mlua::Error::RuntimeError(format!(
            "bare `prova.{what}` inside a group/flow body — declare children on the builder \
             argument instead (`function(g) g:test(...) end` / `function(flow) \
             flow:step(name, fn) end`); the bare form registers at the file root, outside \
             the unit being built"
        )));
    }
    Ok(())
}

pub(super) type SharedCollector = Rc<RefCell<Collector>>;

pub(super) fn split_opts_body(
    a: Value,
    b: Value,
    kind: &str,
    unit: &str,
) -> mlua::Result<(UnitOpts, Function, Option<Function>)> {
    match (a, b) {
        (Value::Function(f), Value::Nil) => Ok((UnitOpts::default(), f, None)),
        (Value::Table(t), Value::Function(f)) => {
            reject_unknown_opts(&t, &UNIT_OPTS, &format!("prova.{kind}(\"{unit}\")"))?;
            let falsifier = parse_falsified_by(&t.get::<Value>("falsified_by")?)?;
            Ok((parse_opts(&t)?, f, falsifier))
        }
        _ => Err(mlua::Error::RuntimeError("expected (name, fn) or (name, opts, fn)".into())),
    }
}

/// Every option a unit's `opts` table may carry — closed by construction, and generated: the union
/// of the stub classes `prova.TestOpts`, `prova.FlowOpts` and `prova.GroupOpts` (build.rs), so the
/// options an editor completes are exactly the options this gate accepts. Which KIND may carry
/// which (`promises` on a group, `falsified_by` on a flow) is refused later, with its own teaching.
/// `resources` is the deprecated spelling of `locks`: accepted (it warns in `parse_opts`) but
/// deliberately not advertised, so the message never teaches a spelling on its way out.
pub(super) static UNIT_OPTS: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
    let mut all: Vec<&'static str> =
        [crate::stub_opts::TEST_OPTS, crate::stub_opts::FLOW_OPTS, crate::stub_opts::GROUP_OPTS].concat();
    all.sort_unstable();
    all.dedup();
    all
});

/// Spellings prova USED to accept, and where the behavior went. A removed key's own name is the
/// least useful thing to say about it: the author asked for a behavior, and needs its successor.
const REMOVED_OPTS: &[crate::opts::Teaching] = &[(
    "spec",
    "was removed in prova 0.18 (gone, not bridged) — an OPEN proof is flagged \
     `promises = \"why it is open\"`, and the obligation it discharges is addressed by \
     `covers = \"docs/design/x.md#claim-id\"`",
)];

/// Refuse an option prova cannot honor
/// (docs/design/agent-ergonomics.md#unknown-test-opts-silently-ignored).
///
/// The unit surface's binding of the shared gate (`crate::opts`): `resources` is honored but not
/// advertised (it is the deprecated spelling of `locks`, and the message should not teach a name
/// on its way out), and the removed-spelling teachings ride along. The removed-spelling case is
/// the silent drop with a receipt — when `spec = { … }` stopped being read, every suite still
/// carrying it had its TOLERATED open specs quietly become hard failures.
pub(super) fn reject_unknown_opts(t: &mlua::Table, accepted: &[&str], site: &str) -> mlua::Result<()> {
    crate::opts::Closed {
        accepted,
        hidden: &["resources"],
        teachings: REMOVED_OPTS,
        example: Some("tags = { \"slow\" }"),
    }
    .check(t, site)
}

/// The `falsified_by` opt: a **function** that mutates the system so the body must go red.
///
/// A proof that has only ever been green is not evidence — it might be checking the contract, or
/// it might be checking nothing, and the two are indistinguishable in a report. Declaring the
/// mutation makes the negative case a checkable artifact instead of something a careful author
/// once did by hand and nobody repeated.
///
/// Rejected loudly when misdeclared: a falsifier that is quietly ignored is worse than none,
/// because the suite then claims a rigor it does not have.
pub(super) fn parse_falsified_by(v: &Value) -> mlua::Result<Option<Function>> {
    match v {
        Value::Nil => Ok(None),
        Value::Function(f) => Ok(Some(f.clone())),
        _ => Err(mlua::Error::RuntimeError(
            "falsified_by takes a function that breaks the system so the body fails — \
             `falsified_by = function(t) … end`; remove the entry if there is nothing to break"
                .into(),
        )),
    }
}

/// `falsified_by` is test-level, like `spec` and `proves`. A group or flow cannot carry one: the
/// mutation has to be paired with the assertion it must break, and a container has no assertions
/// of its own to invalidate.
pub(super) fn reject_falsifier(falsifier: Option<Function>, what: &str) -> mlua::Result<()> {
    if falsifier.is_some() {
        return Err(mlua::Error::RuntimeError(format!(
            "falsified_by is test-level — a {what} has no assertion of its own for a mutation to \
             break; move it onto the test whose body must go red"
        )));
    }
    Ok(())
}

pub(super) fn parse_opts(t: &mlua::Table) -> mlua::Result<UnitOpts> {
    // Refused, never dropped. This is the option whose whole job is to BOUND a unit, so a
    // best-effort parse of `timeout = "30 seconds"` produced the unbounded run it was written to
    // prevent — silently, and only visible when something hung
    // (agent-ergonomics.md#unparseable-durations-are-dropped-not-refused).
    let timeout = match t.get::<Option<String>>("timeout")? {
        Some(s) => {
            Some(crate::model::require_duration("prova.test", "timeout", &s).map_err(mlua::Error::RuntimeError)?)
        }
        None => None,
    };
    // Same refusal discipline as `timeout` above, and for the same reason: this is the other
    // option whose only job is to bound a unit.
    let idle_timeout = match t.get::<Option<String>>("idle_timeout")? {
        Some(s) => {
            Some(crate::model::require_duration("prova.test", "idle_timeout", &s).map_err(mlua::Error::RuntimeError)?)
        }
        None => None,
    };
    let tags = t.get::<Option<Vec<String>>>("tags")?.unwrap_or_default();
    let depends_on = match t.get::<Option<Vec<Value>>>("depends_on")? {
        None => Vec::new(),
        Some(vals) => vals
            .into_iter()
            .map(|v| match v {
                Value::UserData(ud) => ud.borrow::<UnitHandle>().map(|h| h.ix).map_err(|_| {
                    mlua::Error::RuntimeError(
                        "depends_on entries must be unit handles from prova.test/flow/group".into(),
                    )
                }),
                _ => Err(mlua::Error::RuntimeError(
                    "depends_on entries must be unit handles from prova.test/flow/group".into(),
                )),
            })
            .collect::<mlua::Result<Vec<_>>>()?,
    };
    let lock_vals = match (t.get::<Option<Vec<Value>>>("locks")?, t.get::<Option<Vec<Value>>>("resources")?) {
        (Some(_), Some(_)) => {
            return Err(mlua::Error::RuntimeError(
                "a unit carries `locks` or the deprecated `resources`, not both — they are one \
                 option; keep `locks`"
                    .into(),
            ))
        }
        (Some(vals), None) => Some(vals),
        (None, Some(vals)) => {
            // The pre-rename spelling: the scheduler's tokens were never the topology world's
            // provisioned resources, and one word for both taught the wrong model. Warn once
            // per load, keep working until 1.0.
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                eprintln!(
                    "prova: `resources = {{ … }}` is deprecated — the option is `locks` (same \
                     grammar: prova.writes/reads/port; retires at 1.0)"
                );
            });
            Some(vals)
        }
        (None, None) => None,
    };
    let locks = match lock_vals {
        None => Vec::new(),
        Some(vals) => vals.into_iter().map(parse_resource).collect::<mlua::Result<Vec<_>>>()?,
    };
    let serial = t.get::<Option<bool>>("serial")?.unwrap_or(false);
    let requires = t.get::<Option<Vec<String>>>("requires")?.unwrap_or_default();
    let switch = match t.get::<Option<String>>("switch")? {
        Some(s) if s.trim().is_empty() => {
            return Err(mlua::Error::RuntimeError(
                "switch takes the opt-in class's name — `switch = \"ut\"` (off unless thrown \
                 with -s or a profile's switches)"
                    .into(),
            ))
        }
        other => other,
    };
    let covers = parse_covers_opt(&t.get::<Value>("covers")?)?;
    let inputs = parse_inputs_opt(&t.get::<Value>("inputs")?)?;
    let tools = parse_tools_opt(&t.get::<Value>("tools")?)?;
    let promises = parse_promises_opt(&t.get::<Value>("promises")?)?;
    let proves = parse_proves_opt(&t.get::<Value>("proves")?)?;
    if promises.is_some() && proves.is_some() {
        return Err(mlua::Error::RuntimeError(
            "a test carries promises or proves, not both — while the work is open its context lives in the promise's reason; change the flag to proves when the promise is kept".into(),
        ));
    }
    Ok(UnitOpts {
        timeout,
        idle_timeout,
        tags,
        depends_on,
        locks,
        serial,
        requires,
        switch,
        promises,
        proves,
        covers,
        inputs,
        tools,
    })
}

/// The `inputs` opt (docs/plans/resume.md#phase-2): a LIST of package-root-relative paths or globs —
/// everything this unit's verdict reads. Refused when misdeclared rather than dropped: an `inputs`
/// quietly ignored is a unit that silently never reuses, and one half-read is a key that misses an
/// input — a green carried across bytes that changed.
pub(super) fn parse_inputs_opt(v: &Value) -> mlua::Result<Vec<String>> {
    parse_string_list_opt(
        v,
        "inputs lists the package-relative paths/globs this verdict reads — \
         `inputs = { \"src/**\", \"Cargo.lock\" }` (a list of non-empty strings)",
    )
}

/// The `tools` opt: a LIST of command lines whose stdout joins the reuse key — the inputs that live
/// outside the tree (a toolchain's `rustc -vV`). Refused when misdeclared, as `inputs` is: a tool
/// quietly dropped is a key that misses a compiler change, a green carried across another verdict.
pub(super) fn parse_tools_opt(v: &Value) -> mlua::Result<Vec<String>> {
    parse_string_list_opt(
        v,
        "tools lists the command lines whose output changes the answer — \
         `tools = { \"rustc -vV\", \"cargo clippy --version\" }` (a list of non-empty strings)",
    )
}

/// One list-of-non-empty-strings option, read whole or refused with `teach`: nil is the empty list,
/// and anything else (a bare string, a hole, a key, an empty string) is the author's to fix.
fn parse_string_list_opt(v: &Value, teach: &str) -> mlua::Result<Vec<String>> {
    let refuse = || mlua::Error::RuntimeError(teach.to_string());
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::Table(t) => {
            let mut out = Vec::new();
            for v in t.clone().sequence_values::<Value>() {
                match v? {
                    Value::String(s) if !s.to_string_lossy().trim().is_empty() => {
                        out.push(s.to_string_lossy().trim().to_string())
                    }
                    _ => return Err(refuse()),
                }
            }
            if out.is_empty() || t.pairs::<Value, Value>().count() != out.len() {
                return Err(refuse());
            }
            Ok(out)
        }
        _ => Err(refuse()),
    }
}

/// The `covers` opt: one address, or a list of them — `"docs/design.md#claim-id"` or a ticket.
/// A proof may discharge several obligations, and an obligation may need several proofs, so this
/// is many-to-many by construction.
pub(super) fn parse_covers_opt(v: &Value) -> mlua::Result<Vec<String>> {
    match v {
        Value::Nil => Ok(Vec::new()),
        Value::String(s) if !s.to_string_lossy().is_empty() => Ok(vec![s.to_string_lossy().to_string()]),
        Value::Table(t) => {
            let addrs: Vec<String> = t.clone().sequence_values::<String>().collect::<mlua::Result<_>>()?;
            if addrs.iter().any(|a| a.is_empty()) {
                return Err(mlua::Error::RuntimeError("covers entries must be non-empty addresses".into()));
            }
            Ok(addrs)
        }
        _ => Err(mlua::Error::RuntimeError(
            "covers names the obligation(s) this proof discharges — a claim anchor \
             (\"docs/design.md#claim-id\") or a ticket, as a string or a list"
                .into(),
        )),
    }
}

/// The `promises` opt: a **non-empty reason string** — the why/ticket behind the still-open
/// contract, forced from day one (a bare `promises = true` tells the burndown nothing, and the
/// reason is what graduates into the `proves` context). There is deliberately no
/// `promises = false` — a test without the flag is already a full proof — so every wrong shape
/// is rejected with the fix, not silently accepted.
pub(super) fn parse_promises_opt(v: &Value) -> mlua::Result<Option<String>> {
    match v {
        Value::Nil => Ok(None),
        Value::String(s) if !s.to_string_lossy().is_empty() => {
            Ok(Some(s.to_string_lossy().to_string()))
        }
        Value::Boolean(false) => Err(mlua::Error::RuntimeError(
            "promises = false is not a thing — a test without the flag is already a full proof; remove the entry".into(),
        )),
        _ => Err(mlua::Error::RuntimeError(
            "promises carries the reason a contract is still open — give it a non-empty string (the why/ticket), or remove the entry".into(),
        )),
    }
}

/// The `proves` opt: graduated context — the why behind a finished proof, living in the test
/// itself. The context IS the point, so a bare `proves = true` or an empty string is refused
/// with the fix rather than accepted as a say-nothing annotation.
pub(super) fn parse_proves_opt(v: &Value) -> mlua::Result<Option<String>> {
    match v {
        Value::Nil => Ok(None),
        Value::String(s) if !s.to_string_lossy().is_empty() => {
            Ok(Some(s.to_string_lossy().to_string()))
        }
        _ => Err(mlua::Error::RuntimeError(
            "proves carries the context behind a finished proof — give it a non-empty string (the why), or remove the entry".into(),
        )),
    }
}

/// A `resources` entry is a typed `ResourceRef` (a writer or a reader hold) or a bare string (an
/// ad-hoc exclusive token). Anything else is a helpful error rather than a silent no-op.
pub(super) fn parse_resource(v: Value) -> mlua::Result<ResourceReq> {
    match v {
        Value::String(s) => Ok(ResourceReq { token: s.to_string_lossy().to_string(), shared: false, machine: false }),
        Value::UserData(ud) => ud
            .borrow::<ResourceRef>()
            .map(|r| ResourceReq { token: r.token.clone(), shared: r.shared, machine: r.machine })
            .map_err(|_| mlua::Error::RuntimeError(RESOURCE_ENTRY_ERR.into())),
        _ => Err(mlua::Error::RuntimeError(RESOURCE_ENTRY_ERR.into())),
    }
}

/// What a `locks` list accepts, said once so the two rejection paths can't drift.
pub(super) const RESOURCE_ENTRY_ERR: &str = "locks entries must be strings or prova.port/writes/reads refs";

/// Read the optional second argument of `prova.writes`/`reads`: `{ scope = "machine" }` widens
/// the hold to the whole box; the default (and explicit `"package"`) binds every prova instance
/// at this home. Anything else is a taught error.
pub(super) fn parse_lock_scope(opts: &Option<Table>) -> mlua::Result<Option<bool>> {
    let Some(t) = opts else { return Ok(None) };
    match t.get::<Option<String>>("scope")?.as_deref() {
        None => Ok(None),
        Some("machine") => Ok(Some(true)),
        Some("package") => Ok(Some(false)),
        Some(other) => Err(mlua::Error::RuntimeError(format!(
            "scope must be \"package\" (default — every prova at this home) or \"machine\" \
             (the whole box), got {other:?}"
        ))),
    }
}

/// Build a typed lock ref in `shared` mode from a bare token or an existing ref. Re-moding is
/// deliberate: `prova.reads(prova.port(5432))` widens a port to a concurrent hold. `machine`
/// overrides the scope when given, else the existing ref's scope carries through.
pub(super) fn resource_ref(
    lua: &Lua,
    v: Value,
    shared: bool,
    machine: Option<bool>,
) -> mlua::Result<mlua::AnyUserData> {
    let req = parse_resource(v)?;
    lua.create_userdata(ResourceRef { token: req.token, shared, machine: machine.unwrap_or(req.machine) })
}
