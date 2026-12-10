//! The `archetect` plugin module for prova: render an archetype **in-process** via archetect-core
//! and expose it to the Lua DSL as `archetect.render{...}`.
//!
//! This is the justifying use case for prova — testing rendered archetypes without a subprocess, so
//! answers pass as data and failures surface as real diagnostics. It lives in its own crate (not
//! `prova-core`) to keep the core domain-agnostic: `prova_archetect::install` is a `prova_core`
//! plugin module the host wires in.
//!
//! Rendering runs on a dedicated OS thread (join-blocking) so it is fully isolated from prova's
//! per-worker Tokio runtime — archetect's render is synchronous, and a fresh thread guarantees no
//! nested-runtime surprise. It is headless (never prompts): supply `answers` for anything without a
//! default, or `defaults = true` to take every default.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use archetect_api::{ClientMessage, ContextValue, ExistingFilePolicy, IoError, ScriptIoHandle, ScriptMessage};

/// Re-exported so callers of [`render_headless`] can build answer maps without a direct
/// archetect-api dependency.
pub use archetect_api::ContextMap;
use archetect_core::archetype::render_context::RenderContext;
use archetect_core::configuration::Configuration;
use archetect_core::errors::ArchetectError;
use archetect_core::system::XdgSystemLayout;
use archetect_core::Archetect;
use archetect_terminal_io::TerminalScriptIoHandle;
use camino::Utf8PathBuf;
use mlua::{Lua, Table, Value};

/// Install the `archetect` global into a Lua state. Pass to `RunConfig::with_module`.
pub fn install(lua: &Lua) -> mlua::Result<()> {
    let archetect = lua.create_table()?;
    archetect.set("render", lua.create_function(render)?)?;
    lua.globals().set("archetect", archetect)?;
    // `archetect.verify{...}` is authoring sugar composed from prova primitives + fs/shell/yaml, so
    // it lives in Lua rather than Rust. It defines the function; the globals it uses are resolved
    // when it is *called* (at collection), by which point they all exist.
    lua.load(VERIFY_LUA).set_name("@prova-archetect/verify").exec()?;
    Ok(())
}

/// The declarative archetype check — prova's answer to the pytest harness's `manifest.yaml`, matched
/// field-for-field but as real Lua you can extend. Two calling forms over one core:
///
///   archetect.verify{ source = ..., <checks> }        -- one-shot: renders, then registers checks
///   archetect.verify(render_fixture, { <checks> })    -- compositional: checks an existing render
///
/// The compositional form is what makes render → verify → black-box a single pipeline: declare the
/// render fixture yourself (your name, scope, destination, computed answers), point `verify` at it,
/// and hang boot/probe fixtures off the same handle. The one-shot is sugar that creates the fixture
/// (`Scope.File` unless `spec.scope` says otherwise) and delegates. Both return the render fixture.
const VERIFY_LUA: &str = r#"
function archetect.verify(a, b)
  local rendered, spec
  if b ~= nil then
    rendered, spec = a, b
    assert(type(spec) == "table", "archetect.verify(fixture, checks) expects a checks table")
    assert(spec.source == nil,
      "archetect.verify(fixture, checks): `source` belongs to the one-shot form — the fixture already owns the render")
  else
    spec = a
    assert(type(spec) == "table", "archetect.verify expects a table")
    assert(spec.source, "archetect.verify requires a `source` (or pass a render fixture as the first argument)")
  end
  local label = spec.name or "archetype"
  local timeout = spec.timeout or "600s"

  -- `covers` lets a render-shape check back a claim, like any test's. A string or a list covers
  -- every check this call registers; a table keyed by check names each one's own.
  local CHECKS = { layout = true, fully_rendered = true, yaml = true, build = true }
  local covers = spec.covers
  local per_check = type(covers) == "table" and covers[1] == nil and next(covers) ~= nil
  if per_check then
    for k in pairs(covers) do
      assert(CHECKS[k], "archetect.verify: covers." .. tostring(k)
        .. " names no check; the checks are layout, fully_rendered, yaml and build")
    end
  end
  local function opts(check, extra)
    local o = extra or {}
    if per_check then o.covers = covers[check] else o.covers = covers end
    return o
  end

  -- One-shot form: render once (headless by default); every check below shares this output.
  if rendered == nil then
    rendered = prova.fixture(label .. ":render", spec.scope or Scope.File, function(ctx)
      return archetect.render{
        source = spec.source,
        answers = spec.answers,
        switches = spec.switches,
        defaults = spec.defaults ~= false,
        ["local"] = spec["local"],
        destination = ctx:tempdir(),
      }
    end)
  end

  -- The project root, optionally a subdirectory the render produces (like the manifest's project_dir).
  local function project(t)
    local tree = t:use(rendered)
    if spec.project_dir then return tree:dir(spec.project_dir) end
    return tree
  end

  prova.describe(label, function()
    if (spec.expected_files and #spec.expected_files > 0)
       or (spec.absent_files and #spec.absent_files > 0) then
      prova.test("layout", opts("layout"), function(t)
        local p = project(t)
        t:expect_all(function()
          for _, f in ipairs(spec.expected_files or {}) do
            t:expect(p:file(f), f):exists()
          end
          for _, f in ipairs(spec.absent_files or {}) do
            t:expect(p:file(f), f):never():exists()
          end
        end)
      end)
    end

    if spec.fully_rendered ~= false then
      prova.test("fully rendered", opts("fully_rendered"), function(t)
        t:expect(project(t)):is_fully_rendered()
      end)
    end

    if spec.yaml_globs and #spec.yaml_globs > 0 then
      prova.test("yaml manifests parse", opts("yaml"), function(t)
        local root = project(t).path
        for _, g in ipairs(spec.yaml_globs) do
          local matches = fs.glob(root, g)
          t:expect(#matches, "glob '" .. g .. "' matched no files"):never():equals(0)
          for _, path in ipairs(matches) do
            yaml.decode_all(fs.read(path))  -- raises (fails the test) on invalid YAML
          end
        end
      end)
    end

    if spec.build_steps and #spec.build_steps > 0 then
      prova.test("build", opts("build", { requires = spec.requires or {}, tags = { "build" }, timeout = timeout }), function(t)
        local p = project(t)
        for _, step in ipairs(spec.build_steps) do
          local cmd = type(step) == "table" and table.concat(step, " ") or step
          local r = shell.run(cmd, { cwd = p.path, env = spec.env, timeout = timeout })
          t:expect(r.code, cmd):equals(0)
        end
      end)
    end
  end)

  return rendered
end
"#;

/// `archetect.render{ source, answers?, switches?, defaults?, destination? }` → a tree handle
/// rooted at the destination (`out.path`, `out:file(rel)`, `out:read()`, `out.writes`, and
/// `out.printed`, each line the script said through `output.print`, in order).
fn render(lua: &Lua, opts: Table) -> mlua::Result<Table> {
    let source: String = opts
        .get::<Option<String>>("source")?
        .ok_or_else(|| mlua::Error::RuntimeError("archetect.render requires a `source`".into()))?;
    let switches: Vec<String> = opts.get::<Option<Vec<String>>>("switches")?.unwrap_or_default();
    let use_defaults = opts.get::<Option<bool>>("defaults")?.unwrap_or(false);
    let answers = parse_answers(opts.get::<Option<Table>>("answers")?)?;
    let destination = match opts.get::<Option<String>>("destination")? {
        Some(d) => PathBuf::from(d),
        None => temp_destination().map_err(|e| mlua::Error::RuntimeError(format!("archetect.render tempdir: {e}")))?,
    };
    let local =
        local_mode(opts.get::<Option<bool>>("local")?, |k| std::env::var(k).ok()).map_err(mlua::Error::RuntimeError)?;

    let noted = source.clone();
    let Rendered { writes, printed } =
        render_on_thread(source, destination.clone(), answers, switches, use_defaults, local)
            .map_err(mlua::Error::RuntimeError)?;
    if local {
        // The run's record names what it rendered locally, and attest refuses it as evidence.
        if let Some(account) = lua.app_data_ref::<prova_core::LocalRenders>() {
            account.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(noted);
        }
    }

    let handle = path_handle(lua, destination.to_string_lossy().into_owned())?;
    handle.set("writes", lua.create_sequence_from(writes)?)?;
    handle.set("printed", lua.create_sequence_from(printed)?)?;
    Ok(handle)
}

/// Convert a Lua `answers` table into a `ContextMap`. Supports string / integer / number / boolean
/// values and string arrays — the common archetype answer shapes.
fn parse_answers(answers: Option<Table>) -> mlua::Result<ContextMap> {
    let mut map = ContextMap::new();
    if let Some(table) = answers {
        for pair in table.pairs::<String, Value>() {
            let (key, value) = pair?;
            map.insert(key, lua_to_context_value(value)?);
        }
    }
    Ok(map)
}

fn lua_to_context_value(value: Value) -> mlua::Result<ContextValue> {
    Ok(match value {
        Value::String(s) => ContextValue::String(s.to_str()?.to_string()),
        Value::Integer(i) => ContextValue::Integer(i),
        Value::Number(n) => ContextValue::Float(n),
        Value::Boolean(b) => ContextValue::Boolean(b),
        Value::Table(t) => {
            // Treat a sequence table as an array of values.
            let mut items = Vec::new();
            for item in t.sequence_values::<Value>() {
                items.push(lua_to_context_value(item?)?);
            }
            ContextValue::Array(items)
        }
        other => {
            return Err(mlua::Error::RuntimeError(format!(
                "archetect.render: unsupported answer value of type {}",
                other.type_name()
            )))
        }
    })
}

/// Run the render on a dedicated OS thread and join — isolates it from prova's Tokio runtime, and
/// keeps `ArchetectError` (not `Send`-guaranteed) from crossing the boundary by stringifying first.
fn render_on_thread(
    source: String,
    destination: PathBuf,
    answers: ContextMap,
    switches: Vec<String>,
    use_defaults: bool,
    local: bool,
) -> Result<Rendered, String> {
    std::thread::spawn(move || {
        render_headless_capturing(&source, &destination, answers, switches, use_defaults, local)
            .map_err(|e| e.to_string())
    })
    .join()
    .map_err(|_| "archetect render thread panicked".to_string())?
}

/// archetect-core's fetched-source tracking is not safe for two concurrent fetches into one
/// cache, so renders serialize per process. Subsequent renders are mostly cache hits.
fn render_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Render an archetype headlessly, returning the paths written (in order). No terminal, no prompts:
/// headless resolves every prompt from its default or a supplied answer, or errors if neither.
pub fn render_headless(
    source: &str,
    destination: &Path,
    answers: ContextMap,
    switches: Vec<String>,
    use_defaults: bool,
) -> Result<Vec<String>, ArchetectError> {
    render_headless_with(source, destination, answers, switches, use_defaults, false)
}

/// Whether a render uses the author's local checkouts, archetect's `-l`: the call's `local` when it
/// says, else `ARCHETECT_LOCAL` (what `-l` and `prova --archetect-local` set). Never in CI: a CI run that
/// rendered a checkout on someone's disk would prove code no one pushed.
fn local_mode(asked: Option<bool>, env: impl Fn(&str) -> Option<String>) -> Result<bool, String> {
    let truthy = |v: Option<String>| v.is_some_and(|v| matches!(v.trim(), "1" | "true" | "yes"));
    let local = asked.unwrap_or_else(|| truthy(env("ARCHETECT_LOCAL")));
    if local && truthy(env("CI")) {
        return Err("archetect.render: local mode is refused in CI (CI is set): it renders checkouts on \
                    this machine, not the sources CI fetched. Drop `local = true`, `--archetect-local` or \
                    ARCHETECT_LOCAL from the CI run"
            .into());
    }
    Ok(local)
}

/// The `locals.paths` archetect's own `-l` would use: the user configuration file, then each
/// `etc.d/*.yaml` in name order, the last that sets them winning (archetect's precedence). Only
/// `locals` is read: the rest of the user's configuration (answers, switches, catalogs) stays out
/// of a proof's render, as it always has.
fn user_locals(config_file: &Path, etc_d: &Path) -> Result<Vec<String>, String> {
    let mut files = vec![config_file.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(etc_d) {
        let mut more: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| matches!(p.extension().and_then(|x| x.to_str()), Some("yaml" | "yml")))
            .collect();
        more.sort();
        files.extend(more);
    }
    let mut paths = None;
    for file in &files {
        let Ok(text) = std::fs::read_to_string(file) else { continue };
        let doc: serde_yaml::Value = serde_yaml::from_str(&text)
            .map_err(|e| format!("archetect.render: {} is not YAML: {e}", file.display()))?;
        if let Some(list) = doc.get("locals").and_then(|l| l.get("paths")).and_then(|p| p.as_sequence()) {
            paths = Some(list.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>());
        }
    }
    match paths {
        Some(p) if !p.is_empty() => Ok(p),
        _ => Err(format!(
            "archetect.render: local mode found no `locals.paths` in {} or {}/*.yaml; set them as for \
             `archetect -l` (locals: {{ paths: [~/src] }})",
            config_file.display(),
            etc_d.display()
        )),
    }
}

/// A headless configuration, with locals switched on from the user's own when `local`.
fn configuration(local: bool, layout: &XdgSystemLayout) -> Result<Configuration, ArchetectError> {
    use archetect_core::system::SystemLayout;
    if !local {
        return Ok(Configuration::default().with_headless(true));
    }
    let paths = user_locals(layout.configuration_path().as_std_path(), layout.etc_d_dir().as_std_path())
        .map_err(ArchetectError::GeneralError)?;
    let mut doc = serde_yaml::to_value(Configuration::default())
        .map_err(|e| ArchetectError::GeneralError(format!("archetect configuration: {e}")))?;
    let mut locals = serde_yaml::Mapping::new();
    locals.insert("enabled".into(), true.into());
    locals.insert("paths".into(), paths.into_iter().map(serde_yaml::Value::from).collect::<Vec<_>>().into());
    if let Some(map) = doc.as_mapping_mut() {
        map.insert("locals".into(), locals.into());
    }
    let configuration: Configuration = serde_yaml::from_value(doc)
        .map_err(|e| ArchetectError::GeneralError(format!("archetect configuration: {e}")))?;
    Ok(configuration.with_headless(true))
}

/// `render_headless`, optionally in local mode (`local_mode`).
pub fn render_headless_with(
    source: &str,
    destination: &Path,
    answers: ContextMap,
    switches: Vec<String>,
    use_defaults: bool,
    local: bool,
) -> Result<Vec<String>, ArchetectError> {
    render_headless_capturing(source, destination, answers, switches, use_defaults, local).map(|r| r.writes)
}

/// What a headless render did: the paths it wrote, in order, and each line its script said through
/// `output.print`, in order. An in-test render never forwards a print to stdout (prova's reporters own
/// it), so the lines are kept for the proof to read: what a render tells its user is its behaviour too.
#[derive(Debug, Default)]
pub struct Rendered {
    pub writes: Vec<String>,
    pub printed: Vec<String>,
}

/// [`render_headless_with`], keeping what the script printed beside what it wrote.
pub fn render_headless_capturing(
    source: &str,
    destination: &Path,
    answers: ContextMap,
    switches: Vec<String>,
    use_defaults: bool,
    local: bool,
) -> Result<Rendered, ArchetectError> {
    let dest = Utf8PathBuf::from_path_buf(destination.to_path_buf())
        .map_err(|_| ArchetectError::GeneralError("non-UTF-8 destination".into()))?;

    let _serialized = render_mutex().lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    let writes = Arc::new(Mutex::new(Vec::new()));
    let printed = Arc::new(Mutex::new(Vec::new()));
    let diag = Arc::new(Mutex::new(None));
    let handle = CapturingIoHandle {
        writes: writes.clone(),
        printed: printed.clone(),
        pending: Mutex::new(None),
        forward_print: false, // in-test render: stdout belongs to prova's reporters
        last_diag: diag.clone(),
    };

    // Archetect's real XDG layout, so archetype sources + catalog libraries fetch and cache where a
    // normal archetect install keeps them — and the shared TTL + remote-hash freshness gate persists
    // across runs instead of re-cloning every invocation. Matches `render_interactive`; a fixed XDG
    // path is inherently process-stable, so renders stay warm within a run. (Honors `XDG_CACHE_HOME`,
    // so a test that isolates the cache gets an isolated archetype cache.)
    let layout =
        XdgSystemLayout::new().map_err(|e| ArchetectError::GeneralError(format!("archetect system layout: {e}")))?;
    let configuration = configuration(local, &layout)?;

    let archetect = Archetect::builder()
        .with_driver(handle)
        .with_configuration(configuration)
        .with_layout(layout) // process-shared cache/config/data — NOT the render destination
        .build()?;

    let archetype = archetect.new_archetype(source)?;

    let mut ctx = RenderContext::new(dest, answers);
    for switch in switches {
        ctx = ctx.with_switch(switch);
    }
    if use_defaults {
        ctx = ctx.with_use_defaults_all(true);
    }

    fold_diag(archetype.render(ctx), &diag)?;

    let take = |kept: Arc<Mutex<Vec<String>>>| {
        Arc::try_unwrap(kept).map(|m| m.into_inner().unwrap_or_default()).unwrap_or_else(|arc| lock(&arc).clone())
    };
    Ok(Rendered { writes: take(writes), printed: take(printed) })
}

/// Build an archetect answer map from plain string key/values — what `prova init` collects from
/// `config.toml` baked answers and `--answer key=value`. String is the only answer shape init needs;
/// richer types stay behind Lua's `archetect.render`. Keeps archetect-api types out of the CLI.
pub fn string_answers(pairs: impl IntoIterator<Item = (String, String)>) -> ContextMap {
    let mut map = ContextMap::new();
    for (key, value) in pairs {
        map.insert(key, ContextValue::String(value));
    }
    map
}

/// Render an archetype for `prova init` — the CLI scaffolding path (as opposed to the in-test
/// [`render_headless`]). Uses archetect's real **XDG** system layout, so the source and its catalog
/// libraries fetch and cache where a normal archetect install keeps them (not a throwaway temp dir).
///
/// Two modes over one core:
///   - `headless == false`: interactive. The terminal driver ([`TerminalScriptIoHandle`]) prompts
///     (via inquire) for any answer the supplied `answers` / `switches` / `defaults` don't cover.
///   - `headless == true`: no prompts. Every prompt resolves from an answer or its default; a prompt
///     with neither is a hard error (never a hang) — the mode CI and `prova init --headless` use.
///
/// `defaults` maps to archetect's *use-defaults-all*: take a prompt's default without asking (still
/// interactive for prompts that have no default, unless `headless`). Returns the paths written in the
/// headless case; interactive rendering returns an empty list (the terminal driver owns its own
/// progress output).
/// How a render engages the terminal and the network — the four knobs `prova init` forwards,
/// named as one thing so a call site reads as policy rather than a row of bools.
#[derive(Clone, Copy, Default)]
pub struct RenderMode {
    /// Take each prompt's default instead of asking.
    pub defaults: bool,
    /// Never prompt: an unanswered, undefaulted prompt is an error, not a hang.
    pub headless: bool,
    /// Cached sources only; the network is forbidden.
    pub offline: bool,
    /// Distrust the archetype cache and re-probe the source (`prova init -U` — one -U meaning
    /// everywhere: refresh cached assets, registry.md#update-flag-means-cached-assets).
    pub update: bool,
}

pub fn render_interactive(
    source: &str,
    destination: &Path,
    answers: ContextMap,
    switches: Vec<String>,
    mode: RenderMode,
) -> Result<Vec<String>, ArchetectError> {
    let dest = Utf8PathBuf::from_path_buf(destination.to_path_buf())
        .map_err(|_| ArchetectError::GeneralError("non-UTF-8 destination".into()))?;

    // Serialize per process against archetect-core's process-global source tracking (same reason
    // `render_headless` does). `init` renders once, so this is virtually always uncontended.
    let _serialized = render_mutex().lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    // `offline` forbids the network entirely: cached sources only; `update` is the complementary
    // knob — distrust the archetype cache and re-probe the source (`prova init -U`, one meaning
    // of -U everywhere: refresh cached assets — registry.md#update-flag-means-cached-assets).
    let configuration =
        Configuration::default().with_headless(mode.headless).with_offline(mode.offline).with_force_update(mode.update);
    let layout =
        XdgSystemLayout::new().map_err(|e| ArchetectError::GeneralError(format!("archetect system layout: {e}")))?;

    // The two drivers are different types, so the build+render is inlined per branch rather than
    // routed through one generic helper.
    if mode.headless {
        let writes = Arc::new(Mutex::new(Vec::new()));
        let diag = Arc::new(Mutex::new(None));
        let handle = CapturingIoHandle {
            writes: writes.clone(),
            printed: Arc::default(),
            pending: Mutex::new(None),
            forward_print: true, // `prova init --headless`: the archetype's announcement is UX
            last_diag: diag.clone(),
        };
        let archetect =
            Archetect::builder().with_driver(handle).with_configuration(configuration).with_layout(layout).build()?;
        let archetype = archetect.new_archetype(source)?;
        let mut ctx = RenderContext::new(dest, answers);
        for switch in switches {
            ctx = ctx.with_switch(switch);
        }
        if mode.defaults {
            ctx = ctx.with_use_defaults_all(true);
        }
        fold_diag(archetype.render(ctx), &diag)?;
        let writes = Arc::try_unwrap(writes)
            .map(|m| m.into_inner().unwrap_or_default())
            .unwrap_or_else(|arc| lock(&arc).clone());
        Ok(writes)
    } else {
        let archetect = Archetect::builder()
            .with_driver(TerminalScriptIoHandle::default())
            .with_configuration(configuration)
            .with_layout(layout)
            .build()?;
        let archetype = archetect.new_archetype(source)?;
        let mut ctx = RenderContext::new(dest, answers);
        for switch in switches {
            ctx = ctx.with_switch(switch);
        }
        if mode.defaults {
            ctx = ctx.with_use_defaults_all(true);
        }
        archetype.render(ctx)?;
        Ok(Vec::new())
    }
}

/// Take a driver lock, recovering from poisoning: every guarded value here is plain data (a
/// pending reply, the write log, the last diagnostic), valid at every step — and the handles are
/// single-threaded lockstep besides, so a poisoned lock is a panic already reported elsewhere.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A headless client handle: writes files/dirs to disk, records file paths, Acks each write, and
/// logs everything else. Single-threaded lockstep — the engine calls `receive` immediately after
/// each `send`. Headless renders never emit `PromptFor*`, so this never blocks on a prompt.
#[derive(Debug)]
struct CapturingIoHandle {
    writes: Arc<Mutex<Vec<String>>>,
    /// Every `output.print` line, in order, whether or not it's forwarded: an in-test render's proof
    /// reads what the archetype told its user (`out.printed`).
    printed: Arc<Mutex<Vec<String>>>,
    pending: Mutex<Option<ClientMessage>>,
    /// Forward `ScriptMessage::Print` — the archetype's user-facing `output.print` — to stdout.
    /// On for `prova init` (the announcement is the scaffold's UX, same stream as init's own
    /// messages); off for in-test renders, whose stdout belongs to prova's reporters
    /// (`--format json` must stay parseable).
    forward_print: bool,
    /// The last diagnostic printed. A failing script arrives twice — once as `LogError`, once as
    /// `CompleteError`, same text — and printing both reads as two failures; drop the echo. Shared
    /// with the render call so a failure's error can carry the script's actual message (the engine's
    /// own error is just "Archetype Script Aborted").
    last_diag: Arc<Mutex<Option<String>>>,
}

/// Fold the captured script diagnostic into a failed render's error — `error("...")` in an archetype
/// script surfaces from the engine as a bare "Archetype Script Aborted", with the message only ever
/// sent as a diagnostic. Callers (a proof asserting on the error, a user reading `prova init`
/// output) want the message on the error itself.
fn fold_diag<T>(
    result: Result<T, archetect_core::errors::ArchetypeError>,
    diag: &Arc<Mutex<Option<String>>>,
) -> Result<T, ArchetectError> {
    result.map_err(|e| {
        let captured = diag.lock().unwrap_or_else(|p| p.into_inner()).take();
        match captured {
            Some(msg) => ArchetectError::GeneralError(format!("{e}: {msg}")),
            None => e.into(),
        }
    })
}

impl ScriptIoHandle for CapturingIoHandle {
    fn send(&self, message: ScriptMessage) -> Result<(), IoError> {
        match message {
            ScriptMessage::WriteDirectory(info) => {
                let _ = std::fs::create_dir_all(&info.path);
                *lock(&self.pending) = Some(ClientMessage::Ack);
            }
            ScriptMessage::WriteFile(info) => {
                let path = PathBuf::from(&info.destination);
                // Honor the write's existing-file policy — the engine attaches one to every
                // WriteFile and trusts the driver to enforce it. `Preserve` (archetect's default)
                // is what makes rendering into a live project safe: the project's own files win.
                // The terminal driver already enforces this; dropping it here made headless
                // renders (in-proof `archetect.render`, `prova init`) silently clobber.
                if path.exists() {
                    match info.existing_file_policy {
                        ExistingFilePolicy::Overwrite => {}
                        ExistingFilePolicy::Preserve => {
                            *lock(&self.pending) = Some(ClientMessage::Ack);
                            return Ok(());
                        }
                        // Headless never prompts, and the terminal driver treats a skipped
                        // overwrite prompt as a decline — preserve, with the decision visible.
                        ExistingFilePolicy::Prompt => {
                            eprintln!(
                                "archetect: preserved existing {} (if_exists = Prompt; headless renders never prompt)",
                                info.destination
                            );
                            *lock(&self.pending) = Some(ClientMessage::Ack);
                            return Ok(());
                        }
                        ExistingFilePolicy::Error => {
                            *lock(&self.pending) = Some(ClientMessage::Error(format!(
                                "file already exists: {} (if_exists = Existing.Error)",
                                info.destination
                            )));
                            return Ok(());
                        }
                    }
                }
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let reply = match std::fs::write(&path, &info.contents) {
                    Ok(()) => {
                        lock(&self.writes).push(info.destination);
                        ClientMessage::Ack
                    }
                    Err(e) => ClientMessage::Error(e.to_string()),
                };
                *lock(&self.pending) = Some(reply);
            }
            // The archetype's user-facing output (`output.print`) — stdout, when forwarding is on.
            ScriptMessage::Print(m) => {
                if self.forward_print {
                    println!("{m}");
                }
                lock(&self.printed).push(m);
            }
            // Diagnostics: to stderr, keeping stdout clean for prova's JSON protocol.
            ScriptMessage::LogWarn(m)
            | ScriptMessage::LogError(m)
            | ScriptMessage::CompleteError(m)
            | ScriptMessage::Display(m) => {
                let mut last = lock(&self.last_diag);
                if last.as_deref() != Some(m.as_str()) {
                    eprintln!("{m}");
                    *last = Some(m);
                }
            }
            _ => {} // Log{Trace,Debug,Info}, CompleteSuccess, PromptFor* (never in headless)
        }
        Ok(())
    }

    fn receive(&self) -> Result<ClientMessage, IoError> {
        lock(&self.pending).take().ok_or(IoError::ClientDisconnected)
    }
}

/// Build a path-handle table: `{ path = "...", file(self, rel), dir(self, rel), read(self) }`. The
/// `path` field is what prova's filesystem matchers read, so `t:expect(out:file("x")):exists()`
/// works. `file`/`dir` return child handles; nesting composes.
fn path_handle(lua: &Lua, path: String) -> mlua::Result<Table> {
    let handle = lua.create_table()?;
    handle.set("path", path)?;
    handle.set(
        "file",
        lua.create_function(|lua, (this, rel): (Table, String)| {
            let base: String = this.get("path")?;
            path_handle(lua, join(&base, &rel))
        })?,
    )?;
    handle.set(
        "dir",
        lua.create_function(|lua, (this, rel): (Table, String)| {
            let base: String = this.get("path")?;
            path_handle(lua, join(&base, &rel))
        })?,
    )?;
    handle.set(
        "read",
        lua.create_function(|_, this: Table| {
            let path: String = this.get("path")?;
            std::fs::read_to_string(&path).map_err(|e| mlua::Error::RuntimeError(format!("read {path:?}: {e}")))
        })?,
    )?;
    Ok(handle)
}

fn join(base: &str, rel: &str) -> String {
    Path::new(base).join(rel).to_string_lossy().into_owned()
}

fn temp_destination() -> std::io::Result<PathBuf> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut path = std::env::temp_dir();
    path.push(format!("prova-render-{}-{}-{}", std::process::id(), nanos, n));
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

#[cfg(test)]
mod local_mode_tests {
    use super::{local_mode, user_locals};

    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn local_mode_is_asked_or_read_from_archetect_local_and_refused_in_ci() {
        assert_eq!(local_mode(None, env(&[])), Ok(false));
        assert_eq!(local_mode(Some(true), env(&[])), Ok(true));
        assert_eq!(local_mode(None, env(&[("ARCHETECT_LOCAL", "1")])), Ok(true));
        assert_eq!(local_mode(Some(false), env(&[("ARCHETECT_LOCAL", "1")])), Ok(false));
        assert!(local_mode(Some(true), env(&[("CI", "true")])).unwrap_err().contains("refused in CI"));
        assert_eq!(local_mode(None, env(&[("CI", "true")])), Ok(false), "CI alone never refuses");
    }

    #[test]
    fn locals_come_from_the_user_config_and_etc_d_the_last_winning() {
        let dir = std::env::temp_dir().join(format!("prova-locals-{}", std::process::id()));
        let etc = dir.join("etc.d");
        std::fs::create_dir_all(&etc).unwrap();
        let cfg = dir.join("archetect.yaml");
        std::fs::write(&cfg, "locals:\n  paths: [~/a]\nanswers: { x: 1 }\n").unwrap();
        assert_eq!(user_locals(&cfg, &etc), Ok(vec!["~/a".to_string()]));
        std::fs::write(etc.join("20-mine.yaml"), "locals:\n  paths: [~/b, ~/c]\n").unwrap();
        std::fs::write(etc.join("10-team.yaml"), "locals:\n  paths: [~/z]\n").unwrap();
        assert_eq!(user_locals(&cfg, &etc), Ok(vec!["~/b".to_string(), "~/c".to_string()]));
        std::fs::write(&cfg, "answers: { x: 1 }\n").unwrap();
        std::fs::remove_dir_all(&etc).unwrap();
        assert!(user_locals(&cfg, &etc).unwrap_err().contains("no `locals.paths`"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
