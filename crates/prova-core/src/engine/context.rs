//! The context (`t` / `ctx`) — one type for test bodies and fixture factories:
//! `t:use`, `t:defer`, `t:manage`, snapshots, and the expect entry point.

use super::*;

// ---------------------------------------------------------------------------------------------
// The context (`t` / `ctx`) — one type for test bodies and fixture factories
// ---------------------------------------------------------------------------------------------

// `TestRun` (the per-test record) and `SnapshotCtx` live in prova-expect: the assertion core every
// Lua host links. A test shares its record through `RunHandle` (`Arc<Mutex<TestRun>>`).

/// Injected into every body/factory. `own_scope` is the scope its `defer`/`tempdir` target and the
/// floor for the scope-mismatch check; `test_scope` is the active test/step scope instance;
/// `flow_scope` is the enclosing flow's scope instance (present only inside a flow).
///
/// `Clone` is cheap (all fields are `Rc`/`Copy`) and lets the async `use` method own a snapshot in
/// its future without holding the userdata borrow across an `await`.
#[derive(Clone)]
pub(super) struct Ctx {
    pub(super) run: RunHandle,
    pub(super) state: Rc<RunState>,
    pub(super) test_scope: Rc<RefCell<ScopeState>>,
    /// This test's file scope instance (`Scope.File`) — its file's, so it is shared across the file's
    /// tests but distinct per file within a suite.
    pub(super) file_scope: Rc<RefCell<ScopeState>>,
    pub(super) flow_scope: Option<Rc<RefCell<ScopeState>>>,
    pub(super) own_scope: ScopeKind,
    /// The `test_each` case for this test, exposed as `t.case` (also passed as the body's 2nd arg).
    /// `None` (→ `nil`) for ordinary tests and for fixture factory contexts.
    pub(super) case: Option<Value>,
    /// True only for the context injected into a `prova.topology` factory: it makes `ctx.network`
    /// return the topology's ambient managed network (lazily created + scope-managed). Every other
    /// context — test bodies, ordinary `prova.fixture` factories, `prova eval` — leaves it `false`,
    /// so `ctx.network` is nil and resources provisioned there never auto-join a network.
    pub(super) topology: bool,
    /// The file index of the test this context belongs to, for `t.module`. `None` for contexts no
    /// one test owns: a `Scope.Run`/`Scope.Suite` factory (memoized across tests and files), `prova
    /// eval`, and a topology stood up by `prova up`.
    pub(super) file: Option<usize>,
    /// The fixture whose factory this context serves, `None` for a test body, `prova eval` and a
    /// topology stood up by `prova up`. It keys the fixture's own tempdirs: two fixtures of one scope
    /// share that scope's state, and an unnamed `ctx:tempdir()` must still be each fixture's own.
    pub(super) fixture: Option<String>,
    /// The leaf this context's test is, `None` where no one test owns it (`prova eval`, a topology stood up by `prova
    /// up`): `t:attach` keys its directory on it. A fixture built for a test carries that test's.
    pub(super) leaf: Option<String>,
}

impl Ctx {
    pub(super) fn scope_state(&self, kind: ScopeKind) -> mlua::Result<Rc<RefCell<ScopeState>>> {
        Ok(match kind {
            // A run-scoped fixture crosses Lua states, and a ScopeState (teardowns, tempdirs)
            // belongs to one: a defer registered here could not run after its state is gone. A
            // conduct's artifact lives in the tree (e.g. target/), reaped by its next conduct.
            ScopeKind::Run => {
                return Err(mlua::Error::RuntimeError(
                    "a run-scoped fixture has no ctx:defer/ctx:tempdir — its value must be plain \
                     data and its artifacts live in the tree, because the run outlives every Lua \
                     state (docs/plans/shared-deputies.md)"
                        .into(),
                ))
            }
            ScopeKind::Suite => self.state.suite.clone(),
            ScopeKind::File => self.file_scope.clone(),
            ScopeKind::Flow => self.flow_scope.clone().ok_or_else(|| {
                mlua::Error::RuntimeError(
                    "flow-scoped fixture used outside a flow (flow scope is only valid inside a `prova.flow`)".into(),
                )
            })?,
            ScopeKind::Test => self.test_scope.clone(),
        })
    }
    pub(super) fn own_scope_state(&self) -> mlua::Result<Rc<RefCell<ScopeState>>> {
        self.scope_state(self.own_scope)
    }
}

/// The run-wide store slot a `Scope.Run` fixture occupies.
///
/// A declared identity makes the key a fact about the QUESTION — the command, plus the contents of
/// the inputs it depends on — so two differently-named fixtures asking it share one execution
/// (docs/design/agent-ergonomics.md#dedupe-identical-deputy-conducts). Undeclared, the key is the
/// fixture's name exactly as before: silence means the old semantics, and every fixture already in
/// the wild is silent.
fn conduct_slot_key(def: &FixtureDef, project_dir: Option<&std::path::Path>) -> String {
    match &def.identity {
        Some(spec) => {
            let inputs = crate::modules::digest_paths(&spec.inputs, project_dir);
            format!("identity:{}", crate::modules::digest_of_parts(&[&spec.command, &inputs]))
        }
        None => def.name.clone(),
    }
}

/// Resolve `ctx:use(handle|name)` to a fixture value, building it lazily if not cached. Async so a
/// factory can `await` (e.g. `shell.run`, `http.wait_for`). Recursion (a factory that itself calls
/// `ctx:use`) reenters through Lua, not Rust, so no boxing is needed. No `RefCell` borrow is held
/// across the `await`.
pub(super) async fn resolve_use(lua: &Lua, this: &Ctx, target: Value) -> mlua::Result<Value> {
    let id = match &target {
        Value::UserData(ud) => {
            ud.borrow::<FixtureHandle>()
                .map_err(|_| mlua::Error::RuntimeError("use() expects a fixture handle".into()))?
                .id
        }
        Value::String(s) => {
            let name = s.to_string_lossy();
            this.state
                .defs
                .iter()
                .position(|d| d.name == name)
                .ok_or_else(|| mlua::Error::RuntimeError(format!("no fixture named {name:?}")))?
        }
        _ => return Err(mlua::Error::RuntimeError("use() expects a fixture handle or name".into())),
    };

    // `get` (not indexing): an eval snippet can mint a handle *after* the run state was built
    // (fixtures registered mid-snippet), so an unknown id must be an error, not a panic.
    let def = this.state.defs.get(id).cloned().ok_or_else(|| {
        mlua::Error::RuntimeError(
            "fixture is not registered in this run (in `prova eval`, a fixture declared inside \
             the snippet cannot be used via ctx:use — call its factory directly)"
                .into(),
        )
    })?;

    // Scope compatibility: a fixture may only use fixtures of equal-or-broader scope.
    if def.scope.rank() < this.own_scope.rank() {
        return Err(mlua::Error::RuntimeError(format!(
            "scope mismatch: {}-scoped fixture {:?} cannot be used by a {}-scoped fixture",
            def.scope.label(),
            def.name,
            this.own_scope.label()
        )));
    }

    // Run scope resolves through the run-wide store, not a state's ScopeState — the instance
    // must cross Lua states and workers (docs/plans/shared-deputies.md).
    if def.scope == ScopeKind::Run {
        return resolve_run_scoped(lua, this, &def).await;
    }

    let ss = this.scope_state(def.scope)?;
    after_any_build(&ss, id).await;
    if let Some(v) = ss.borrow().cache.get(&id) {
        return Ok(v.clone());
    }
    // Failure memoizes exactly like success (the poison lives and dies with this scope
    // instance): the recorded error replays to every later consumer, named as a replay so a
    // memoized verdict can never read as a fresh attempt.
    if let Some((err, infra)) = ss.borrow().poisoned.get(&id) {
        let said = format!(
            "fixture {:?} already failed in this {} scope — memoized, not re-provisioned: {err}",
            def.name,
            def.scope.label()
        );
        // A factory that failed as infra replays as infra: the same cause, never a red (herald 18c4443a8983).
        return Err(match infra {
            Some(i) => mlua::Error::external(super::setup::InfraCause(
                format!(
                    "fixture {:?} already failed in this {} scope, memoized: {}",
                    def.name,
                    def.scope.label(),
                    i.line
                ),
                i.kind.clone(),
            )),
            None => mlua::Error::RuntimeError(said),
        });
    }

    // This row builds it. Every other asker in the scope instance waits on `_building` until it drops, however the
    // build ends.
    let _building = Building::start(&ss, id);

    // A run-wide topology (`[topologies] … scope = "run"`) resolves through the run's pool: one
    // instance for the whole run, provisioned by a holder that outlives every suite, and shared
    // with every declaring file as data (docs/design/topologies.md#run-wide-topology-is-provisioned-once).
    // Below the cache check on purpose: an ATTACHED instance (a detached holder this run bound to)
    // was already seeded there, and live state a run did not create outranks one it would.
    if def.is_topology {
        if let Some(pool) = this.state.interned.clone() {
            if pool.covers(&def.name) {
                // A failure is NOT memoized in this scope: the pool already memoizes it run-wide,
                // so every consumer — this file's next test included — replays one verdict in one
                // wording instead of two.
                let value = pool.resolve(lua, &def.name, &this.state.progress).await?;
                // Cached as a VALUE with no teardown registered: the pool's holder is the one true
                // reaper, exactly as with an attached topology.
                ss.borrow_mut().cache.insert(id, value.clone());
                return Ok(value);
            }
        }
    }

    // Build lazily: a child context bound to the fixture's own scope.
    let child = Ctx {
        run: this.run.clone(),
        state: this.state.clone(),
        test_scope: this.test_scope.clone(),
        file_scope: this.file_scope.clone(),
        flow_scope: this.flow_scope.clone(),
        own_scope: def.scope,
        case: None,
        fixture: Some(def.name.clone()),
        leaf: this.leaf.clone(),
        file: match def.scope {
            ScopeKind::Test | ScopeKind::File => this.file,
            _ => None,
        },
        // A topology's factory context is topology-capable: `ctx.network` provisions/serves its
        // ambient managed network. Reached through every terminal verb — `t:use`, `prova up`, and the
        // warm MCP path all provision a topology through this one `resolve_use` seam.
        topology: def.is_topology,
    };
    let child_ud = lua.create_userdata(child)?;
    let value: Value = match build(&def, child_ud).await {
        Ok(v) => v,
        Err(e) => {
            ss.borrow_mut().poisoned.insert(id, (e.to_string(), super::setup::infra_cause(&e)));
            return Err(e);
        }
    };
    ss.borrow_mut().cache.insert(id, value.clone());
    Ok(value)
}

/// Waits out a build of fixture `id` in flight in this scope instance, if one is: rows under --jobs ask in the window
/// a factory's await opens, and a second build is never started
/// (docs/design/lifecycle.md#a-fixture-is-built-once-however-many-ask). The waiter's bound is its own row's.
async fn after_any_build(ss: &Rc<RefCell<ScopeState>>, id: usize) {
    loop {
        let in_flight = ss.borrow().building.get(&id).cloned();
        let Some(flight) = in_flight else { return };
        if flight.ended.get() {
            // Its drop couldn't take the entry out (the state was borrowed then); the build is over all the same.
            ss.borrow_mut().building.remove(&id);
            return;
        }
        // Made before the wait and with no await between the read and it, so a build ending now still wakes it.
        let woken = flight.signal.notified();
        woken.await;
    }
}

/// A build in flight in one scope instance (docs/design/lifecycle.md#a-fixture-is-built-once-however-many-ask). Its
/// drop ends the build, said or not: the entry goes and every waiter is woken, to read the outcome or, when the row
/// building it was stopped, to build it itself.
struct Building {
    ss: Rc<RefCell<ScopeState>>,
    id: usize,
    flight: Rc<Flight>,
}

/// What a waiter holds of a build in flight: the signal its end gives, and whether it has ended.
#[derive(Default)]
pub(super) struct Flight {
    signal: tokio::sync::Notify,
    ended: std::cell::Cell<bool>,
}

impl Building {
    fn start(ss: &Rc<RefCell<ScopeState>>, id: usize) -> Self {
        let flight = Rc::new(Flight::default());
        ss.borrow_mut().building.insert(id, flight.clone());
        Building { ss: ss.clone(), id, flight }
    }
}

impl Drop for Building {
    fn drop(&mut self) {
        self.flight.ended.set(true);
        if let Ok(mut s) = self.ss.try_borrow_mut() {
            s.building.remove(&self.id);
        }
        self.flight.signal.notify_waiters();
    }
}

/// Resolve a `Scope.Run` fixture through the run-wide conduct store: lazy, blocking,
/// single-flight (docs/plans/shared-deputies.md). Whichever consumer asks first conducts;
/// everyone else — same suite or another worker — waits for the settled slot, and waiting IS the
/// ordering. Values are data: serialized once by the conducting state, deserialized per reader
/// (the conductor included, so every consumer holds an identical copy and nothing Lua crosses a
/// state boundary). Failure settles the slot exactly as success does — the run-instance form of
/// docs/design/lifecycle.md#fixture-failure-memoization.
async fn resolve_run_scoped(lua: &Lua, this: &Ctx, def: &FixtureDef) -> mlua::Result<Value> {
    use crate::engine::ConductSlot;
    let store = this.state.conducts.clone();
    // The slot this conduct occupies. A declared identity makes the KEY a fact about the question
    // — the command, plus the contents of the inputs it depends on — so two differently-named
    // fixtures asking it share one execution
    // (docs/design/agent-ergonomics.md#dedupe-identical-deputy-conducts). Undeclared keys by name,
    // exactly as before: silence means the old semantics.
    let key = conduct_slot_key(def, this.state.project_dir.as_deref());
    // Set on the first poll that finds another worker conducting; dropping it reports how long
    // this reader waited, on every path out of the loop.
    let mut waiting: Option<crate::progress::Activity> = None;
    loop {
        {
            let mut slots = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match slots.get(&key) {
                None => {
                    slots.insert(key.clone(), ConductSlot::Conducting);
                    break;
                }
                Some(ConductSlot::Ready(v)) => {
                    let v = v.clone();
                    drop(slots);
                    return crate::modules::formats::json_value_to_lua(lua, &v);
                }
                Some(ConductSlot::Poisoned(err, infra)) => {
                    // A factory that failed as infra replays as infra, across workers too (herald 18c4443a8983).
                    return Err(match infra {
                        Some(i) => mlua::Error::external(super::setup::InfraCause(
                            format!("fixture {:?} already failed in this run, memoized: {}", def.name, i.line),
                            i.kind.clone(),
                        )),
                        None => mlua::Error::RuntimeError(format!(
                            "fixture {:?} already failed in this run — memoized, not re-provisioned: {err}",
                            def.name
                        )),
                    });
                }
                Some(ConductSlot::Conducting) => {}
            }
        }
        // Say what is being waited FOR (docs/design/agent-ergonomics.md#narrate-lock-waits): this
        // wait lands inside the READER's own duration, so without a word here a queued reader is
        // indistinguishable from a slow one — the shape behind a unit that reads 848.8s for 190s
        // of work. Started on the first poll, so the threshold drops a conduct that settles fast;
        // dropping it at every exit reports the duration whichever way the wait ends.
        if waiting.is_none() {
            waiting = Some(crate::progress::start(
                &this.state.progress,
                crate::progress::Kind::Waiting,
                format!("{:?} — conducted by another worker in this run", def.name),
            ));
        }
        // Async sleep, never a thread block: a same-state waiter must not wedge the thread that
        // is driving the very conduct it waits on.
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    // This consumer claimed the slot; it settles whatever happens — a cancelled or panicked
    // conduct must poison, not strand every waiter on `Conducting` forever.
    struct Settle {
        store: crate::engine::ConductRegistry,
        name: String,
        done: bool,
    }
    impl Drop for Settle {
        fn drop(&mut self) {
            if !self.done {
                self.store.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(
                    self.name.clone(),
                    crate::engine::ConductSlot::Poisoned(
                        "the conduct was abandoned before settling (cancelled or panicked)".into(),
                        None,
                    ),
                );
            }
        }
    }
    let mut settle = Settle { store: store.clone(), name: key.clone(), done: false };

    let child = Ctx {
        own_scope: ScopeKind::Run,
        case: None,
        topology: def.is_topology,
        file: None,
        fixture: Some(def.name.clone()),
        leaf: this.leaf.clone(),
        ..this.clone()
    };
    let child_ud = lua.create_userdata(child)?;
    let settled = run_factory(lua, def, child_ud).await;
    let result = {
        let mut slots = store.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match settled {
            Ok(json) => {
                let out = crate::modules::formats::json_value_to_lua(lua, &json);
                slots.insert(key.clone(), ConductSlot::Ready(json));
                out
            }
            Err((msg, infra)) => {
                slots.insert(key.clone(), ConductSlot::Poisoned(msg.clone(), infra.clone()));
                Err(match infra {
                    // The whole of what was said, its first line the cause's own.
                    Some(i) => mlua::Error::external(super::setup::InfraCause(
                        msg.strip_prefix("infra: ").unwrap_or(&msg).to_owned(),
                        i.kind,
                    )),
                    None => mlua::Error::RuntimeError(msg),
                })
            }
        }
    };
    settle.done = true;
    result
}

/// `def`'s factory called for `child_ud`: a suite fixture's build is said as the shared fixture's, so what it starts is
/// that fixture's ([`super::row_bound::shared`]), never the row that first asked for it.
async fn build(def: &FixtureDef, child_ud: mlua::AnyUserData) -> mlua::Result<Value> {
    let built = def.factory.call_async(child_ud);
    match def.scope {
        ScopeKind::Suite => super::row_bound::shared(&def.name, built).await,
        _ => built.await,
    }
}

/// A run-scoped fixture's factory, run: its value as JSON (it crosses Lua states), or what it said with its
/// `prova.infra` cause kept by type, so every consumer fails as infra too (ergon:E/prova-eintr-fixture-infra).
async fn run_factory(
    lua: &Lua,
    def: &FixtureDef,
    child_ud: mlua::AnyUserData,
) -> Result<serde_json::Value, (String, Option<crate::ledger::Infra>)> {
    match super::row_bound::shared(&def.name, def.factory.call_async::<Value>(child_ud)).await {
        Ok(value) => match crate::modules::formats::lua_value_to_json(lua, &value) {
            Ok(json) => Ok(json),
            Err(e) => Err((
                format!(
                    "a run-scoped fixture's value must be plain data (JSON-serializable) — it \
                     crosses Lua states, so functions and userdata cannot travel: {e}"
                ),
                None,
            )),
        },
        // Its infra cause kept by type, never only its text, so the first consumer fails as infra too.
        Err(e) => Err((e.to_string(), super::setup::infra_cause(&e))),
    }
}

/// What `ctx:tempdir(name?, { socket = … }?)` asks for: the name, and the socket path it must have room for.
fn tempdir_asked(key: Value, opts: Option<Table>) -> Result<(Option<String>, Option<String>), String> {
    let (key, opts) = match (key, opts) {
        (Value::Nil, opts) => (None, opts),
        (Value::Table(opts), None) => (None, Some(opts)),
        (Value::String(s), opts) => (Some(s.to_string_lossy()), opts),
        (other, _) => return Err(format!("the name is text, not a {}", other.type_name())),
    };
    let mut socket = None;
    for pair in opts.iter().flat_map(|t| t.pairs::<Value, Value>()) {
        match pair.map_err(|e| e.to_string())? {
            (Value::String(k), Value::String(v)) if k == "socket" => socket = Some(v.to_string_lossy()),
            (Value::String(k), v) if k == "socket" => {
                return Err(format!("socket is the longest socket path it must hold, not a {}", v.type_name()))
            }
            (k, _) => {
                let k = k.to_string().unwrap_or_default();
                return Err(format!(
                    "no option {k:?}: the one it takes is socket, the longest socket path it must hold"
                ));
            }
        }
    }
    if let Some(socket) = &socket {
        crate::scratch::short::checked(socket)?;
    }
    Ok((key, socket))
}

/// `ctx:tempdir`: the scope's directory of that name, made the first time it is asked for.
fn scope_tempdir(this: &Ctx, key: Value, opts: Option<Table>) -> mlua::Result<String> {
    let rt = |m: String| mlua::Error::RuntimeError(format!("ctx:tempdir: {m}"));
    let (key, socket) = tempdir_asked(key, opts).map_err(rt)?;
    // A fixture's tempdirs are its own, even where it shares a scope with another fixture: two
    // `Scope.File` fixtures each asking `ctx:tempdir()` once shared one directory, so the second
    // found the first's files (D, 2026-11-09, two archetype renders in one proof file).
    let key = match (&this.fixture, key.unwrap_or_default()) {
        (Some(fixture), key) if key.is_empty() => fixture.clone(),
        (Some(fixture), key) => format!("{fixture}-{key}"),
        (None, key) => key,
    };
    let state = this.own_scope_state()?;
    if let Some(cached) = state.borrow().tempdirs_by_key.get(&key) {
        let dir = std::path::Path::new(cached);
        return match socket.filter(|s| !crate::scratch::short::fits(dir, s)) {
            Some(s) => Err(rt(format!(
                "{cached} was made with no room for a socket at {s}: say socket = {s:?} where it is first asked for"
            ))),
            None => Ok(cached.clone()),
        };
    }
    let path = match socket {
        Some(socket) => {
            let short = crate::scratch::short::short_dir(&key, &socket).map_err(rt)?;
            if let Some(told) = short.told {
                crate::errln!("    · {told}");
                prova_expect::lock(&this.run).logs.push(told);
            }
            short.dir
        }
        None => crate::engine::make_labeled_tempdir(&key)
            .map_err(|e| mlua::Error::RuntimeError(format!("tempdir failed: {e}")))?,
    };
    let s = crate::modules::emit_path(&path);
    let mut state = state.borrow_mut();
    state.tempdirs.push(path);
    state.tempdirs_by_key.insert(key, s.clone());
    Ok(s)
}

impl UserData for Ctx {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        // `t.module` — the module the test's file belongs to (docs/plans/module-proofs.md): `{ dir }`,
        // the root-relative directory above the `proofs/` it was discovered in, or nil for a proof
        // in the root's own `proofs/` and for contexts no one test owns. An adapter maps `dir` to
        // its build tool's name for the module.
        fields.add_field_method_get("module", |lua, this| {
            // Canonical on both sides: a run of explicit paths records `./crates/x/proofs/…`, and
            // the module map holds discovered (absolute) directories.
            let Some(path) = this
                .file
                .and_then(|f| this.state.file_paths.get(f))
                .map(|p| crate::modules::emit_path(&p.canonicalize().unwrap_or_else(|_| p.clone())))
            else {
                return Ok(Value::Nil);
            };
            let prova: Table = lua.globals().get("prova")?;
            let modules: Table = prova.get("modules")?;
            let of: Table = modules.get("of")?;
            // `of` maps each module's proofs directory to the module; the innermost one holding
            // this file is its module (a `proofs/` never nests in another: discovery prunes there).
            let mut best: Option<(usize, String)> = None;
            for pair in of.pairs::<String, String>() {
                let (proofs, dir) = pair?;
                let holds = path.strip_prefix(proofs.as_str()).is_some_and(|rest| rest.starts_with('/'));
                if holds && best.as_ref().is_none_or(|(len, _)| proofs.len() > *len) {
                    best = Some((proofs.len(), dir));
                }
            }
            match best.map(|(_, dir)| dir) {
                Some(dir) => {
                    let t = lua.create_table()?;
                    t.set("dir", dir)?;
                    Ok(Value::Table(t))
                }
                None => Ok(Value::Nil),
            }
        });

        // `t.case` — the current `test_each` case (nil for ordinary tests).
        fields.add_field_method_get("case", |_, this| Ok(this.case.clone().unwrap_or(Value::Nil)));

        // `ctx.network` — the topology's ambient managed docker network. Non-nil ONLY inside a
        // `prova.topology` factory (this is the hard invariant that keeps ordinary fixtures
        // unaffected). Created lazily on first access and cached on the topology's own scope, so
        // repeated reads return the same handle; its teardown is registered right after creation so
        // LIFO reaping removes it after the containers joined to it. Reading it in any non-topology
        // context returns nil, so `prova.containerized`'s `container()` never auto-networks there.
        fields.add_field_method_get("network", |_lua, this| {
            if !this.topology {
                return Ok(Value::Nil);
            }
            let scope = this.own_scope_state()?;
            if let Some(v) = scope.borrow().network.clone() {
                return Ok(v);
            }
            #[cfg(feature = "docker")]
            {
                let net_ud = crate::modules::docker::create_managed_network(_lua)?;
                let net_val = Value::UserData(net_ud);
                // A teardown that removes the network on scope teardown (LIFO → after its containers).
                let teardown: Function =
                    _lua.load("local n = ...\nreturn function() return n:stop() end").call(net_val.clone())?;
                {
                    let mut s = scope.borrow_mut();
                    s.network = Some(net_val.clone());
                    s.teardowns.push(teardown);
                }
                Ok(net_val)
            }
            #[cfg(not(feature = "docker"))]
            {
                Ok(Value::Nil)
            }
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // Async so fixture factories (and test bodies) can `await` while a fixture is built.
        methods.add_async_method("use", |lua, this, target: Value| {
            let ctx = (*this).clone();
            async move { resolve_use(&lua, &ctx, target).await }
        });

        methods.add_method("defer", |_, this, f: Function| {
            this.own_scope_state()?.borrow_mut().teardowns.push(f);
            Ok(())
        });

        // ctx:on_failure(fn): when a test inside this context's scope fails, call fn(t) with that test's context
        // before its teardown, so what fn attaches or logs lands on the failing test. A run-scoped fixture is refused,
        // as for defer.
        methods.add_method("on_failure", |_, this, f: Function| {
            this.own_scope_state()?.borrow_mut().on_failure.push(f);
            Ok(())
        });

        // ctx:manage(resource) — tie a resource's lifecycle to this scope: on teardown, call its
        // `stop()` (containers, processes) or `close()` (connections). Returns the resource, so
        // `local pg = ctx:manage(docker.run{...})` both provisions and registers cleanup in one line.
        // Sugar over `ctx:defer`, which remains for anything custom.
        methods.add_method("manage", |lua, this, resource: Value| {
            // Build the teardown closure with the resource captured as an upvalue; it resolves the
            // right method (stop/close) at teardown and awaits it (teardown runs async).
            let teardown: Function = lua
                .load(
                    "local r = ...\n\
                     if (type(r) ~= 'userdata' and type(r) ~= 'table') or not (r.stop or r.close) then\n\
                       error('ctx:manage: resource has no stop() or close() method', 2)\n\
                     end\n\
                     return function()\n\
                       if r.stop then return r:stop() else return r:close() end\n\
                     end",
                )
                .call(resource.clone())?;
            this.own_scope_state()?.borrow_mut().teardowns.push(teardown);
            Ok(resource)
        });

        // This scope's temporary directory, addressed by key
        // (docs/design/agent-ergonomics.md#context-tempdir-not-idempotent). `ctx:tempdir()` is the
        // unnamed one; `ctx:tempdir("plugin")` is a second, and asking again by the same name
        // returns the same directory. An accessor at every arity — never a factory — so no call
        // can surprise its second caller. The key also lands in the directory NAME, so a failed
        // run's scratch tree says which sandbox is which.
        //
        // `{ socket = "run/app.sock" }` asks for one that path can be bound under (`crate::scratch::short`).
        methods.add_method("tempdir", |_, this, (key, opts): (Value, Option<Table>)| scope_tempdir(this, key, opts));

        // t:attach(name, text | { path = p }): copy it into the run's attachment directory now, and report it beside
        // this test's verdict. Returns the copy's path.
        methods.add_method("attach", |_, this, (name, what): (String, Value)| {
            let rt = |m: String| mlua::Error::RuntimeError(m);
            let leaf = this
                .leaf
                .as_deref()
                .ok_or_else(|| rt("t:attach belongs to a test: this context has none (prova eval, prova up)".into()))?;
            let source = match what {
                Value::String(s) => super::attach::Source::Text(s.as_bytes().to_vec()),
                Value::Table(t) => match t.get::<Option<String>>("path")? {
                    Some(p) => super::attach::Source::Path(p.into()),
                    None => return Err(rt("t:attach(name, { path = p }): the table names no path".into())),
                },
                other => {
                    return Err(rt(format!(
                        "t:attach(name, what): what is text or {{ path = p }}, not a {}",
                        other.type_name()
                    )))
                }
            };
            let file = this.file.and_then(|f| this.state.file_path_str(f));
            let run_dir =
                super::attach::run_dir(&this.state.attachments, this.state.run_id.as_deref().unwrap_or("unnamed"));
            let dir = super::attach::leaf_dir(&run_dir, file.as_deref(), leaf);
            let stored = match super::attach::store(&run_dir, &dir, &name, source, leaf).map_err(rt)? {
                super::attach::Outcome::Stored(s) => s,
                super::attach::Outcome::RunCap => {
                    let cap = super::attach::RUN_AT_MOST >> 20;
                    let said = format!("t:attach {name}: dropped, this run's attachments reached their {cap} MiB cap");
                    prova_expect::lock(&this.run).logs.push(said);
                    return Ok(None);
                }
            };
            let mut run = prova_expect::lock(&this.run);
            if stored.left_out > 0 {
                run.logs.push(format!("t:attach {name}: kept its tail, {} bytes left out", stored.left_out));
            }
            run.attachments.push((name, stored.file.clone()));
            Ok(Some(stored.file))
        });

        methods.add_method("log", |_, this, msg: String| {
            // stderr keeps stdout clean for the JSON protocol; the line is also kept on the test's record and
            // reported as `Event::Logged` before its `NodeFinished` (the JUnit case's `<system-out>`).
            crate::errln!("    · {msg}");
            prova_expect::lock(&this.run).logs.push(msg);
            Ok(())
        });

        // t:expect / t:skip / t:expect_all: the assertion surface every host shares (prova-expect).
        prova_expect::add_expect_methods(methods, |ctx: &Ctx| &ctx.run);
    }
}
