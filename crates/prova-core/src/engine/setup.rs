//! Setup: build the Lua state for a suite -- the `prova` global, the registration
//! surface (test/group/describe/flow), and the collector behind it.

use super::*;

// ---------------------------------------------------------------------------------------------
// Setup
// ---------------------------------------------------------------------------------------------

/// Route `os.getenv` through Rust's view of the environment.
///
/// Lua's own `os.getenv` reads the C runtime's copy of the environment. On Windows that copy is
/// a snapshot taken at startup, and `std::env::set_var` (SetEnvironmentVariableW) does not
/// update it — so a manifest's `[run.env]`, which we inject with set_var, reached spawned child
/// processes but was invisible to the tests themselves. On Unix the two views are the same table,
/// which is why only Windows saw it. Reading through Rust makes `os.getenv` agree everywhere, and
/// agree with what `shell.run` children inherit.
fn install_os_env(lua: &Lua) -> mlua::Result<()> {
    let os: mlua::Table = lua.globals().get("os")?;
    os.set("getenv", lua.create_function(|_, name: String| Ok(std::env::var(name).ok()))?)?;
    Ok(())
}

/// The registration surface: `prova.test` / `test_each` / `group` / `flow` / `describe`.
fn install_registration(lua: &Lua, prova: &Table, col: &SharedCollector) -> mlua::Result<()> {
    {
        let col = col.clone();
        prova.set(
            "test",
            lua.create_function(move |lua, (name, a, b): (String, Value, Value)| {
                reject_bare_in_builder(&col, "test")?;
                let parent = col.borrow().current_parent();
                let line = caller_line(lua, &col);
                let ix = register_test(&col, parent, name, a, b, None, line)?;
                lua.create_userdata(UnitHandle { ix })
            })?,
        )?;
    }
    {
        let col = col.clone();
        prova.set(
            "test_each",
            lua.create_function(move |lua, (name, cases, factory): (String, Table, Function)| {
                reject_bare_in_builder(&col, "test_each")?;
                let parent = col.borrow().current_parent();
                register_test_each(lua, &col, parent, name, cases, factory)
            })?,
        )?;
    }
    {
        let col = col.clone();
        prova.set(
            "group",
            lua.create_function(move |lua, (name, a, b): (String, Value, Value)| {
                reject_bare_in_builder(&col, "group")?;
                let parent = col.borrow().current_parent();
                let ix = register_group(lua, &col, parent, name, a, b)?;
                lua.create_userdata(UnitHandle { ix })
            })?,
        )?;
    }
    {
        let col = col.clone();
        prova.set(
            "flow",
            lua.create_function(move |lua, (name, a, b): (String, Value, Value)| {
                reject_bare_in_builder(&col, "flow")?;
                let parent = col.borrow().current_parent();
                let ix = register_flow(lua, &col, parent, name, a, b)?;
                lua.create_userdata(UnitHandle { ix })
            })?,
        )?;
    }
    {
        let col = col.clone();
        prova.set(
            "describe",
            lua.create_function(move |lua, (label, body): (String, Function)| {
                reject_bare_in_builder(&col, "describe")?;
                register_describe(lua, &col, label, body)
            })?,
        )?;
    }
    Ok(())
}

/// `prova.fixture` and `prova.topology` — typed handles into the collector's fixture registry.
fn install_fixtures(lua: &Lua, prova: &Table, col: &SharedCollector) -> mlua::Result<()> {
    {
        let col = col.clone();
        prova.set(
            "fixture",
            lua.create_function(move |lua, (name, a, b, opts): (String, Value, Value, Value)| {
                let (scope, factory) = match (a, b) {
                    (Value::Function(f), Value::Nil) => (ScopeKind::Test, f),
                    (scope_val, Value::Function(f)) => (parse_scope(scope_val)?, f),
                    _ => return Err(mlua::Error::RuntimeError("fixture(name, scope, factory, opts?)".into())),
                };
                let identity = parse_identity(&name, scope, &opts)?;
                let id = {
                    let mut c = col.borrow_mut();
                    // One name, one contract — exactly the rule topologies already enforce. Two
                    // same-named declarations silently forked into two instances (two conducts of
                    // one deputy); for `Scope.Run` the name is a run-wide slot, so an ambiguous
                    // one is a defect (the duplicate-claim-id precedent). Share one declaration
                    // via require() instead.
                    if c.fixtures.iter().any(|f| f.name == name) {
                        return Err(mlua::Error::RuntimeError(format!(
                            "fixture {name:?} is already defined — a fixture name is one \
                             contract (for Scope.Run, one run-wide slot); require() the one \
                             declaration instead of redeclaring it"
                        )));
                    }
                    if scope == ScopeKind::Suite && c.singleton_suite {
                        crate::errln!(
                            "prova: {}: fixture {name:?} is Scope.Suite in a file that is its \
                             own suite — no suite.lua groups this directory, so the scope \
                             behaves as Scope.File; add a suite.lua to share across the \
                             directory's files, or say Scope.File",
                            c.file_paths.first().map(|p| p.display().to_string()).unwrap_or_default()
                        );
                    }
                    let id = c.fixtures.len();
                    c.fixtures.push(FixtureDef { name, scope, factory, is_topology: false, identity });
                    id
                };
                lua.create_userdata(FixtureHandle { id })
            })?,
        )?;
    }
    {
        // prova.topology(name, [scope,] factory) — a named, verb-agnostic bundle of wired resources.
        // It is a fixture (default `Scope.File`, so it is provisioned once and shared across a file's
        // tests) that is *also* addressable by name: `prova up <name>` / `prova start <name>` stand up
        // the identical object outside any test. In test mode it is used like any fixture:
        // `t:use(env)`. Same definition, different terminal verb — tests and dev-env cannot drift.
        let col = col.clone();
        prova.set(
            "topology",
            lua.create_function(move |lua, (name, a, b): (String, Value, Value)| {
                let (scope, factory) = match (a, b) {
                    (Value::Function(f), Value::Nil) => (ScopeKind::File, f),
                    (scope_val, Value::Function(f)) => (parse_scope(scope_val)?, f),
                    _ => return Err(mlua::Error::RuntimeError("topology(name, [scope,] factory)".into())),
                };
                let id = {
                    let mut c = col.borrow_mut();
                    if c.topologies.contains_key(&name) {
                        return Err(mlua::Error::RuntimeError(format!("topology {name:?} is already defined")));
                    }
                    let id = c.fixtures.len();
                    c.fixtures.push(FixtureDef {
                        name: name.clone(),
                        scope,
                        factory,
                        is_topology: true,
                        identity: None,
                    });
                    c.topologies.insert(name, id);
                    id
                };
                lua.create_userdata(FixtureHandle { id })
            })?,
        )?;
    }
    Ok(())
}

/// `prova.remind` — the attention account's declaration form.
fn install_remind(lua: &Lua, prova: &Table, col: &SharedCollector) -> mlua::Result<()> {
    {
        // prova.remind(name, { when = fn, requires? }, message) — an obligation the WORLD creates:
        // the attention account, not the evidence account (docs/design/reminders.md). Declared
        // beside tests, collected like them, and deliberately NOT one: it never enters the plan,
        // the selection, burndown, or the tally. The condition evaluates after the proofs complete
        // (see `evaluate_reminders`); the message is the instruction, because a reminder's
        // discharge is an act, not an assertion.
        let col = col.clone();
        prova.set(
            "remind",
            lua.create_function(move |lua, (name, opts, message): (String, Table, Option<String>)| {
                reject_bare_in_builder(&col, "remind")?;
                if name.trim().is_empty() {
                    return Err(mlua::Error::RuntimeError(
                        "remind needs a name — it is how the reminder reports".into(),
                    ));
                }
                let message = message.filter(|m| !m.trim().is_empty()).ok_or_else(|| {
                    mlua::Error::RuntimeError(
                        "remind(name, opts, message): the message is the instruction — say \
                             what to DO when this fires (a reminder is discharged by an act, so \
                             it carries a to-do, not an assertion)"
                            .into(),
                    )
                })?;
                let when: Function = opts.get::<Option<Function>>("when")?.ok_or_else(|| {
                    mlua::Error::RuntimeError(
                        "remind needs `when = function(account) ... end` — the condition \
                                 that makes it due (return falsy for quiet, or true/a why-string \
                                 when attention is owed)"
                            .into(),
                    )
                })?;
                let own_requires: Vec<String> = opts.get::<Option<Vec<String>>>("requires")?.unwrap_or_default();
                let tags: Vec<String> = opts.get::<Option<Vec<String>>>("tags")?.unwrap_or_default();
                let line = caller_line(lua, &col);
                let mut c = col.borrow_mut();
                let file = c.current_file;
                // Gating follows scope (docs/design/reminders.md#reminder-gating-follows-scope):
                // a reminder inherits the ambient chain's `requires` — `suite.config`'s root
                // fold, an enclosing describe's — exactly as a test declared here would, so
                // on a machine missing the capability it reports `requires "…" (unavailable)`
                // instead of whatever the condition happened to raise. Scope first, own after:
                // the first unmet expression names the reason, and the scope's is the broader fact.
                let mut requires: Vec<String> = Vec::new();
                for &ix in &c.parent_stack {
                    for r in &c.nodes[ix].opts.requires {
                        if !requires.contains(r) {
                            requires.push(r.clone());
                        }
                    }
                }
                for r in own_requires {
                    if !requires.contains(&r) {
                        requires.push(r);
                    }
                }
                c.reminders.push(ReminderDef { name, when, message, requires, tags, file, line });
                Ok(())
            })?,
        )?;
    }
    Ok(())
}

/// `prova.retry`, a part of [`install_utilities`].
fn install_retry(lua: &Lua, prova: &Table) -> mlua::Result<()> {
    // prova.retry(fn, { timeout = "30s", every = "500ms", message? }) — call `fn` until it returns a
    // truthy value (raising is treated as "not yet"), or the deadline elapses. Returns the value. An answer
    // that comes past the deadline fails, saying how late it was: a test that states a bound is held to it.
    // An attempt in flight is never cut, so its own call needs its own, shorter bound.
    // Replaces the hand-rolled `for _=1,N do pcall(...) sleep end` readiness loop; the common case is
    // waiting for a freshly-provisioned dependency to accept connections.
    prova.set(
        "retry",
        lua.create_async_function(|_, (f, opts): (Function, Option<Table>)| async move {
            let mut timeout = Duration::from_secs(30);
            let mut every = Duration::from_millis(500);
            let mut message: Option<String> = None;
            if let Some(opts) = &opts {
                if let Some(s) = opts.get::<Option<String>>("timeout")? {
                    timeout = crate::model::require_duration("prova.retry", "timeout", &s)
                        .map_err(mlua::Error::RuntimeError)?;
                }
                if let Some(s) = opts.get::<Option<String>>("every")? {
                    every = crate::model::require_duration("prova.retry", "every", &s)
                        .map_err(mlua::Error::RuntimeError)?;
                }
                message = opts.get::<Option<String>>("message")?;
            }
            let began = Instant::now();
            let deadline = began + timeout;
            // No initializer: every arm of the match below that reaches the deadline check
            // assigns it, and rustc's definite-assignment analysis proves that.
            let mut last_err: Option<String>;
            // Whether the last attempt's error was a wait stalled on the host: the deadline that follows says so by type.
            let mut last_stalled: bool;
            loop {
                match f.call_async::<Value>(()).await {
                    // A zero timeout asks for one look, whose answer is always past it.
                    Ok(v) if truthy(&v) && (timeout.is_zero() || Instant::now() <= deadline) => return Ok(v),
                    Ok(v) if truthy(&v) => {
                        let base = message.map(|m| format!("{m}: ")).unwrap_or_default();
                        return Err(crate::timed_out::timeout(format!(
                            "{base}prova.retry: the condition was met only after {:.1?}, past its timeout of \
                             {timeout:?}: the attempt in flight outlasted it. Give the call inside a shorter timeout \
                             of its own, or raise retry's",
                            began.elapsed()
                        )));
                    }
                    // A falsy return is "not ready" — and it CLEARS any earlier error. Without this,
                    // `last_err` is sticky: a closure that raised at second 1 and merely returned nil
                    // thereafter reports that stale error at the deadline, describing a state that
                    // stopped being true long ago. (Measured in the wild: it sent a caller off
                    // "fixing" a system that was already correct.)
                    Ok(_) => (last_err, last_stalled) = (None, false),
                    Err(e) => {
                        (last_err, last_stalled) = (Some(e.to_string()), crate::timed_out::stalled_line(&e).is_some())
                    }
                }
                // Never a whole `every` past the deadline, where an answer no longer counts: the looks close in on it,
                // so a condition met just before it is still seen.
                let left = deadline.saturating_duration_since(Instant::now());
                if !left.is_zero() {
                    tokio::time::sleep(every.min((left / 2).max(Duration::from_millis(10)))).await;
                }
                if Instant::now() >= deadline {
                    let base = message.unwrap_or_else(|| format!("prova.retry: condition not met within {timeout:?}"));
                    // A last attempt stalled on the host keeps its stall (horai's gate 02c22f098960, metron's
                    // 5413e5a2be67): the condition was never judged, so the deadline is the host's too.
                    return Err(crate::timed_out::past_stalled(
                        "timeout",
                        match last_err {
                            Some(e) => format!("{base} (last error: {e})"),
                            // Nothing raised, so the closure simply never returned anything truthy. Say
                            // which of the two it was: "condition not met" alone reads as "the system
                            // never got there", when the actual cause is often a closure that asserts and
                            // forgets to return.
                            None => format!(
                                "{base} (the closure never returned a truthy value — `retry` waits for a \
                             TRUTHY RETURN, so a closure that only asserts must end with `return true`)"
                            ),
                        },
                        last_stalled,
                    ));
                }
            }
        })?,
    )?;
    Ok(())
}

/// The async utilities: `prova.sleep` and `prova.retry`.
fn install_utilities(lua: &Lua, prova: &Table, clock: &prova_clock::Clock) -> mlua::Result<()> {
    // prova.infra(msg) — fail this node for a cause in the environment, not the code under proof (a
    // build tool that cannot read the workspace, a toolchain that cannot run). The node is `failed` as
    // ever; its JSON event also says `cause = "infra"` and the line, BY VALUE, so a gate never reads
    // prova's words to tell an infra red from a real one (E m/11669, L m/11668). Only this call sets
    // it: a proof's own error() or a failed assertion is never infra. `opts.kind` names the infra's kind by value
    // (`"never-ran"`, junit.verify's cases its deputy could not execute; L m/34449), so a gate tells kinds apart
    // without reading the line.
    prova.set(
        "infra",
        lua.create_function(|_, (msg, opts): (String, Option<mlua::Table>)| -> mlua::Result<()> {
            let kind = match &opts {
                Some(o) => o.get::<Option<String>>("kind")?,
                None => None,
            };
            Err(mlua::Error::external(InfraCause(msg, kind)))
        })?,
    )?;
    // prova.timed_out(err): the bound that passed, when a caught error is a wait's timeout, by its type.
    prova.set(
        "timed_out",
        lua.create_function(|_, err: Value| {
            Ok(match &err {
                Value::Error(e) => crate::timed_out::bound_of(e),
                _ => None,
            })
        })?,
    )?;
    // prova.seconds(bound) — a bound in seconds by the one duration grammar every timeout rides
    // ("250ms", "1.5s", "10m", a bare number), or nil when it isn't one, so a Lua package judges a
    // bound by the same rule the runtime enforces it, never a narrower copy (house rule 2).
    prova.set("seconds", lua.create_function(|_, bound: Value| Ok(seconds(&bound)))?)?;
    // prova.time_left(): what is left of the running row's wall bound, so a wait inside it ends first.
    let clock = clock.clone();
    prova.set("time_left", lua.create_function(move |_, ()| Ok(super::row_bound::time_left(&clock)))?)?;

    prova.set(
        "sleep",
        lua.create_async_function(|_, millis: u64| async move {
            tokio::time::sleep(Duration::from_millis(millis)).await;
            Ok(())
        })?,
    )?;

    // prova.barrier(token, parties, opts?) — block until `parties` participants have arrived, so
    // reaching the far side IS the proof they were in flight at once. The primitive concurrency
    // assertions were missing: `sleep` measures timing luck (it fails on a loaded host and PASSES
    // when a serialized system happens to overlap anyway), and the locks serialize, which is the
    // opposite. See crate::barrier.
    //
    // ASYNC, and that is load-bearing rather than stylistic. A worker drives many Lua coroutines
    // cooperatively on one current-thread runtime, so a barrier that blocked the thread would
    // starve the very sibling it waits for and deadlock itself — measured, on the first draft.
    // Awaiting between polls yields the worker, letting the other participants run and arrive.
    prova.set(
        "barrier",
        lua.create_async_function(|_, (token, parties, opts): (String, u64, Option<Table>)| async move {
            if let Some(o) = &opts {
                crate::opts::reject_unknown(o, crate::stub_opts::BARRIER_OPTS, "prova.barrier")?;
            }
            let timeout = opts
                .as_ref()
                .map(|o| o.get::<Option<String>>("timeout"))
                .transpose()?
                .flatten()
                .map(|s| {
                    crate::model::require_duration("prova.barrier", "timeout", &s).map_err(mlua::Error::RuntimeError)
                })
                .transpose()?
                .unwrap_or(crate::barrier::DEFAULT_TIMEOUT);
            let inside = crate::barrier::join(&token, parties).map_err(mlua::Error::RuntimeError)?;
            let position = inside.position;

            let started = std::time::Instant::now();
            // Dropped mid-wait (this test cancelled at its own timeout), `inside` takes its arrival back.
            while !inside.met() {
                if started.elapsed() >= timeout {
                    return match inside.give_up() {
                        None => Ok(position),
                        Some(arrived) => Err(crate::timed_out::timeout(crate::barrier::timeout_message(
                            &token,
                            parties,
                            arrived,
                            started.elapsed(),
                        ))),
                    };
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(position)
        })?,
    )?;

    install_retry(lua, prova)?;
    Ok(())
}

/// Typed resource constructors, named by the ACCESS MODE they take on a token: `writes` is an
/// exclusive (writer) hold, `reads` a concurrent (reader) one. Both accept a bare token *or* an
/// existing ref, so either can re-mode what the other made (`prova.reads(prova.port(5432))`).
/// `port` is exclusive — a listener is a writer of its port — and `reads` can widen it.
fn install_resources(lua: &Lua, prova: &Table) -> mlua::Result<()> {
    prova.set(
        "port",
        lua.create_function(|lua, (number, opts): (u64, Option<Table>)| {
            let machine = parse_lock_scope(&opts)?;
            lua.create_userdata(ResourceRef {
                token: format!("port:{number}"),
                shared: false,
                // A listener binds a HOST port, so the honest default scope is the machine:
                // two provas at one home already collide on :8080, and so do two homes.
                machine: machine.unwrap_or(true),
            })
        })?,
    )?;
    prova.set(
        "writes",
        lua.create_function(|lua, (v, opts): (Value, Option<Table>)| {
            let machine = parse_lock_scope(&opts)?;
            resource_ref(lua, v, false, machine)
        })?,
    )?;
    prova.set(
        "reads",
        lua.create_function(|lua, (v, opts): (Value, Option<Table>)| {
            let machine = parse_lock_scope(&opts)?;
            resource_ref(lua, v, true, machine)
        })?,
    )?;
    // The pre-`reads`/`writes` spellings, kept working but deliberately unadvertised: `resource` ==
    // `writes`, `shared` == `reads`. Their stubs are `---@deprecated`, which keeps an existing suite
    // resolving in the IDE while hiding them from `prova.help` — so nothing points a new author at
    // them, and no one's tests break the day they upgrade.
    prova.set("resource", lua.create_function(|lua, v: Value| resource_ref(lua, v, false, None))?)?;
    prova.set("shared", lua.create_function(|lua, v: Value| resource_ref(lua, v, true, None))?)?;
    Ok(())
}

/// The run's own facts, published for proofs to read: `prova.ports`, `prova.root`/`home`,
/// `prova.bin`, `prova.version`, and the `prova.help` surface.
fn install_run_facts(lua: &Lua, prova: &Table, config: &RunConfig) -> mlua::Result<()> {
    // The host port mode, readable by topology/plugin authors as `prova.ports` (`"auto"` | `"fixed"`).
    // `prova.containerized` consults it to upgrade random ports to fixed bindings under `--fixed`; a
    // recipe with an advertised listener (Kafka) reads it to emit the right listener address.
    prova.set("ports", config.ports.as_str())?;

    // Where the project is (`RunConfig::with_project`) — so a repo-local plugin can say
    // `prova.root .. "/target/debug/miniond"` instead of hardcoding an absolute path or trusting the
    // process cwd. `prova.root` and `prova.home` are synonyms for the project ROOT. Absent (nil) when
    // there is no manifest, e.g. a bare `prova <file>` run.
    if let Some(dir) = &config.project_dir {
        // /-normalized like every path-PRODUCING API (fs.tempdir, fs.glob, plugin.dir): discovery
        // canonicalizes, which on Windows grows the `\\?\` prefix, and a raw root breaks prefix
        // arithmetic against the normalized outputs (`hit:sub(#prova.root + 2)` over fs.glob).
        // `prova.bin` deliberately stays OS-native — it is used in command position, not as data.
        let dir = crate::modules::emit_path(dir);
        prova.set("root", dir.as_str())?;
        prova.set("home", dir.as_str())?;
    }

    // The prova binary running this suite (`RunConfig::with_prova_bin`), so a proof that drives prova
    // recursively names the build under test instead of whatever `PATH` resolves. Same argument as
    // `prova.root` one field up — anchor on what the runtime knows rather than trusting ambient
    // process state — applied to the executable instead of the project.
    //
    // What this guarantees is SELF-CONSISTENCY: the nested run is the same build as the run that
    // spawned it. That closes the split-brain case, where the suite runs from `target/` (`cargo xtask
    // test`/`run`) while its nested calls resolve to an installed `~/.cargo/bin/prova` belonging to
    // another checkout. It does NOT make an installed binary be the local build — invoke a stale
    // install and both layers are consistently stale, which is a provisioning problem, not one Lua
    // can see.
    //
    // Absent (nil) when the embedder supplied none; a proof then fails on a nil concat, which is the
    // honest outcome. There is deliberately no `PATH` fallback — a fallback would restore the silent
    // split this exists to remove.
    if let Some(bin) = &config.prova_bin {
        prova.set("bin", bin.to_string_lossy().as_ref())?;
    }

    // `prova.version` — the running version, as `--version` reports it, INCLUDING the `+dev.<sha>`
    // build metadata that marks a non-release build. A proof can therefore assert what it is
    // actually running on, which is the one thing that was missing when a local build and the
    // release it was cut from both claimed 0.11.0 and behaved differently.
    prova.set("version", crate::VERSION)?;

    // `prova.run_id` and `prova.resume` — resume pushdown into conducts, the same shape as
    // `prova.selection` below (docs/plans/resume.md#phase-1b). A deputy stamps its artifact with
    // `prova.run_id`; on a resumed run whose `prova.resume.from` names that stamp, the artifact is
    // this lane's own account over the identical tree (prova refused the resume otherwise), so the
    // deputy may re-run only its failures and `junit.merge` the rest forward. `prova.resume` is nil
    // on every run that is not resuming, so a deputy that ignores it conducts in full.
    if let Some(id) = &config.run_id {
        prova.set("run_id", id.as_str())?;
    }
    if let Some(from) = &config.resumed_from {
        let resume = lua.create_table()?;
        resume.set("from", from.as_str())?;
        prova.set("resume", resume)?;
    }

    // `prova.modules` and `prova.conduct_cache` (docs/plans/module-proofs.md): what a module
    // adapter reads. `prova.modules` is `[modules]` as data: `from` (the adapters) and `reads`
    // (module → its tests' run-time reads), both always present. The cache is the engine's whole
    // contribution to "cache the conduct, never the proof": a key over the adapter's parts and a
    // closure's root-relative bytes, a lookup that `--uncached` bypasses, and filing that a run which
    // may not file refuses, saying why. The adapter decides WHAT to file (only an all-green,
    // unnarrowed account); the engine decides WHERE, and when not at all.
    install_modules(lua, prova, config)?;

    // `prova.selection` — the run's resolved selection, as plain data
    // (docs/design/verifiers.md#selection-pushdown-into-conducts). The engine's whole
    // contribution to pushdown: a deputy's factory reads these axes and translates them to its
    // framework's own filter grammar (the knowledge belongs in the deputy's package, not in a
    // callback protocol); a deputy that ignores the table conducts in full. Every axis is
    // present (possibly empty), so consumers index without nil-guards.
    {
        let sel = &config.selection;
        let t = lua.create_table()?;
        let list = |v: &[String]| -> mlua::Result<Table> {
            let out = lua.create_table()?;
            for (i, s) in v.iter().enumerate() {
                out.set(i + 1, s.as_str())?;
            }
            Ok(out)
        };
        t.set("keywords", list(&sel.keywords)?)?;
        t.set("keyword_excludes", list(&sel.keyword_excludes)?)?;
        t.set("tags", list(&sel.tags)?)?;
        t.set("tag_excludes", list(&sel.tag_excludes)?)?;
        t.set("nodes", list(&sel.nodes)?)?;
        t.set("covering", list(&sel.covering)?)?;
        t.set("lane_tags", list(&sel.lane_tags)?)?;
        t.set("lane_tag_excludes", list(&sel.lane_tag_excludes)?)?;
        t.set("is_empty", sel.is_empty())?;
        prova.set("selection", t)?;
    }

    // `prova.help([filter])` — the API surface, discoverable from inside the environment being
    // driven. Returns DATA (a list of `{name, signature, summary}`), not printed prose, so an agent
    // can filter it and a proof can assert on it. Parsed from the same LuaCATS stubs that ship to
    // the IDE — one source, two sinks. See `help.rs` / docs/design/agent-ergonomics.md §0.
    let help_roots = config.help_roots.clone();
    prova.set(
        "help",
        lua.create_function(move |lua, filter: Option<String>| {
            let all = crate::help::entries_with_packages(help_roots.iter().map(|p| p.as_path()));
            let entries = match filter.as_deref().map(str::trim) {
                Some(n) if !n.is_empty() => crate::help::filter(&all, n),
                _ => all,
            };
            let out = lua.create_table()?;
            for (i, e) in entries.iter().enumerate() {
                let row = lua.create_table()?;
                row.set("name", e.name.as_str())?;
                row.set("signature", e.signature.as_str())?;
                row.set("summary", e.summary.as_str())?;
                if let Some(since) = crate::help::since(&e.name) {
                    row.set("since", since.version.as_str())?;
                    row.set("since_exact", since.exact)?;
                }
                out.set(i + 1, row)?;
            }
            Ok(out)
        })?,
    )?;
    Ok(())
}

/// `runtime.*` — the companion's config DSL — is NOT available in a test/eval/topology state.
/// Accessing ANY member here raises a clear error instead of a baffling nil, because `runtime`
/// configures the environment tests run *in*, and only `prova.lua` loads early enough (with the
/// manifest, before any test) to do that. `load_project_config` overwrites this stub with the
/// working table when it loads the companion. Keeping it off `prova` — the authoring surface — is
/// what makes the boundary self-evident.
fn install_modules(lua: &Lua, prova: &Table, config: &RunConfig) -> mlua::Result<()> {
    let list = |v: &[String]| -> mlua::Result<Table> {
        let out = lua.create_table()?;
        for (i, s) in v.iter().enumerate() {
            out.set(i + 1, s.as_str())?;
        }
        Ok(out)
    };
    let modules = lua.create_table()?;
    modules.set("from", list(&config.build_modules.from)?)?;
    let reads = lua.create_table()?;
    for (name, paths) in &config.build_modules.reads {
        reads.set(name.as_str(), list(paths)?)?;
    }
    modules.set("reads", reads)?;
    // each module's proofs directory → its module dir; `t.module` reads it.
    let of = lua.create_table()?;
    for (proofs, dir) in &config.module_dirs {
        let proofs = proofs.canonicalize().unwrap_or_else(|_| proofs.clone());
        of.set(crate::modules::emit_path(&proofs), dir.as_str())?;
    }
    modules.set("of", of)?;
    prova.set("modules", modules)?;

    let cache = lua.create_table()?;
    let root = config.project_dir.clone();
    cache.set(
        "key",
        lua.create_function(move |_, (parts, paths): (Vec<String>, Vec<String>)| {
            let Some(root) = &root else {
                return Err(mlua::Error::RuntimeError(
                    "prova.conduct_cache.key: a key is root-relative, and this run has no package root".into(),
                ));
            };
            Ok(crate::conduct_cache::key(&parts, &paths, root))
        })?,
    )?;
    let store = config.conduct_cache.clone();
    cache.set(
        "lookup",
        lua.create_function(move |lua, key: String| {
            let Some((filed, dir)) = store.as_ref().and_then(|c| c.lookup(&key)) else {
                return Ok(Value::Nil);
            };
            let t = lua.create_table()?;
            t.set("run_id", filed.run_id)?;
            t.set("at", filed.at)?;
            let files = lua.create_table()?;
            for (name, file) in filed.files {
                files.set(name, crate::modules::emit_path(&dir.join(file)))?;
            }
            t.set("files", files)?;
            Ok(Value::Table(t))
        })?,
    )?;
    let store = config.conduct_cache.clone();
    let run_id = config.run_id.clone();
    cache.set(
        "file",
        lua.create_function(move |_, (key, files): (String, std::collections::BTreeMap<String, String>)| {
            let Some(store) = &store else {
                return Err(mlua::Error::RuntimeError(
                    "prova.conduct_cache.file: this run has no package home, so no store to file into".into(),
                ));
            };
            let files = files.into_iter().map(|(k, v)| (k, std::path::PathBuf::from(v))).collect();
            // A run that may not file says so first, whatever else it lacks.
            let run_id = match (&store.unfileable, &run_id) {
                (Some(_), _) => "",
                (None, Some(id)) => id.as_str(),
                (None, None) => {
                    return Err(mlua::Error::RuntimeError(
                        "prova.conduct_cache.file: this run is not journaled (no VCS tree, or a narrowed selection), \
                         so it has no id to name as the conduct's origin and files nothing"
                            .into(),
                    ));
                }
            };
            store
                .file(&key, &files, run_id)
                .map(|dir| crate::modules::emit_path(&dir))
                .map_err(|e| mlua::Error::RuntimeError(format!("prova.conduct_cache.file: {e}")))
        })?,
    )?;
    cache.set("fresh", config.conduct_cache.as_ref().is_some_and(|c| c.fresh))?;
    prova.set("conduct_cache", cache)?;
    Ok(())
}

fn install_runtime_stub(lua: &Lua) -> mlua::Result<()> {
    let stub = lua.create_table()?;
    let mt = lua.create_table()?;
    mt.set(
        "__index",
        lua.create_function(|_, (_t, key): (Table, String)| {
            Err::<mlua::Value, _>(mlua::Error::RuntimeError(format!(
                "runtime.{key} is only available in prova.lua (the project companion), not in a \
                     test — the runtime config DSL loads with the manifest, before any test runs"
            )))
        })?,
    )?;
    stub.set_metatable(Some(mt))?;
    lua.globals().set("runtime", stub)?;
    Ok(())
}

/// `suite.config{ name?, requires? }` — configure the current suite (used in a `suite.lua`
/// setup file). `requires` gates the whole suite: it folds into the root node so every test
/// inherits it, and an unmet capability skips all the suite's files cleanly (skip, not fail).
/// `spec` is deliberately NOT accepted here: spec flags are test-level only — a suite-wide
/// flag recreates the graduation ceremony the revised design removed (api-freeze §5).
fn install_suite_config(lua: &Lua, col: &SharedCollector) -> mlua::Result<()> {
    let col = col.clone();
    let suite = lua.create_table()?;
    suite.set(
        "config",
        lua.create_function(move |_, opts: Table| {
            let mut c = col.borrow_mut();
            if let Some(name) = opts.get::<Option<String>>("name")? {
                c.nodes[0].name = name;
            }
            if let Some(reqs) = opts.get::<Option<Vec<String>>>("requires")? {
                c.nodes[0].opts.requires.extend(reqs);
            }
            // `switch` gates the whole suite as an opt-in class: it folds into the root node,
            // so every test inherits it and the suite is off unless the class is thrown
            // (docs/design/manifest.md#switches-not-env-capabilities).
            if let Some(s) = opts.get::<Option<String>>("switch")? {
                if s.trim().is_empty() {
                    return Err(mlua::Error::RuntimeError(
                        "switch takes the opt-in class's name — `switch = \"ut\"`".into(),
                    ));
                }
                c.nodes[0].opts.switch = Some(s);
            }
            if !matches!(opts.get::<Value>("promises")?, Value::Nil) {
                return Err(mlua::Error::RuntimeError(
                    "promises is test-level only — flag each open test, not the suite".into(),
                ));
            }
            if !matches!(opts.get::<Value>("proves")?, Value::Nil) {
                return Err(mlua::Error::RuntimeError(
                    "proves is test-level only — annotate each test, not the suite".into(),
                ));
            }
            // The widest silent drop of all: a key ignored here mis-configures every file in
            // the suite. `promises`/`proves` are refused above with their own teaching, so by
            // here the only remaining keys are the accepted three or a mistake.
            super::collect::reject_unknown_opts(&opts, crate::stub_opts::SUITE_CONFIG, "suite.config")?;
            Ok(())
        })?,
    )?;
    lua.globals().set("suite", suite)?;
    Ok(())
}

/// `prova.fixture(name, scope, factory, { identity = { command = …, inputs = { … } } })` — the
/// author's assertion that two conducts are the same question
/// (docs/design/agent-ergonomics.md#dedupe-identical-deputy-conducts).
///
/// Both halves are required, and the requirement is the safety property: a command with no inputs
/// cannot notice the tree changing, and inputs with no command would collapse two DIFFERENT tools
/// over one tree — handing one tool's verdict to the other's readers, which is a far worse failure
/// than paying for the conduct twice. Unknown keys are refused for the reason the DSL refuses them
/// anywhere (agent-ergonomics.md#unknown-test-opts-silently-ignored): a dropped option reads as
/// configured, and here it would silently mean "no sharing at all".
fn parse_identity(
    name: &str,
    scope: ScopeKind,
    opts: &Value,
) -> mlua::Result<Option<crate::engine::fixtures::IdentitySpec>> {
    let table = match opts {
        Value::Nil => return Ok(None),
        Value::Table(t) => t,
        other => {
            return Err(mlua::Error::RuntimeError(format!(
                "fixture {name:?}: the 4th argument is an options table, got {}",
                other.type_name()
            )))
        }
    };
    crate::engine::collect::reject_unknown_opts(table, crate::stub_opts::FIXTURE_OPTS, &format!("fixture {name:?}"))?;
    let Some(spec) = table.get::<Option<mlua::Table>>("identity")? else {
        return Ok(None);
    };
    crate::engine::collect::reject_unknown_opts(
        &spec,
        crate::stub_opts::CONDUCT_IDENTITY,
        &format!("fixture {name:?} identity"),
    )?;
    if scope != ScopeKind::Run {
        return Err(mlua::Error::RuntimeError(format!(
            "fixture {name:?}: `identity` is Scope.Run's — it shares one EXECUTION across the run, \
             and a narrower scope already re-conducts per test/file/suite by definition"
        )));
    }
    let command: String = spec.get::<Option<String>>("command")?.ok_or_else(|| {
        mlua::Error::RuntimeError(format!(
            "fixture {name:?} identity: `command` is required — it is what makes two identities the \
             SAME QUESTION rather than merely two conducts over one tree"
        ))
    })?;
    let inputs: Vec<String> = spec.get::<Option<Vec<String>>>("inputs")?.unwrap_or_default();
    if inputs.is_empty() {
        return Err(mlua::Error::RuntimeError(format!(
            "fixture {name:?} identity: `inputs` is required — without the files whose contents \
             change the answer, an identity cannot notice the tree changing"
        )));
    }
    Ok(Some(crate::engine::fixtures::IdentitySpec { command, inputs }))
}

/// The injection contract, installed LAST so none of prova's own setup writes pass through the
/// gate. The bundled modules are moved out of raw `_G` into (a) the canonical first-party surface
/// `prova.*` and (b) the `prova.namespaces` registry that `require` resolves. Ambient globals are
/// then whatever `[globals] inject` names — the core authoring globals `prova`/`Scope` always, other
/// modules only when injected, plus any injected PLUGINS (loaded eagerly, bound as bare globals,
/// NOT joined to `prova.*`). Moving names out of raw `_G` is what makes `__newindex` fire on
/// assignment at all; `__index` serves only the injected set, so a non-injected name reads as `nil`
/// (yet stays reachable as `prova.<name>` / `require("<name>")`) and is free for the user to assign.
fn install_injection(lua: &Lua, config: &RunConfig) -> mlua::Result<()> {
    let prova_tbl: Table = lua.globals().raw_get("prova")?;
    let all = lua.create_table()?; // name -> module, for require (bundled)
    let injected = lua.create_table()?; // name -> module, what ambient reads see
                                        // Names that raise on assignment: the injected set. `prova`/`Scope` are always injected.
    let mut injected_names: Vec<String> = vec!["prova".into(), "Scope".into()];

    for name in crate::RESERVED_NAMESPACES {
        let v: Value = lua.globals().raw_get(*name)?;
        if v.is_nil() {
            continue; // reserved but unshipped — nothing to serve
        }
        all.set(*name, v.clone())?;
        // First-party canonical surface: every bundled module under `prova.*` (not prova/Scope
        // themselves — those are the root, not fields of it).
        if *name != "prova" && *name != "Scope" {
            prova_tbl.set(*name, v.clone())?;
        }
        let inject_it = *name == "prova" || *name == "Scope" || config.globals_inject.iter().any(|e| e == name);
        if inject_it {
            injected.set(*name, v.clone())?;
            if *name != "prova" && *name != "Scope" {
                injected_names.push((*name).to_string());
            }
        }
        lua.globals().raw_set(*name, Value::Nil)?;
    }
    lua.set_named_registry_value("prova.namespaces", all)?;

    // Injected PLUGINS: a name in the inject list that is not a bundled module is a declared
    // plugin. Eagerly `require` it (the searcher is already installed above) and bind it as a bare
    // unqualified global. Plugins do NOT join `prova.*` — a third party does not share prova's
    // namespace.
    let require: mlua::Function = lua.globals().get("require")?;
    for name in &config.globals_inject {
        if crate::is_injectable_module(name) {
            continue; // a bundled module, handled above
        }
        let m: Value = require.call(name.clone())?;
        injected.set(name.as_str(), m)?;
        injected_names.push(name.clone());
    }

    let mt = lua.create_table()?;
    mt.set("__index", injected)?;
    mt.set(
        "__newindex",
        lua.create_function(move |_, (t, k, v): (Table, Value, Value)| {
            if let Value::String(s) = &k {
                let name = s.to_string_lossy();
                let name: &str = &name;
                if injected_names.iter().any(|n| n.as_str() == name) {
                    return Err(mlua::Error::RuntimeError(format!(
                        "cannot assign to '{name}' — it is an injected prova namespace; use a \
                             local, or drop it from [globals] inject"
                    )));
                }
            }
            t.raw_set(k, v)?;
            Ok(())
        })?,
    )?;
    lua.globals().set_metatable(Some(mt))?;
    Ok(())
}

/// The console a suite writes to, one masking writer per stream for the whole run. A partial line is
/// held across write calls until its newline, so a secret written in pieces on one line is masked
/// whole. Held text is flushed at each row's end ([`flush_console`]) and when the run's Lua drops.
pub(crate) struct HeldConsole {
    out: RefCell<crate::console::Masked<std::io::Stdout>>,
    err: RefCell<crate::console::Masked<std::io::Stderr>>,
}

/// Write what a suite left held on a line without its newline: at a row's end, so a row's output
/// stays with its row.
pub(super) fn flush_console(lua: &Lua) {
    use std::io::Write as _;
    if let Some(held) = lua.app_data_ref::<Rc<HeldConsole>>() {
        drop(held.out.borrow_mut().flush());
        drop(held.err.borrow_mut().flush());
    }
}

/// A suite's own output, masked (docs/design/gate-signals.md#console-is-redacted): `print`, `io.write`, and the
/// `io.stdout` and `io.stderr` handles write through [`HeldConsole`]: each line masked whole, a partial line held
/// across calls until its newline. `print` keeps Lua's shape: its arguments through `tostring`, joined by tabs, then a newline.
///
/// Under a machine report (`to_stderr`, `RunConfig::print_to_stderr`), what would go to stdout goes to stderr
/// instead (E, 2026-11-19): stdout is the report's alone. Under `--format json` it is one JSON event per line,
/// and a suite's print there (substrate's "workspace conduct: …") made a strict reader refuse the whole verdict.
/// A child a suite spawns never inherits stdout (shell pipes it), and one that would is refused by name
/// (D m/19762): os.execute, and io.popen in a write mode (its "r" mode pipes the child's stdout to the suite).
///
/// The handles are stand-ins, not files: they `write`, `flush`, `setvbuf` and `close` (a no-op). `io.output()`
/// hands back the masked handle in use; a file it is given by name or handle is Lua's own.
fn install_masked_output(lua: &Lua, to_stderr: bool) -> mlua::Result<()> {
    let held = Rc::new(HeldConsole {
        out: RefCell::new(crate::console::stdout()),
        err: RefCell::new(crate::console::stderr()),
    });
    lua.set_app_data(held.clone());
    let write = lua.create_function(move |_, (to_err, text): (bool, mlua::String)| {
        use std::io::Write as _;
        let text = text.to_string_lossy();
        // Whole lines are masked and written now; a partial line waits in the stream's writer. A write's
        // error is dropped on purpose: a suite printing into a closed pipe is silent, and prova's own
        // output, which writes next through `outln!`, panics for exit 141 as `println!` does.
        if to_err || to_stderr {
            drop(held.err.borrow_mut().write_all(text.as_bytes()));
        } else {
            drop(held.out.borrow_mut().write_all(text.as_bytes()));
        }
        Ok(())
    })?;
    let chunk: mlua::Function = lua
        .load(
            r##"local write, to_stderr = ...
local real_output, real_close = io.output, io.close
local function joined(sep, ...)
  local n, parts = select("#", ...), {}
  for i = 1, n do parts[i] = tostring((select(i, ...))) end
  return table.concat(parts, sep)
end
local function handle(to_err, name)
  local h = {}
  -- One call is one write: its arguments are checked, then joined.
  function h:write(...)
    local parts = {}
    for i = 1, select("#", ...) do
      local v = select(i, ...)
      if type(v) ~= "string" and type(v) ~= "number" then
        error("bad argument #" .. i .. " to 'write' (string expected, got " .. type(v) .. ")", 2)
      end
      parts[i] = tostring(v)
    end
    write(to_err, table.concat(parts))
    return self
  end
  function h:flush() return self end
  function h:setvbuf() return true end
  function h:close() return true end
  function h:lines() error(name .. " is write-only", 2) end
  function h:read() error(name .. " is write-only", 2) end
  return setmetatable(h, { __tostring = function() return "file (" .. name .. ")" end, __name = "FILE*" })
end
local stdout, stderr = handle(false, "stdout"), handle(true, "stderr")
print = function(...) write(false, joined("\t", ...) .. "\n") end
io.stdout, io.stderr = stdout, stderr
-- The default output is a masked handle too: io.output() hands it back, and io.output(io.stdout) or
-- io.output(io.stderr) choose between them. A file named or opened is not the console, so it is Lua's.
local current = to_stderr and stderr or stdout
io.output = function(f)
  if f == nil then return current end
  if f == stdout or f == stderr then current = f else current = real_output(f) end
  return current
end
io.write = function(...) return current:write(...) end
io.close = function(f)
  f = f or current
  if f == stdout or f == stderr then return true end
  return real_close(f)
end
if to_stderr then
  local refuse = "under --format json or tap a child would write into the report: use prova's shell module (shell.run)"
  os.execute = function() error("os.execute: " .. refuse, 2) end
  local popen = io.popen
  io.popen = function(cmd, mode)
    if mode ~= nil and not tostring(mode):find("^r") then error("io.popen in mode " .. tostring(mode) .. ": " .. refuse, 2) end
    return popen(cmd, mode)
  end
end"##,
        )
        .set_name("=prova:masked-output")
        .into_function()?;
    chunk.call::<()>((write, to_stderr))
}

pub(super) fn build_lua(root_name: String, config: &RunConfig) -> mlua::Result<(Lua, SharedCollector)> {
    let col: SharedCollector = Rc::new(RefCell::new(Collector::new(root_name)));
    col.borrow_mut().package_dirs = config
        .package_namespaces
        .iter()
        .filter_map(|(name, dir)| std::fs::canonicalize(dir).ok().map(|d| (name.clone(), d)))
        .collect();
    let lua = Lua::new();
    install_os_env(&lua)?;
    install_masked_output(&lua, config.print_to_stderr)?;

    let prova = lua.create_table()?;
    install_registration(&lua, &prova, &col)?;
    install_fixtures(&lua, &prova, &col)?;
    install_remind(&lua, &prova, &col)?;
    install_capacity_hold(&lua, &prova, &col)?;
    install_utilities(&lua, &prova, config.clock())?;
    install_resources(&lua, &prova)?;
    install_run_facts(&lua, &prova, config)?;
    lua.globals().set("prova", prova)?;

    install_runtime_stub(&lua)?;
    // The typed fixture-scope constants: `Scope.Test` / `Scope.Flow` / `Scope.File` / `Scope.Suite`.
    lua.globals().set("Scope", make_scope_global(&lua)?)?;
    install_suite_config(&lua, &col)?;

    // First-party capability modules (`shell`, `fs`) as their own injected globals.
    crate::modules::install(
        &lua,
        config.progress(),
        (config.deputed_registry.clone(), config.accounts_read.clone()),
        config.measurement_registry.clone(),
        config.report_registry.clone(),
        config.report_custody.clone(),
    )?;

    // The run's one clock, for a module that bounds or stamps a wait (`watch`): never a direct read.
    lua.set_app_data(config.clock().clone());
    // A render module notes a local render into the run's account through this (engine.rs).
    lua.set_app_data(crate::engine::LocalRenders(config.local_render_registry().clone()));
    // Host-provided plugin modules (e.g. `archetect`), installed into every Lua state.
    for install in &config.modules {
        install(&lua)?;
    }

    // Wire `require` to resolve Lua plugins (bundled + manifest + disk). Installed last so a plugin
    // loaded via `require` sees every primitive global it composes.
    //
    // Search roots are exactly what the embedder declared (`with_package_root`) — the engine adds
    // none of its own. It used to join `<project_root>/.prova/plugins` here, which meant the answer
    // to "where do plugins come from?" was split between this file and the manifest. The CLI now
    // passes the manifest's `[run] package_root` (already absolutised against the project root), so
    // the manifest is the single, readable source of truth and the engine has no layout opinion.
    crate::packages::install(&lua, &config.package_roots, &config.named_packages, &config.package_namespaces)?;
    install_injection(&lua, config)?;

    Ok((lua, col))
}

pub(super) struct GroupBuilder {
    col: SharedCollector,
    ix: NodeIx,
}

impl UserData for GroupBuilder {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("test", |lua, this, (name, a, b): (String, Value, Value)| {
            let line = caller_line(lua, &this.col);
            let ix = register_test(&this.col, this.ix, name, a, b, None, line)?;
            lua.create_userdata(UnitHandle { ix })
        });

        methods.add_method("test_each", |lua, this, (name, cases, factory): (String, Table, Function)| {
            register_test_each(lua, &this.col, this.ix, name, cases, factory)
        });

        methods.add_method("group", |lua, this, (name, a, b): (String, Value, Value)| {
            let ix = register_group(lua, &this.col, this.ix, name, a, b)?;
            lua.create_userdata(UnitHandle { ix })
        });

        methods.add_method("flow", |lua, this, (name, a, b): (String, Value, Value)| {
            let ix = register_flow(lua, &this.col, this.ix, name, a, b)?;
            lua.create_userdata(UnitHandle { ix })
        });

        // Label-only subgrouping: structurally a nested group whose builder body nests explicitly
        // via `g:test`/etc. (inside a group you use the builder, so no ambient stack is needed here).
        methods.add_method("describe", |lua, this, (label, body): (String, Function)| {
            register_group(lua, &this.col, this.ix, label, Value::Function(body), Value::Nil)?;
            Ok(())
        });
    }
}

/// The line of the innermost Lua stack frame that lives in the file currently being collected —
/// i.e. the call site of the `prova.test`/`group`/`flow`/`step` declaration executing right now.
///
/// Chunks are loaded with `set_name("@<file path>")` (see `file_chunk_name`), so a frame belongs
/// to the current file exactly when its debug source — prefix stripped — equals the collector's
/// `file_paths[current_file]`. Walking until that match (rather than taking the innermost Lua
/// frame) attributes a declaration made *through a helper* to the test file's call site, not the
/// helper's body. `None` when nothing matches (an `eval` snippet, a topology chunk, or a
/// declaration driven entirely from foreign code).
///
/// The same walk attributes the declaration to a dependency package: when the innermost Lua frame
/// lies under a package's root, that package made it (a standards package's `check {}`), and its
/// canonical name is left in `declaring_package` for the `add` that registers the node.
pub(super) fn caller_line(lua: &Lua, col: &SharedCollector) -> Option<u32> {
    let expect: Option<String> = {
        let c = col.borrow();
        c.file_paths.get(c.current_file).filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_string_lossy().into_owned())
    };
    let mut innermost = true;
    for level in 0..=16 {
        let frame = lua.inspect_stack(level, |d| {
            let src = d.source().source.map(|s| s.into_owned());
            (src, d.current_line())
        })?; // past the top of the stack — no matching frame
        let (Some(src), Some(line)) = frame else {
            continue; // a C frame, or a frame with no line info
        };
        // Strip Lua's chunk-name prefixes: '@' marks a file source (ours), '=' a synthetic one.
        let src = src.strip_prefix(['@', '=']).unwrap_or(&src);
        if innermost {
            innermost = false;
            let mut c = col.borrow_mut();
            c.declaring_package = declaring_package(&c.package_dirs, src);
        }
        match &expect {
            Some(e) if src == e => return Some(line as u32),
            Some(_) => continue,
            None => return Some(line as u32), // no file to match — take the innermost Lua frame
        }
    }
    None
}

/// The dependency package whose root holds `src` (a chunk's file path), by canonical name. Paths
/// compare canonicalized, so a package reached through a symlinked cache still matches.
fn declaring_package(package_dirs: &[(String, std::path::PathBuf)], src: &str) -> Option<String> {
    if package_dirs.is_empty() {
        return None;
    }
    let src = std::fs::canonicalize(src).ok()?;
    package_dirs.iter().find(|(_, dir)| src.starts_with(dir)).map(|(name, _)| name.clone())
}

/// Register a leaf `test`/`step` node under `parent`; returns its arena index (the unit handle id).
/// `case` is the `test_each` case value (`None` for an ordinary test); `line` is the declaration
/// call site (see `caller_line`), shared across every case of a `test_each`.
pub(super) fn register_test(
    col: &SharedCollector,
    parent: NodeIx,
    name: String,
    a: Value,
    b: Value,
    case: Option<Value>,
    line: Option<u32>,
) -> mlua::Result<NodeIx> {
    let (opts, body, falsifier) = split_opts_body(a, b, "test", &name)?;
    Ok(col.borrow_mut().add(
        parent,
        Node {
            name,
            kind: NodeKind::Test,
            falsifier,
            params: Params::default(),
            opts,
            children: vec![],
            body: Some(body),
            case,
            file: 0,
            line,
            package: None,
        },
    ))
}

/// Register one `test` per entry in `cases` (a 1-based sequence of case tables), all sharing the
/// same `factory` body. Each generated test carries its own case (delivered as the body's second
/// argument and as `t.case`), and its name is `name_template` with `{key}` placeholders filled from
/// the case. Returns a sequence of the generated unit handles (usable in `depends_on`).
pub(super) fn register_test_each(
    lua: &Lua,
    col: &SharedCollector,
    parent: NodeIx,
    name_template: String,
    cases: Table,
    factory: Function,
) -> mlua::Result<Table> {
    let line = caller_line(lua, col); // the one test_each call site, shared by every case
    let handles = lua.create_table()?;
    for i in 1..=cases.raw_len() {
        let case: Value = cases.get(i)?;
        let name = render_case_name(&name_template, &case)?;
        let ix = register_test(col, parent, name, Value::Function(factory.clone()), Value::Nil, Some(case), line)?;
        handles.push(lua.create_userdata(UnitHandle { ix })?)?;
    }
    Ok(handles)
}

/// Fill `{key}` placeholders in a `test_each` name template from the case table. An unknown key (or a
/// non-table case) leaves the `{key}` literal in place rather than failing — the name is cosmetic.
pub(super) fn render_case_name(template: &str, case: &Value) -> mlua::Result<String> {
    let tbl = match case {
        Value::Table(t) => Some(t.clone()),
        _ => None,
    };
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let key = &after[..close];
                let replaced = match &tbl {
                    Some(t) => match t.get::<Value>(key)? {
                        Value::Nil => format!("{{{key}}}"),
                        other => value_to_string(&other),
                    },
                    None => format!("{{{key}}}"),
                };
                out.push_str(&replaced);
                rest = &after[close + 1..];
            }
            None => {
                // Unbalanced brace: emit the rest verbatim.
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// A scalar Lua value rendered for a test name. Non-scalars (tables/functions) are unlikely in a name
/// placeholder; render them as `?` rather than erroring.
pub(super) fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string_lossy().to_string(),
        Value::Integer(i) => i.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Nil => String::new(),
        _ => "?".to_string(),
    }
}

/// Register a `group` node under `parent` and run its builder body to collect child units.
/// Accepts `(name, body)` or `(name, opts, body)`; `opts.depends_on` gates the whole group.
pub(super) fn register_group(
    lua: &Lua,
    col: &SharedCollector,
    parent: NodeIx,
    name: String,
    a: Value,
    b: Value,
) -> mlua::Result<NodeIx> {
    let (opts, body, falsifier) = split_opts_body(a, b, "group", &name)?;
    reject_falsifier(falsifier, "group")?;
    let line = caller_line(lua, col);
    let gix = col.borrow_mut().add(
        parent,
        Node {
            name,
            kind: NodeKind::Group,
            params: Params::default(),
            opts,
            children: vec![],
            body: None,
            falsifier: None,
            case: None,
            file: 0,
            line,
            package: None,
        },
    );
    let gb = lua.create_userdata(GroupBuilder { col: col.clone(), ix: gix })?;
    col.borrow_mut().builder_depth += 1;
    let ran = body.call::<()>(gb);
    col.borrow_mut().builder_depth -= 1;
    ran?;
    let c = col.borrow();
    if c.nodes[gix].children.is_empty() {
        return Err(mlua::Error::RuntimeError(format!(
            "group {:?} declared no children — declare them on the builder argument \
             (`function(g) g:test(name, fn) end`)",
            c.nodes[gix].name
        )));
    }
    drop(c);
    Ok(gix)
}

/// Register a `describe` labeling group under the current ambient parent, then run its body with
/// that group pushed on the parent stack so **bare** `prova.test`/`test_each`/`group`/`flow` inside
/// the body nest under the label (dynamic scoping). Structurally a group — labeling only, no new
/// fixture scope. The stack is popped even if the body errors, so one bad `describe` can't corrupt
/// the ambient parent for the rest of the file.
pub(super) fn register_describe(lua: &Lua, col: &SharedCollector, label: String, body: Function) -> mlua::Result<()> {
    let line = caller_line(lua, col);
    let ix = {
        let mut c = col.borrow_mut();
        let parent = c.current_parent();
        c.add(
            parent,
            Node {
                name: label,
                kind: NodeKind::Group,
                params: Params::default(),
                opts: UnitOpts::default(),
                children: vec![],
                body: None,
                falsifier: None,
                case: None,
                file: 0,
                line,
                package: None,
            },
        )
    };
    col.borrow_mut().parent_stack.push(ix);
    let result = body.call::<()>(());
    col.borrow_mut().parent_stack.pop();
    result
}

/// Register a `flow` node under `parent` and run its builder body to collect the ordered steps.
/// Accepts `(name, body)` or `(name, opts, body)`. The body runs once at collection time; its
/// closures share upvalues (the flow's context bag), so `local x` captured across steps is
/// genuinely shared state — the flow's one blessed way to carry built-up context, which a `group`
/// structurally cannot express.
pub(super) fn register_flow(
    lua: &Lua,
    col: &SharedCollector,
    parent: NodeIx,
    name: String,
    a: Value,
    b: Value,
) -> mlua::Result<NodeIx> {
    let (opts, body, falsifier) = split_opts_body(a, b, "flow", &name)?;
    reject_falsifier(falsifier, "flow")?;
    let line = caller_line(lua, col);
    let fix = col.borrow_mut().add(
        parent,
        Node {
            name,
            kind: NodeKind::Flow,
            params: Params::default(),
            opts,
            children: vec![],
            body: None,
            falsifier: None,
            case: None,
            file: 0,
            line,
            package: None,
        },
    );
    let fb = lua.create_userdata(FlowBuilder { col: col.clone(), ix: fix })?;
    col.borrow_mut().builder_depth += 1;
    let ran = body.call::<()>(fb);
    col.borrow_mut().builder_depth -= 1;
    ran?;
    let c = col.borrow();
    if c.nodes[fix].children.is_empty() {
        return Err(mlua::Error::RuntimeError(format!(
            "flow {:?} declared no steps — declare them on the builder argument \
             (`function(flow) flow:step(name, fn) end`)",
            c.nodes[fix].name
        )));
    }
    drop(c);
    Ok(fix)
}

/// Builds a flow's ordered steps. Only exposes `step` — no nested groups, no unordered children —
/// because a flow's contract is *sequence*. Shared context is carried by closure upvalues, so the
/// builder needs no state-bag method.
pub(super) struct FlowBuilder {
    col: SharedCollector,
    ix: NodeIx,
}

impl UserData for FlowBuilder {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("step", |lua, this, (name, a, b): (String, Value, Value)| {
            let (opts, body, falsifier) = split_opts_body(a, b, "flow(…):step", &name)?;
            let line = caller_line(lua, &this.col);
            this.col.borrow_mut().add(
                this.ix,
                Node {
                    name,
                    kind: NodeKind::Test,
                    falsifier,
                    params: Params::default(),
                    opts,
                    children: vec![],
                    body: Some(body),
                    case: None,
                    file: 0,
                    line,
                    package: None,
                },
            );
            Ok(())
        });
    }
}

/// `prova.infra(msg)`'s error: its TYPE is the cause, so a message that merely quotes "infra" (a child
/// prova's output, a re-raised error's text) is never read as one (D m/11771).
#[derive(Debug)]
pub(crate) struct InfraCause(pub(crate) String, pub(crate) Option<String>);

impl std::fmt::Display for InfraCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "infra: {}", self.0)
    }
}

impl std::error::Error for InfraCause {}

/// The infra cause's first line, when `err` is (or was raised through Lua as) `prova.infra`'s error:
/// found by its type down the error's own chain, never in its text, with its kind when it named one.
pub(crate) fn infra_cause(err: &mlua::Error) -> Option<crate::ledger::Infra> {
    // A wait whose subject stalled on the host is infra of its own kind, a timeout still (crate::timed_out).
    if let Some(line) = crate::timed_out::stalled_line(err) {
        return Some(crate::ledger::Infra { line, kind: Some(crate::timed_out::HOST_STALL.to_owned()) });
    }
    match err {
        mlua::Error::ExternalError(e) => e.downcast_ref::<InfraCause>().map(|c| crate::ledger::Infra {
            line: c.0.lines().next().unwrap_or_default().trim().to_owned(),
            kind: c.1.clone(),
        }),
        mlua::Error::CallbackError { cause, .. } => infra_cause(cause),
        mlua::Error::WithContext { cause, .. } => infra_cause(cause),
        _ => None,
    }
}

/// `prova.seconds(bound)`: a bound in seconds by [`crate::model::parse_duration`], the one grammar every
/// timeout rides, or `None` when it isn't one. Not a boundary that drops what it can't read
/// (proofs/quality/durations_test.lua): "is this a bound?" is the question, nil its documented "no",
/// and each caller refuses that by name (prova.cargo's conduct and overrun).
fn seconds(bound: &Value) -> Option<f64> {
    match bound {
        Value::Integer(n) if *n >= 0 => u32::try_from(*n).ok().map(f64::from),
        Value::Number(n) if *n >= 0.0 && n.is_finite() => Some(*n),
        Value::String(s) => match s.to_str() {
            Ok(s) => crate::model::parse_duration(&s).map(|d| d.as_secs_f64()),
            Err(_) => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;

    /// `prova.retry` past its deadline, its closure raising `raised` each try, as Lua would see it.
    async fn retried(raised: fn() -> mlua::Error) -> mlua::Error {
        let lua = Lua::new();
        let prova = lua.create_table().unwrap();
        install_retry(&lua, &prova).unwrap();
        let attempt = lua.create_function(move |_, ()| -> mlua::Result<bool> { Err(raised()) }).unwrap();
        let opts = lua.create_table().unwrap();
        opts.set("timeout", "60ms").unwrap();
        opts.set("every", "10ms").unwrap();
        let retry: Function = prova.get("retry").unwrap();
        retry.call_async::<Value>((attempt, opts)).await.unwrap_err()
    }

    /// A retry whose last attempt stalled on the host ends on that stall, infra of kind host-stall and a timeout
    /// still (metron's gate 5413e5a2be67: `status --data` in state U inside a retry read as the change's red).
    #[tokio::test]
    async fn a_retry_whose_last_attempt_stalled_ends_on_the_hosts_stall() {
        let raised =
            retried(|| crate::timed_out::past_stalled("timeout", "shell.run timed out after 10s, stalled", true)).await;
        assert_eq!(crate::timed_out::bound_of(&raised), Some("timeout"), "a timeout by type: {raised}");
        let infra = infra_cause(&raised).expect("infra by type");
        assert_eq!(infra.kind.as_deref(), Some(crate::timed_out::HOST_STALL));
        assert!(
            raised.to_string().contains("(last error: runtime error: shell.run timed out after 10s, stalled"),
            "{raised}"
        );
    }

    /// Any other last error leaves the retry's deadline a plain timeout, never infra.
    #[tokio::test]
    async fn a_retry_whose_last_attempt_timed_out_plainly_is_no_stall() {
        let raised = retried(|| crate::timed_out::timeout("shell.run timed out after 10s")).await;
        assert_eq!(crate::timed_out::bound_of(&raised), Some("timeout"));
        assert!(infra_cause(&raised).is_none(), "no infra: {raised}");
    }
}
