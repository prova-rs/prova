//! First-party capability modules injected as globals alongside `prova`.
//!
//! These are what make prova useful beyond testing itself — bring a system into existence and poke
//! it. Two kinds live here, and the split is deliberate:
//!
//! - **Primitives + substrate** (always the foundation): `shell.run`/`shell.spawn`, `fs`, `net`,
//!   `docker` (the typed **bollard** daemon client). `shell`/`docker` are async (child processes /
//!   docker calls never block the worker); `fs` is synchronous. All take context explicitly (no
//!   ambient cwd), preserving the isolation the design promises.
//! - **Network-drive clients** — `http`, `grpc`, `graphql` — how you *drive the app under test*
//!   (there is no CLI-in-image for arbitrary gRPC), plus `yaml` (a parse util) and `sqlite` (the one
//!   embedded, no-docker database). Each is behind a default-on feature so a build can opt out.
//!
//! **Resource clients are NOT here.** Databases, caches, brokers, object stores, streams — every
//! *containerized* resource — are **external docker-exec plugins** (`prova-rs/prova-<name>`, authored
//! through `prova.containerized` + `container:run`), fetched via `prova.toml`, not compiled in. That
//! keeps the binary lean and privileges no technology. Modules that need docker declare
//! `requires = { "docker" }` to skip gracefully where the daemon is absent.

use std::path::{Path, PathBuf};

use mlua::{Lua, ObjectLike, Table, Value};

use crate::progress::{self, Kind, Progress};
use std::sync::Arc;

/// One naming rule for every document-format module: **`decode` reads text into a Lua value, `encode`
/// writes a Lua value back to text.** `json`, `yaml`, `toml` and `csv` all obey it, and a `_all`
/// suffix marks the multi-document variants where the format actually has them (YAML `---` streams).
///
/// This used to be per-format folklore — `json.decode` but `yaml.parse`, `toml.encode` but
/// `yaml.dump` — each name borrowed from its own ecosystem (cjson, PyYAML, the Rust toml crate). That
/// reads fine one module at a time and badly in a proof that touches two: the four share one encode
/// half and one set of fidelity sentinels (`json.null`, `json.array`), so they are one system, and a
/// system wants one vocabulary. Lua has no compile-time check, so a wrong-but-plausible name is a
/// runtime `attempt to call a nil value` at the moment that line runs — or worse, swallowed by a
/// `pcall` and reported as something else entirely.
///
/// `proofs/spec/formats/naming_test.lua` holds the rule executably — including the reverse direction
/// (no format may expose a read/write verb outside it, `parse`/`dump` among them), so the fifth format
/// cannot drift.
///
/// The previous spellings are **gone, with no aliases** — the same clean cut api-freeze §1 made when it
/// removed `prova.parse.json`. Pre-announcement there is nobody to carry, and a deprecation shim on a
/// surface with no consumers is just a second name to keep working and a second thing to explain.
mod format_names {
    pub const DECODE: &str = "decode";
    pub const ENCODE: &str = "encode";
    pub const DECODE_ALL: &str = "decode_all";
    pub const ENCODE_ALL: &str = "encode_all";
}

mod cassette;
mod date;
mod ingest;
pub(crate) mod junit;
mod measure;
mod report;
mod sarif;
mod semver;
mod shellproxy;
mod socket;
/// The conversational process transport — `stdio.spawn` and its siblings.
mod stdio;
mod terminal;
/// The turn model — framing, codec, selector — shared by every stream transport so `socket`,
/// `websocket` and `stdio` cannot drift on what a turn is or how a caller picks one.
mod turn;
mod websocket;
mod wiretap;

/// What `client_opts` yields: the URL, the header pairs, and the optional timeout.
#[cfg(any(feature = "http", feature = "graphql"))]
type ClientOpts = (String, Vec<(String, String)>, Option<std::time::Duration>);

/// Parse the shared options every HTTP-flavored client constructor takes: the required URL
/// (under the given key — `http.client` says `base_url`, `graphql.client` says `url`), optional
/// `headers`, optional `timeout`. `who` names the verb in the teaching error.
#[cfg(any(feature = "http", feature = "graphql"))]
pub(super) fn client_opts(opts: &Table, who: &str, url_key: &str) -> mlua::Result<ClientOpts> {
    // The accepted set is the stub class itself (build.rs), so the editor and this gate are one
    // list; a TLS key missing from either class is caught by `tls_keys_reach_every_client`.
    let accepted =
        if url_key == "base_url" { crate::stub_opts::HTTP_CLIENT_OPTS } else { crate::stub_opts::GRAPHQL_CLIENT_OPTS };
    crate::opts::reject_unknown(opts, accepted, who)?;
    let url = opts
        .get::<Option<String>>(url_key)?
        .ok_or_else(|| mlua::Error::RuntimeError(format!("{who} requires a `{url_key}`")))?;
    let mut headers = Vec::new();
    if let Some(hdrs) = opts.get::<Option<Table>>("headers")? {
        for pair in hdrs.pairs::<String, String>() {
            let (k, v) = pair?;
            headers.push((k, v));
        }
    }
    let timeout = match opts.get::<Option<String>>("timeout")? {
        Some(s) => Some(crate::model::require_duration(who, "timeout", &s).map_err(mlua::Error::RuntimeError)?),
        None => None,
    };
    Ok((url, headers, timeout))
}

/// Build a Lua table that IS a list, empty or not.
///
/// A bare table cannot say whether it is an empty list or an empty map — and every verb that
/// returns a list has an empty case, so `json.encode(fs.glob(dir, "**/*.none"))` used to emit `{}`
/// where the author wrote something that returns rows. That is a data-shape change at a boundary,
/// silent, and rejected by plenty of APIs that treat `[]` and `{}` as different requests
/// (docs/design/agent-ergonomics.md#a-list-verb-returns-a-list).
///
/// The array metatable is a pure marker: `#`, `pairs`, `ipairs` and indexing are unchanged, and
/// equality compares structure rather than metatables, so a marked list still `equals` a plain
/// literal. It is only consulted when the value crosses BACK out through an encoder.
pub(super) fn list_table<T: mlua::IntoLua>(lua: &Lua, items: impl IntoIterator<Item = T>) -> mlua::Result<Table> {
    use mlua::LuaSerdeExt;
    let t = lua.create_sequence_from(items)?;
    t.set_metatable(Some(lua.array_metatable()))?;
    Ok(t)
}

/// The runtime-error constructor every module surface raises through. Shared rather than
/// per-module: five identical copies is what a duplication detector notices, and the sixth would
/// have been the one that quietly started formatting differently.
pub(super) fn err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::RuntimeError(msg.into())
}

/// Tie a resource's life to the caller's scope via `ctx:manage`, exactly as containers do —
/// reaped by the same LIFO machinery, in the same order, as every other resource — including
/// under `prova up`, where the scope is held until a signal rather than ending with a test.
/// Shared by every transport's mock/proxy constructor; `what` names the verb in the teaching
/// error (`http.mock`, `socket.proxy`, ...).
pub(super) fn manage(what: &str, ctx: &Value, ud: &mlua::AnyUserData) -> mlua::Result<()> {
    match ctx {
        Value::UserData(c) => {
            let _: Value = c.call_method("manage", ud)?;
            Ok(())
        }
        Value::Nil => Err(mlua::Error::RuntimeError(format!(
            "{what}(ctx): pass the test or fixture context (`t` / `ctx`) so it is torn down with \
             the scope"
        ))),
        other => Err(mlua::Error::RuntimeError(format!(
            "{what}(ctx): expected the test or fixture context, got a {}",
            other.type_name()
        ))),
    }
}

/// The §6 journal-filter contract, shared by every mock's `received(filter?)`: `nil` keeps
/// everything, a **table** is the same structural-subset match as `:on`/`:matches` (fields the
/// filter names must match; everything else unconstrained — so `{ matched = false }` or
/// `{ path = "/x" }` both work), a **function** is an arbitrary predicate over the entry.
/// Filtering happens over the *exposed* entry table, so `seq`/`source`/`matched` are as
/// filterable as the transport-native fields.
pub(super) fn journal_keep(lua: &Lua, filter: &Option<Value>, entry: &Table) -> mlua::Result<bool> {
    let _ = lua;
    match filter {
        None | Some(Value::Nil) => Ok(true),
        Some(Value::Table(shape)) => Ok(crate::engine::subset_mismatch(shape, entry, &mut Vec::new()).is_none()),
        Some(Value::Function(f)) => {
            let r: Value = f.call(entry.clone())?;
            Ok(!matches!(r, Value::Nil | Value::Boolean(false)))
        }
        Some(other) => Err(mlua::Error::RuntimeError(format!(
            "received: filter must be a table (subset match) or a function (predicate), got {}",
            other.type_name()
        ))),
    }
}

/// Install the built-in module globals (`shell`, `fs`, `docker`, and — with the `http` feature —
/// `http`) into `lua`.
pub(crate) fn install(
    lua: &Lua,
    progress: &Arc<dyn Progress>,
    (deputed, accounts): (Option<crate::model::DeputedRegistry>, Option<crate::model::AccountsRead>),
    measurements: Option<crate::model::MeasurementRegistry>,
    reports: Option<crate::model::ReportRegistry>,
    report_custody: Option<std::path::PathBuf>,
) -> mlua::Result<()> {
    lua.globals().set("shell", shell::make_shell(lua, progress)?)?;
    lua.globals().set("fs", make_fs(lua)?)?;
    lua.globals().set("path", make_path(lua)?)?;
    lua.globals().set("str", make_str(lua)?)?;
    lua.globals().set("net", make_net(lua)?)?;
    lua.globals().set("socket", socket::make(lua)?)?;
    lua.globals().set("stdio", stdio::make(lua)?)?;
    lua.globals().set("terminal", terminal::make(lua)?)?;
    lua.globals().set("websocket", websocket::make(lua)?)?;
    // `prova.parse.*` — the exec-CLI output-parsing toolkit (lines / rows / table), added to
    // the `prova` global built earlier in build_lua. Broadly useful, so it lives at the root.
    {
        let prova: Table = lua.globals().get("prova")?;
        prova.set("parse", formats::make_parse(lua)?)?;
    }
    // Tech-first format modules (api-freeze §1): encode AND decode together, one namespace per
    // technology. Always compiled — light, pure-Rust, and every underlying dep is already in the
    // binary. `yaml` predates the freeze and keeps its feature gate below.
    lua.globals().set("json", formats::make_json(lua)?)?;
    lua.globals().set("toml", formats::make_toml(lua)?)?;
    lua.globals().set("csv", formats::make_csv(lua)?)?;
    // The utility belt (api-freeze §1): separate from formats, same grammar, all reserved names.
    // The verdict-ingestion seam (docs/design/verifiers.md): junit.load parses the lingua franca
    // of test results; junit.verify (recipe, below) conducts a deputy and adopts its verdict.
    lua.globals().set("junit", junit::make(lua, deputed.clone(), accounts)?)?;
    // The findings seam (docs/design/verifiers.md): sarif.load parses SARIF — the de facto linter/
    // static-analysis interchange — and sarif.verify (recipe, below) adopts a linter's findings.
    // Shares the deputed account with junit, hence the clone above.
    lua.globals().set("sarif", sarif::make(lua, deputed)?)?;
    // The measurements seam (docs/design/verifiers.md): measure.record files a named scalar into
    // the run's measurement account; measure.ratchet (recipe, below) compares it to the committed
    // baseline (.prova/baselines/) and asserts no regression — the quality ratchet.
    lua.globals().set("measure", measure::make(lua, measurements)?)?;
    // The custody seam (docs/design/verifiers.md#reports-are-custody-not-visualization):
    // report.publish files the ARTIFACT a conduct produced — the third thing a deputed conduct
    // hands back, beside cases and measurements, and the one that used to be dropped. Prova
    // preserves and addresses it; the deputy is what rendered it.
    lua.globals().set("report", report::make(lua, reports, report_custody)?)?;
    // The `date` convenience over os.time/os.date — ergonomic time qualifiers for reminder `when`
    // conditions (date.past/days_since/…). A utility, not a scheduling mechanism.
    lua.globals().set("date", date::make(lua)?)?;
    // Version comparison and requirements, the grammar capability expressions use (`"^1.2"`).
    lua.globals().set("semver", semver::make(lua)?)?;
    lua.globals().set("base64", formats::make_base64(lua)?)?;
    lua.globals().set("hash", formats::make_hash(lua)?)?;
    lua.globals().set("uuid", formats::make_uuid(lua)?)?;
    lua.globals().set("url", formats::make_url(lua)?)?;
    #[cfg(feature = "docker")]
    lua.globals().set("docker", docker::make(lua, progress)?)?;
    #[cfg(feature = "http")]
    lua.globals().set("http", http::make(lua)?)?;
    #[cfg(feature = "sqlite")]
    lua.globals().set("sqlite", sql::make(lua, sql::Engine::Sqlite)?)?;
    #[cfg(feature = "grpc")]
    lua.globals().set("grpc", grpc::make(lua)?)?;
    #[cfg(feature = "graphql")]
    lua.globals().set("graphql", graphql::make(lua)?)?;
    #[cfg(feature = "yaml")]
    lua.globals().set("yaml", yaml::make(lua)?)?;
    // Absent-namespace stubs: in a lean distribution a native namespace's feature may be off. Install
    // a stub so `kafka.client(...)` raises a clear "not compiled into this build" error instead of a
    // bare `attempt to index a nil value` — the call-side companion to the `requires` skip. In the
    // default build every feature is on, so none of these arms compile.
    #[cfg(not(feature = "docker"))]
    lua.globals().set("docker", absent_stub(lua, "docker")?)?;
    #[cfg(not(feature = "http"))]
    lua.globals().set("http", absent_stub(lua, "http")?)?;
    #[cfg(not(feature = "sqlite"))]
    lua.globals().set("sqlite", absent_stub(lua, "sqlite")?)?;
    #[cfg(not(feature = "grpc"))]
    lua.globals().set("grpc", absent_stub(lua, "grpc")?)?;
    #[cfg(not(feature = "graphql"))]
    lua.globals().set("graphql", absent_stub(lua, "graphql")?)?;
    #[cfg(not(feature = "yaml"))]
    lua.globals().set("yaml", absent_stub(lua, "yaml")?)?;
    // The `prova.containerized` scaffolding helper — the ergonomic keystone every containerized
    // resource (first-party recipe or third-party plugin) is authored through. Always available;
    // the globals it composes (`docker`, `prova.retry`) resolve when a generated `container` is
    // *called*. Loaded before the recipes so they can be expressed in terms of it.
    lua.load(shell::CONTAINERIZED_LUA).set_name("@prova/containerized").exec()?;
    junit::install_recipe(lua)?;
    sarif::install_recipe(lua)?;
    measure::install_recipe(lua)?;
    date::install_recipe(lua)?;
    // Resource recipes — Lua sugar over docker.run + prova.retry + a client + ctx:manage. Loaded
    // after the modules exist; the globals they touch resolve when a recipe is *called*.
    Ok(())
}

pub(crate) mod formats;

/// A stand-in for a native namespace whose feature was not compiled into this build: any field
/// access raises a clear, actionable error instead of a bare `attempt to index a nil value`. A test
/// that wants to *skip* rather than error should gate with `requires = { "<name>" }`.
///
/// `#[allow(dead_code)]`: only referenced by the `#[cfg(not(feature = …))]` install arms, so in a
/// default (all-features) build it compiles but is never called.
#[allow(dead_code)]
fn absent_stub(lua: &Lua, name: &'static str) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    let mt = lua.create_table()?;
    let index = lua.create_function(move |_, (_t, key): (Table, mlua::String)| {
        let key = key.to_string_lossy();
        Err::<mlua::Value, _>(mlua::Error::RuntimeError(format!(
            "`{name}.{key}` is unavailable: the `{name}` capability is not compiled into this build \
             (use a distribution that includes it, or gate the test with requires = {{ \"{name}\" }} \
             to skip instead)"
        )))
    })?;
    mt.set("__index", index)?;
    tbl.set_metatable(Some(mt))?;
    Ok(tbl)
}

/// The collect/runtime boundary, stated where it is crossed
/// (docs/design/agent-ergonomics.md#collect-time-shell-panics-raw).
///
/// Every async surface needs a reactor, and collect-time code — a proof file's top level, where the
/// plan is built — runs without one. Absent this check the author got tokio's own panic ("there is
/// no reactor running"), which reads as a prova bug: unwrapped it aborted the run mid-collect, and
/// inside `pcall` it was caught, so a file could print a panic and still report green.
///
/// The condition is the missing reactor itself rather than a phase flag, so it cannot disagree with
/// the thing that would have panicked, and a new module inherits the boundary by calling this.
pub(crate) fn runtime_only(what: &str) -> mlua::Result<()> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Ok(());
    }
    Err(mlua::Error::RuntimeError(format!(
        "`{what}` is runtime-only, and this call is at COLLECT time — a proof file's top level, \
         where the plan is built and no async runtime exists yet. Move process, network, and \
         container work into a test body or a fixture (`prova.fixture(name, Scope.File, …)`), which \
         run inside the runtime. Collect time has the pure reads: fs, toml/json/yaml, env — enough \
         to discover parameterization inputs for `test_each`. (The plan stays cheap on purpose: \
         `--list`, `tests`, and `--covering` build it, and listing a suite must never execute \
         anything.)"
    )))
}

mod shell;
pub(crate) use shell::set_session as set_horai_session;
pub use shell::{admission_refused, HORAI_NOT_NOW};

// ---------------------------------------------------------------------------------------------
// fs
// ---------------------------------------------------------------------------------------------

fn make_fs(lua: &Lua) -> mlua::Result<Table> {
    let fs = lua.create_table()?;

    fs.set("exists", lua.create_function(|_, path: String| Ok(Path::new(&path).exists()))?)?;

    fs.set(
        "read",
        lua.create_function(|_, path: String| {
            std::fs::read_to_string(&path).map_err(|e| mlua::Error::RuntimeError(format!("fs.read {path:?}: {e}")))
        })?,
    )?;

    fs.set(
        "write",
        lua.create_function(|_, (path, contents): (String, String)| {
            if let Some(parent) = Path::new(&path).parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| mlua::Error::RuntimeError(format!("fs.write {path:?}: {e}")))?;
            }
            std::fs::write(&path, contents).map_err(|e| mlua::Error::RuntimeError(format!("fs.write {path:?}: {e}")))
        })?,
    )?;

    fs.set(
        "remove_all",
        lua.create_function(|_, path: String| {
            let p = Path::new(&path);
            let result = if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
            match result {
                Ok(()) => Ok(()),
                // Removing something already gone is a no-op, not an error.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(mlua::Error::RuntimeError(format!("fs.remove_all {path:?}: {e}"))),
            }
        })?,
    )?;

    fs.set(
        "tempdir",
        lua.create_function(|_, ()| {
            crate::engine::make_tempdir()
                .map(|p| emit_path(&p))
                .map_err(|e| mlua::Error::RuntimeError(format!("fs.tempdir: {e}")))
        })?,
    )?;

    // fs.mkdir(path) — create the directory and every missing parent (like `mkdir -p`); idempotent
    // (no error if it already exists). The platform-agnostic replacement for
    // `shell.run("mkdir -p " .. path)`, which routes through `cmd /C` on Windows where `-p` is not a
    // flag and `/` is not a separator.
    fs.set(
        "mkdir",
        lua.create_function(|_, path: String| {
            std::fs::create_dir_all(&path).map_err(|e| mlua::Error::RuntimeError(format!("fs.mkdir {path:?}: {e}")))
        })?,
    )?;

    fs.set(
        "copy",
        lua.create_function(|_, (from, to): (String, String)| {
            copy_file(Path::new(&from), Path::new(&to))
                .map_err(|why| mlua::Error::RuntimeError(format!("fs.copy {from:?} -> {to:?}: {why}")))
        })?,
    )?;

    // fs.glob(root, "**/*.rs") → sorted list of matching paths (as strings).
    fs.set(
        // `fs.digest(paths)` — a stable hex digest over the CONTENTS and relative paths of the
        // files matching `paths` (a path or glob, or a list of them). The battery behind conduct
        // identity (docs/plans/incremental-prova.md): shipped rather than shelled out, because
        // `git hash-object` and `sha256sum` are absent on a bare Windows runner and a package that
        // computes identities by shelling out is a package that works on its author's box.
        //
        // Sorted, `/`-separated, content-addressed: the same tree answers identically on every OS
        // and whatever order the caller listed. A path that matches nothing contributes its own
        // absence — absence changes a build, so it must change the digest, and raising instead
        // would make identity unusable for the generated input that is not there yet.
        "digest",
        lua.create_function(|_, paths: Value| {
            let patterns: Vec<String> = match paths {
                Value::String(s) => vec![s.to_string_lossy().to_string()],
                Value::Table(t) => t.sequence_values::<String>().collect::<mlua::Result<_>>()?,
                other => {
                    return Err(mlua::Error::RuntimeError(format!(
                        "fs.digest(paths): a path/glob or a list of them, got {}",
                        other.type_name()
                    )))
                }
            };
            Ok(digest_paths(&patterns, None))
        })?,
    )?;

    fs.set(
        "glob",
        lua.create_function(|lua, (root, pattern): (String, String)| {
            let joined = Path::new(&root).join(&pattern);
            let pattern = joined.to_string_lossy();
            let paths =
                glob::glob(&pattern).map_err(|e| mlua::Error::RuntimeError(format!("fs.glob {pattern:?}: {e}")))?;
            let mut out: Vec<String> = paths.filter_map(|r| r.ok()).map(|p| emit_path(&p)).collect();
            out.sort();
            list_table(lua, out)
        })?,
    )?;

    Ok(fs)
}

/// `fs.copy(from, to)`: one file's bytes and permission bits, parents made, `to` replaced whole.
///
/// The copy is written beside `to` and renamed over it, never written into it: copying a file onto itself would empty
/// it first, and macOS kills an executable whose signed bytes changed under the same inode. A refusal names its fix.
fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(from).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("{} doesn't exist", from.display()),
        _ => format!("{}: {e}", from.display()),
    })?;
    if meta.is_dir() {
        return Err(format!(
            "{} is a directory, and fs.copy copies one file: list its files with fs.glob and copy each",
            from.display()
        ));
    }
    let name = from.file_name().unwrap_or_default().to_string_lossy();
    if to.is_dir() {
        return Err(format!("{} is a directory: name the file to write, e.g. {}/{name}", to.display(), to.display()));
    }
    let Some(target) = to.file_name() else {
        return Err(format!("{} names no file to write", to.display()));
    };
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    // One name per copy, so two copies to one path at once never write each other's.
    static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nth = COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let making = parent.join(format!(".{}.copy-{}-{nth}", target.to_string_lossy(), std::process::id()));
    std::fs::copy(from, &making).and_then(|_| std::fs::rename(&making, to)).map_err(|e| {
        let _ = std::fs::remove_file(&making);
        format!("{}: {e}", to.display())
    })
}

// ---------------------------------------------------------------------------------------------
// str — string utilities + the archetect casing vocabulary (canonical `prova.str`)
// ---------------------------------------------------------------------------------------------

/// The casing half CALLS archetect's own inflections and MIRRORS archetect's filter names
/// (`constant_case` is archetect's name for screaming-snake, so it is prova's too). One
/// implementation, one vocabulary: a proof asserting on an archetype's rendered output uses the
/// same function the archetype's templates did, so the two cannot drift.
fn make_str(lua: &Lua) -> mlua::Result<Table> {
    let s = lua.create_table()?;

    macro_rules! string_fn {
        ($name:literal, $f:expr) => {
            s.set(
                $name,
                lua.create_function(|_, v: String| {
                    #[allow(clippy::redundant_closure_call)]
                    Ok(($f)(v.as_str()))
                })?,
            )?;
        };
    }

    // General utilities.
    string_fn!("trim", |v: &str| v.trim().to_string());

    // str.split(s, sep) — plain (non-pattern) separator split, KEEPING empty fields: a split is
    // data extraction, and "a,,c" has three fields.
    s.set(
        "split",
        lua.create_function(|lua, (v, sep): (String, String)| {
            if sep.is_empty() {
                return Err(mlua::Error::RuntimeError("str.split: separator must be non-empty".into()));
            }
            lua.create_sequence_from(v.split(&sep as &str).map(str::to_string))
        })?,
    )?;

    // str.lines(s) — the portable line reader: splits on `\n`, absorbing a preceding `\r`, and a
    // trailing newline yields no phantom empty line. The same result whether the text came from a
    // unix or a Windows program — which is the whole reason to reach for it over a hand split.
    s.set("lines", lua.create_function(|lua, v: String| lua.create_sequence_from(v.lines().map(str::to_string)))?)?;

    // Casing converters — archetect's filter table, name for name.
    string_fn!("camel_case", archetect_inflections::to_camel_case);
    string_fn!("class_case", archetect_inflections::to_class_case);
    string_fn!("cobol_case", archetect_inflections::to_cobol_case);
    string_fn!("constant_case", archetect_inflections::to_screaming_snake_case);
    string_fn!("directory_case", archetect_inflections::to_directory_case);
    string_fn!("kebab_case", archetect_inflections::to_kebab_case);
    string_fn!("package_case", archetect_inflections::to_package_case);
    string_fn!("pascal_case", archetect_inflections::to_pascal_case);
    string_fn!("sentence_case", archetect_inflections::to_sentence_case);
    string_fn!("snake_case", archetect_inflections::to_snake_case);
    string_fn!("title_case", archetect_inflections::to_title_case);
    string_fn!("train_case", archetect_inflections::to_train_case);

    // Casing predicates.
    string_fn!("is_camel_case", archetect_inflections::is_camel_case);
    string_fn!("is_class_case", archetect_inflections::is_class_case);
    string_fn!("is_cobol_case", archetect_inflections::is_cobol_case);
    string_fn!("is_constant_case", archetect_inflections::is_screaming_snake_case);
    string_fn!("is_directory_case", archetect_inflections::is_directory_case);
    string_fn!("is_kebab_case", archetect_inflections::is_kebab_case);
    string_fn!("is_package_case", archetect_inflections::is_package_case);
    string_fn!("is_pascal_case", archetect_inflections::is_pascal_case);
    string_fn!("is_sentence_case", archetect_inflections::is_sentence_case);
    string_fn!("is_snake_case", archetect_inflections::is_snake_case);
    string_fn!("is_title_case", archetect_inflections::is_title_case);
    string_fn!("is_train_case", archetect_inflections::is_train_case);

    // Plurals and ordinals.
    string_fn!("pluralize", archetect_inflections::to_plural);
    string_fn!("singularize", archetect_inflections::to_singular);
    string_fn!("ordinalize", archetect_inflections::ordinalize);
    string_fn!("deordinalize", archetect_inflections::deordinalize);

    Ok(s)
}

// ---------------------------------------------------------------------------------------------
// path — pure, platform-agnostic path algebra (canonical `prova.path`; ambient only if injected)
// ---------------------------------------------------------------------------------------------

/// One separator convention for every path prova emits: `/`. These are STRING functions on
/// purpose — `std::path` renders `\` on Windows, which is exactly the class of output that broke
/// TOML-embedding, shell-quoting, and pattern-matching in proofs. Input accepts either separator
/// (and the Windows verbatim `\\?\` prefix); output is always `/`-normalized, so the same
/// assertions hold on every OS.
fn path_norm_seps(p: &str) -> String {
    p.strip_prefix(r"\\?\").unwrap_or(p).replace('\\', "/")
}

/// Render an OS path for emission to Lua: `/`-normalized on Windows (where the OS renders `\` and
/// canonicalization grows a `\\?\` prefix), byte-exact everywhere else — a unix filename may
/// legally CONTAIN `\`, so blanket replacement would corrupt it. Every path-PRODUCING API
/// (`fs.tempdir`, `fs.glob`, `ctx:tempdir`) must emit through this.
pub fn emit_path(p: &std::path::Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        path_norm_seps(&s)
    } else {
        s.into_owned()
    }
}

/// The root prefix of an already `/`-normalized path: `"//"` (UNC — the double slash is
/// load-bearing, the server/share are plain components under it), `"/"` (unix), `"X:/"` (drive),
/// or `""` (relative). What follows the prefix is plain components.
fn path_root(p: &str) -> &str {
    if p.starts_with("//") && !p[2..].starts_with('/') && p.len() > 2 {
        "//"
    } else if p.starts_with('/') {
        "/"
    } else if p.len() >= 3
        && p.as_bytes()[1] == b':'
        && p.as_bytes()[2] == b'/'
        && p.as_bytes()[0].is_ascii_alphabetic()
    {
        &p[..3]
    } else {
        ""
    }
}

fn path_is_absolute(p: &str) -> bool {
    !path_root(&path_norm_seps(p)).is_empty()
}

/// Strip trailing separators without eating a root ("a/b/" → "a/b", but "/" stays "/").
fn path_trim_trailing(p: &str) -> &str {
    let root = path_root(p);
    let mut end = p.len();
    while end > root.len() && p.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    &p[..end]
}

/// The last-component verbs (`dirname`/`basename`/`ext`/`stem`) — all lexical, all sharing the
/// normalize-then-split-at-the-last-separator shape.
fn add_path_component_fns(lua: &Lua, path: &Table) -> mlua::Result<()> {
    // path.dirname(p) — everything before the last component; "." for a bare name, the root for a
    // first-level entry ("/a" → "/", "C:/a" → "C:/").
    path.set(
        "dirname",
        lua.create_function(|_, p: String| {
            let s = path_norm_seps(&p);
            let s = path_trim_trailing(&s);
            let root = path_root(s);
            if s == root {
                return Ok(if root.is_empty() { ".".into() } else { root.to_string() });
            }
            match s.rfind('/') {
                None => Ok(".".to_string()),
                Some(i) if i < root.len() => Ok(root.to_string()),
                Some(i) => Ok(s[..i.max(root.len())].to_string()),
            }
        })?,
    )?;

    // path.basename(p) — the last component ("" for a bare root, which has none).
    path.set(
        "basename",
        lua.create_function(|_, p: String| {
            let s = path_norm_seps(&p);
            let s = path_trim_trailing(&s);
            let root = path_root(s);
            if s == root {
                return Ok(String::new());
            }
            Ok(match s.rfind('/') {
                None => s[root.len()..].to_string(),
                Some(i) => s[i + 1..].to_string(),
            })
        })?,
    )?;

    // path.ext(p) — the extension of the last component, WITHOUT the dot ("txt", not ".txt");
    // "" when there is none. A dotfile (".gitignore") is all stem, no extension.
    path.set(
        "ext",
        lua.create_function(|_, p: String| {
            let s = path_norm_seps(&p);
            let s = path_trim_trailing(&s);
            let base = s.rfind('/').map_or(s, |i| &s[i + 1..]);
            Ok(match base.rfind('.') {
                Some(i) if i > 0 => base[i + 1..].to_string(),
                _ => String::new(),
            })
        })?,
    )?;

    // path.stem(p) — the last component minus its extension ("b.tar.gz" → "b.tar").
    path.set(
        "stem",
        lua.create_function(|_, p: String| {
            let s = path_norm_seps(&p);
            let s = path_trim_trailing(&s);
            let base = s.rfind('/').map_or(s, |i| &s[i + 1..]);
            Ok(match base.rfind('.') {
                Some(i) if i > 0 => base[..i].to_string(),
                _ => base.to_string(),
            })
        })?,
    )?;

    Ok(())
}

/// The digest behind `fs.digest` and conduct identity (docs/plans/incremental-prova.md).
///
/// Content-addressed over the files matching `patterns`, each contributing its `/`-separated path
/// and its bytes, in sorted order — so the same tree answers identically on every OS and whatever
/// order the caller listed. A pattern matching nothing contributes its own ABSENCE rather than an
/// error: absence changes a build, so it must change the digest, and raising would make identity
/// unusable for the generated input that is not there yet.
pub(crate) fn digest_paths(patterns: &[String], root: Option<&Path>) -> String {
    use sha2::Digest as _;
    let mut entries: Vec<(String, Option<Vec<u8>>)> = Vec::new();
    for pattern in patterns {
        let resolved = match root {
            Some(r) if !path_is_absolute(pattern) => r.join(pattern).to_string_lossy().into_owned(),
            _ => pattern.clone(),
        };
        let mut matched = false;
        if let Ok(paths) = glob::glob(&resolved) {
            for p in paths.filter_map(Result::ok) {
                if p.is_file() {
                    matched = true;
                    let bytes = std::fs::read(&p).unwrap_or_default();
                    entries.push((emit_path(&p), Some(bytes)));
                }
            }
        }
        if !matched {
            entries.push((path_norm_seps(&resolved), None));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries.dedup_by(|a, b| a.0 == b.0);
    let mut hasher = sha2::Sha256::new();
    for (path, bytes) in &entries {
        hasher.update(path.as_bytes());
        match bytes {
            Some(b) => {
                hasher.update([1u8]);
                hasher.update((b.len() as u64).to_le_bytes());
                hasher.update(b);
            }
            None => hasher.update([0u8]),
        }
    }
    hex::encode(hasher.finalize())
}

/// The LOCATION-INDEPENDENT sibling of [`digest_paths`], for identity that outlives one checkout:
/// input-keyed reuse (docs/plans/resume.md#phase-2), where two checkouts of the same bytes must
/// share a key. Each matched file contributes its path RELATIVE to `root` (`/`-separated) — never
/// the absolute one — plus its length and bytes; a directory stands for everything under it; a
/// pattern matching nothing contributes its own text behind an absence marker, so a file appearing
/// or vanishing changes the answer. `digest_paths` stays absolute on purpose (conduct identity is
/// one run on one machine — see its pinned test); this is the one to reach for across trees.
/// A wildcard or a directory never reaches what the tree's `.gitignore` files ignore (see
/// [`walk_relative`]); a path named exactly counts whether ignored or not.
pub(crate) fn digest_paths_relative(patterns: &[String], root: &Path) -> String {
    use sha2::Digest as _;
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut absent: Vec<String> = Vec::new();
    let mut relative: Vec<String> = Vec::new();
    for pattern in patterns {
        if path_is_absolute(pattern) {
            // Outside the root: location-dependent by the author's own choice, globbed as written.
            if !take_absolute(pattern, &mut files) {
                absent.push(path_norm_seps(pattern));
            }
            continue;
        }
        let norm = path_norm_seps(pattern);
        let norm = norm.trim_start_matches("./").to_string();
        let named = root.join(&norm);
        if !has_glob_meta(&norm) && named.is_file() {
            // Named exactly: counted even when the tree ignores it (the author asked for it).
            files.push((norm, std::fs::read(&named).unwrap_or_default()));
        } else {
            relative.push(norm);
        }
    }
    if !relative.is_empty() {
        let (found, unmatched) = walk_relative(&relative, root);
        files.extend(found);
        absent.extend(unmatched);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.dedup_by(|a, b| a.0 == b.0);
    absent.sort();
    absent.dedup();
    let mut hasher = sha2::Sha256::new();
    let mut part = |bytes: &[u8]| {
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    for (path, bytes) in &files {
        part(b"file");
        part(path.as_bytes());
        part(bytes);
    }
    for pattern in &absent {
        part(b"absent");
        part(pattern.as_bytes());
    }
    hex::encode(hasher.finalize())
}

/// Whether a pattern holds a glob metacharacter (else it names one path).
fn has_glob_meta(pattern: &str) -> bool {
    pattern.contains(['*', '?', '[', '{'])
}

/// An absolute pattern's files, globbed as written (a directory stands for everything under it, and
/// a link for what it leads to).
fn take_absolute(pattern: &str, files: &mut Vec<(String, Vec<u8>)>) -> bool {
    let before = files.len();
    for p in glob::glob(pattern).into_iter().flatten().filter_map(Result::ok) {
        take_path(&p, &mut Vec::new(), files);
    }
    files.len() > before
}

/// The file at `p`, or every file under it. `inside` holds the directories entered to reach it, so a
/// link back to one of them ends there.
fn take_path(p: &Path, inside: &mut Vec<PathBuf>, files: &mut Vec<(String, Vec<u8>)>) {
    let rel = path_norm_seps(&p.to_string_lossy());
    if p.is_file() {
        files.push((rel, std::fs::read(p).unwrap_or_default()));
        return;
    }
    let real = std::fs::canonicalize(p).ok().filter(|r| r.is_dir() && !inside.contains(r));
    let Some(real) = real else {
        files.extend(unfollowed_link(p).map(|to| (rel, to)));
        return;
    };
    inside.push(real);
    for entry in std::fs::read_dir(p).into_iter().flatten().flatten() {
        take_path(&entry.path(), inside, files);
    }
    inside.pop();
}

/// What stands for a link that can't be followed (it leads nowhere, or back to a directory it is
/// in): where it points, so repointing it or giving it a target is a change like any other.
fn unfollowed_link(p: &Path) -> Option<Vec<u8>> {
    let to = std::fs::read_link(p).ok()?;
    Some(format!("link to {}", path_norm_seps(&to.to_string_lossy())).into_bytes())
}

/// The path a walk's error is about, where it names one.
fn path_of(error: &ignore::Error) -> Option<&Path> {
    match error {
        ignore::Error::WithPath { path, .. } => Some(path),
        ignore::Error::Loop { child, .. } => Some(child),
        ignore::Error::WithDepth { err, .. } | ignore::Error::WithLineNumber { err, .. } => path_of(err),
        _ => None,
    }
}

/// The files under `root` that root-relative `patterns` reach, and the patterns that reached none.
///
/// A file is reached when a pattern matches its path or one of its directories (a directory stands
/// for everything under it). The walk honours the `.gitignore` files INSIDE `root` and nothing
/// else (no global or per-checkout excludes, no files above `root`), so two checkouts of one tree
/// agree, and what the tree ignores is build output, never an input: a pattern like `Sources/**`
/// can no longer pull in a SwiftPM `.build/` or a cargo `target/` that changes every run, which
/// both costs the hash and keeps the key from ever matching. It reads only the directories a
/// pattern can reach, and never descends into `.git` or `.jj`.
///
/// A link is followed, and what it leads to is read under the link's own path: a verdict reads
/// through links, so a file changed behind one is a changed input. One that can't be followed
/// stands for where it points ([`unfollowed_link`]).
fn walk_relative(patterns: &[String], root: &Path) -> (Vec<(String, Vec<u8>)>, Vec<String>) {
    let matchers: Vec<(String, Option<globset::GlobMatcher>)> = patterns
        .iter()
        .map(|p| {
            let glob = globset::GlobBuilder::new(p.trim_end_matches('/')).literal_separator(true).build();
            (p.clone(), glob.ok().map(|g| g.compile_matcher()))
        })
        .collect();
    // The literal leading directories of each pattern: the walk enters a directory only on the way
    // to, or under, one of them.
    let bases: Vec<String> = patterns
        .iter()
        .map(|p| {
            let literal: Vec<&str> = p.split('/').take_while(|c| !has_glob_meta(c)).collect();
            literal.join("/")
        })
        .collect();
    let reachable = move |rel: &str| {
        bases
            .iter()
            .any(|b| b.is_empty() || b == rel || b.starts_with(&format!("{rel}/")) || rel.starts_with(&format!("{b}/")))
    };
    let root_owned = root.to_path_buf();
    let walk = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .git_ignore(true)
        .require_git(false)
        .parents(false)
        .follow_links(true)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name();
            if name == ".git" || name == ".jj" {
                return false;
            }
            let rel = e.path().strip_prefix(&root_owned).map(|r| path_norm_seps(&r.to_string_lossy()));
            !e.file_type().is_some_and(|t| t.is_dir()) || rel.is_ok_and(|r| reachable(&r))
        })
        .build();
    let mut hit = vec![false; matchers.len()];
    let mut files = Vec::new();
    for entry in walk {
        let (path, link) = match &entry {
            Ok(e) if e.file_type().is_some_and(|t| t.is_file()) => (e.path(), None),
            Ok(_) => continue,
            Err(e) => match path_of(e).and_then(|p| Some((p, unfollowed_link(p)?))) {
                Some((p, to)) => (p, Some(to)),
                None => continue,
            },
        };
        let Ok(rel) = path.strip_prefix(root).map(|r| path_norm_seps(&r.to_string_lossy())) else {
            continue;
        };
        let mut reached = false;
        for (i, (_, matcher)) in matchers.iter().enumerate() {
            let Some(m) = matcher else { continue };
            let mut candidate = rel.as_str();
            let hits = loop {
                if m.is_match(candidate) {
                    break true;
                }
                match candidate.rsplit_once('/') {
                    Some((parent, _)) => candidate = parent,
                    None => break false,
                }
            };
            if hits {
                hit[i] = true;
                reached = true;
            }
        }
        if reached {
            files.push((rel, link.unwrap_or_else(|| std::fs::read(path).unwrap_or_default())));
        }
    }
    let unmatched = matchers.iter().zip(&hit).filter(|(_, h)| !**h).map(|((p, _), _)| p.clone()).collect();
    (files, unmatched)
}

/// A digest over already-computed parts (a command, a nested digest) — the outer half of a conduct
/// identity. Length-prefixed so `("ab", "c")` and `("a", "bc")` cannot collide.
pub(crate) fn digest_of_parts(parts: &[&str]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    hex::encode(hasher.finalize())
}

fn make_path(lua: &Lua) -> mlua::Result<Table> {
    let path = lua.create_table()?;

    // path.join(a, b, …) — segments joined with `/`; empty segments contribute nothing, and an
    // absolute later segment resets the join (the std::path law: predictable, not surprising).
    path.set(
        "join",
        lua.create_function(|_, segments: mlua::Variadic<String>| {
            let mut out = String::new();
            for seg in segments.iter() {
                let seg = path_norm_seps(seg);
                if seg.is_empty() {
                    continue;
                }
                if out.is_empty() || path_is_absolute(&seg) {
                    out = seg;
                } else {
                    while out.ends_with('/') {
                        out.pop();
                    }
                    out.push('/');
                    out.push_str(seg.trim_start_matches('/'));
                }
            }
            Ok(out)
        })?,
    )?;

    add_path_component_fns(lua, &path)?;

    // path.normalize(p) — collapse `.`/`..`/duplicate separators, strip trailing slash, emit `/`.
    // Purely lexical (no filesystem): leading `..` in a relative path survives; `..` cannot climb
    // above a root. "" and a fully-collapsed relative path normalize to ".".
    path.set(
        "normalize",
        lua.create_function(|_, p: String| {
            let s = path_norm_seps(&p);
            let root = path_root(&s).to_string();
            let mut stack: Vec<&str> = Vec::new();
            for comp in s[root.len()..].split('/') {
                match comp {
                    "" | "." => {}
                    ".." => match stack.last() {
                        Some(&last) if last != ".." => {
                            stack.pop();
                        }
                        _ if !root.is_empty() => {} // cannot climb above a root
                        _ => stack.push(".."),
                    },
                    c => stack.push(c),
                }
            }
            let joined = stack.join("/");
            Ok(if root.is_empty() {
                if joined.is_empty() {
                    ".".to_string()
                } else {
                    joined
                }
            } else if joined.is_empty() {
                root
            } else {
                root + &joined
            })
        })?,
    )?;

    // path.is_absolute(p) — unix ("/…"), drive ("C:/…" or "C:\…"), and UNC ("//server/…") roots.
    path.set("is_absolute", lua.create_function(|_, p: String| Ok(path_is_absolute(&p)))?)?;

    Ok(path)
}

// ---------------------------------------------------------------------------------------------
// net
// ---------------------------------------------------------------------------------------------

fn make_net(lua: &Lua) -> mlua::Result<Table> {
    let net = lua.create_table()?;

    // net.free_port() → an OS-assigned free TCP port on 127.0.0.1. Bind to :0, read the assigned
    // port, and release it. The classic use is a dynamic port for a locally `shell.spawn`ed app (a
    // container gets its random host port from `docker.run` instead). There is an inherent race —
    // the port is free *now*, not guaranteed still free when the app binds — but in practice the
    // window is tiny and this is the standard approach.
    net.set(
        "free_port",
        lua.create_function(|_, ()| {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                .map_err(|e| mlua::Error::RuntimeError(format!("net.free_port: {e}")))?;
            let port =
                listener.local_addr().map_err(|e| mlua::Error::RuntimeError(format!("net.free_port: {e}")))?.port();
            Ok(port)
        })?,
    )?;

    // net.cidr(s) → a CIDR block: an address (a /32 or /128) or `network/bits`, IPv4 or IPv6, host
    // bits masked off. The proof side of addresses, routes and allocation blocks.
    net.set("cidr", lua.create_function(|_, s: String| Cidr::parse(&s).map_err(mlua::Error::RuntimeError))?)?;

    Ok(net)
}

/// A CIDR block: its network address (host bits masked off) and prefix length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cidr {
    network: std::net::IpAddr,
    bits: u8,
}

impl Cidr {
    pub(crate) fn parse(s: &str) -> Result<Cidr, String> {
        let (addr, bits) = match s.trim().split_once('/') {
            Some((a, b)) => (a, Some(b)),
            None => (s.trim(), None),
        };
        let ip: std::net::IpAddr = addr.parse().map_err(|_| format!("net.cidr: {s:?} is not an IP address or CIDR"))?;
        let max = if ip.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            None => max,
            Some(b) => b
                .parse::<u8>()
                .ok()
                .filter(|b| *b <= max)
                .ok_or_else(|| format!("net.cidr: {s:?}: the prefix length is 0 to {max}"))?,
        };
        Ok(Cidr { network: masked(ip, bits), bits })
    }

    fn version(&self) -> u8 {
        if self.network.is_ipv4() {
            4
        } else {
            6
        }
    }

    /// Whether `other` (an address, or a block) lies wholly within this block. Never across families.
    fn contains(&self, other: &Cidr) -> bool {
        self.version() == other.version() && other.bits >= self.bits && masked(other.network, self.bits) == self.network
    }

    /// Whether the two blocks share any address. Never across families.
    fn overlaps(&self, other: &Cidr) -> bool {
        let bits = self.bits.min(other.bits);
        self.version() == other.version() && masked(self.network, bits) == masked(other.network, bits)
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.network, self.bits)
    }
}

fn masked(ip: std::net::IpAddr, bits: u8) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let mask = if bits == 0 { 0 } else { u32::MAX << (32 - u32::from(bits)) };
            std::net::IpAddr::V4((u32::from(v4) & mask).into())
        }
        std::net::IpAddr::V6(v6) => {
            let mask = if bits == 0 { 0 } else { u128::MAX << (128 - u32::from(bits)) };
            std::net::IpAddr::V6((u128::from(v6) & mask).into())
        }
    }
}

/// A block from what a method was handed: another `net.cidr`, or its text.
fn cidr_arg(v: Value, what: &str) -> mlua::Result<Cidr> {
    match v {
        Value::String(s) => Cidr::parse(&s.to_str()?).map_err(mlua::Error::RuntimeError),
        Value::UserData(ud) => ud.borrow::<Cidr>().map(|c| *c),
        other => Err(mlua::Error::RuntimeError(format!(
            "{what} takes an address, a CIDR or a net.cidr, not a {}",
            other.type_name()
        ))),
    }
}

impl mlua::UserData for Cidr {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("network", |_, this| Ok(this.network.to_string()));
        fields.add_field_method_get("bits", |_, this| Ok(this.bits));
        fields.add_field_method_get("version", |_, this| Ok(this.version()));
        fields.add_field_method_get("prefix", |_, this| Ok(this.to_string()));
    }
    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("contains", |_, this, v: Value| Ok(this.contains(&cidr_arg(v, "contains")?)));
        methods.add_method("overlaps", |_, this, v: Value| Ok(this.overlaps(&cidr_arg(v, "overlaps")?)));
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| Ok(this.to_string()));
        methods.add_meta_method(mlua::MetaMethod::Eq, |_, this, other: mlua::AnyUserData| {
            Ok(other.borrow::<Cidr>().map(|o| *o == *this).unwrap_or(false))
        });
    }
}

// ---------------------------------------------------------------------------------------------
// tls — one certificate policy, shared by http/graphql, websocket and grpc
// ---------------------------------------------------------------------------------------------

/// Not a namespace and deliberately not a global: TLS is not a thing an author *calls*, it is two
/// options on the calls they already make (docs/design/architecture.md#tls-everywhere). Compiled
/// unconditionally so a build without the `tls` feature can still recognise those options and a
/// `https`/`wss` URL well enough to name what is missing.
mod tls;

// ---------------------------------------------------------------------------------------------
// http (async; `https://` with the `tls` feature — docs/design/architecture.md#tls-everywhere)
// ---------------------------------------------------------------------------------------------

#[cfg(feature = "http")]
mod http;

// ---------------------------------------------------------------------------------------------
// mock — the `mock` facet: an in-process stub/record server (`http.mock`)
// ---------------------------------------------------------------------------------------------

/// `http.mock` — the fourth facet, alongside `client` (attach to a real one), `container`
/// (provision a real one), and `wait_for` (probe one). It provisions a *fake* one: a real HTTP
/// server, in this process, that you stub, drive, and then assert on.
///
/// **It is not for the dependency you can run.** Prova's whole containerized-topology arc exists so
/// a test can drive the real thing; a mock earns its place on the boundary you cannot own (a partner
/// API), the behavior the real thing will not produce on demand (a 5xx, a timeout), and — the one
/// with no substitute — the *interaction itself*: a real dependency answers "did it work", never
/// "did we call it exactly once with the right idempotency key". See `docs/plans/mocks.md`.
///
/// **Handlers are Lua, and that is the point.** A stub's reply may be a table (terse) or a function
/// (general). The function runs on this very Lua state while the test coroutine that drove the SUT
/// is suspended — which is only possible because the engine is async to the ground (`engine.rs`:
/// bodies are `call_async`'d futures in a `FuturesUnordered`) and because `block_on_local` polls a
/// `LocalSet` alongside them. That is why there is no response-templating mini-language here: the
/// thing WireMock invented Handlebars to approximate is just a Lua closure.
///
/// **Readiness is a contract, as with `docker.run`'s `wait`.** The listener is bound *synchronously*
/// before `http.mock` returns, so the first request cannot race the bind and no caller needs a
/// `prova.retry`. In-process is what buys that — there is no daemon in the middle to lie about it.
#[cfg(feature = "mock")]
mod mock;

// ---------------------------------------------------------------------------------------------
// docker (testcontainers-style ephemeral dependencies, via the typed bollard daemon client)
// ---------------------------------------------------------------------------------------------

#[cfg(feature = "docker")]
pub(crate) mod docker;

// ---------------------------------------------------------------------------------------------
// sql (postgres/mysql/sqlite namespaces over one generic Connection via sqlx's `Any` driver)
// ---------------------------------------------------------------------------------------------

#[cfg(feature = "sqlite")]
mod sql;

// ---------------------------------------------------------------------------------------------
// grpc (async; native — no `grpcurl` binary. Plaintext-only in v1, like http.)
// ---------------------------------------------------------------------------------------------

// A *dynamic* gRPC client: it learns the server's schema at runtime via gRPC Server Reflection
// (so tests need no `.proto` files and no codegen), builds request messages from Lua tables against
// the fetched descriptors, invokes with a generic tonic codec over `DynamicMessage`, and decodes the
// reply back to a Lua table. This keeps prova a single self-contained binary — the whole point of
// going native instead of shelling out to `grpcurl`. The server must have reflection enabled; if it
// doesn't, `grpc.client` fails with a clear message (a proto-file path mode can layer on later).
#[cfg(feature = "grpc")]
mod grpc;

// ---------------------------------------------------------------------------------------------
// grpc_mock — the `mock` facet on the grpc namespace (`grpc.mock`)
// ---------------------------------------------------------------------------------------------

/// `grpc.mock` — a real gRPC server, in this process, that you stub and then assert on.
///
/// **The client's central trick does not invert, and that is the whole design problem.**
/// `grpc.client` needs no `.proto` because it learns the schema *from the server* over reflection. A
/// mock **is** the server: there is nobody to learn from, so it must be told. `proto` compiles a
/// `.proto` at runtime via `protox` — pure Rust, no `protoc` on PATH, which keeps the module's
/// promise ("no codegen") intact on the server side too. (A `FileDescriptorSet` and harvesting from
/// a live service are the other two sources; see `docs/plans/mocks.md` §6.)
///
/// **The mock serves reflection itself**, from the real `tonic-reflection` server. That is what lets
/// the *unmodified* `grpc.client` drive it with no special case — and it is the honest bar: if the
/// real client cannot tell the mock from a server, it is a server.
///
/// **Lua handlers survive the trip to HTTP/2**, which was not obvious. Two properties make it work,
/// and both are load-bearing: `tonic::server::UnaryService::Future` carries **no `Send` bound** (only
/// the request body must be Send, and hyper's `Incoming` is), and hyper's http2 delegates spawning to
/// a generic `E: Executor` that is likewise unbounded — so a `LocalExec` built on `spawn_local` keeps
/// the whole connection on the Lua thread. Reflection, which never touches Lua, is free to keep its
/// `Send` boxed future right next to it.
#[cfg(feature = "grpc-mock")]
mod grpc_mock;

// ---------------------------------------------------------------------------------------------
// yaml (sync — decode YAML text to Lua values; the counterpart to http's `:json()`)
// ---------------------------------------------------------------------------------------------

// A general capability for a cloud-oriented, polyglot world: k8s manifests, CI configs, and compose
// files are all YAML. `yaml.decode` handles a single document; `yaml.decode_all` handles a
// multi-document stream (`---`-separated), which is exactly what Kubernetes manifests use.
//
// The `_all` pair is the one place a format module carries more than decode/encode, and it earns it:
// `---` streams are a real YAML feature with no analogue in json/toml/csv. The suffix — rather than a
// separate verb — is what keeps the extra capability inside the one naming rule (see `format_names`).
#[cfg(feature = "yaml")]
mod yaml;

// ---------------------------------------------------------------------------------------------
// graphql (async; POST { query, variables } → { data, errors } over HTTP — the third transport)
// ---------------------------------------------------------------------------------------------

// GraphQL is one endpoint spoken over HTTP POST, so this is a thin, consistent layer: a client bound
// to a URL + headers, with `:query` (the happy path — returns `data`, raises if the response carries
// `errors`) and `:execute` (the full `{ data, errors, status }` envelope, for asserting on errors) —
// mirroring the grpc module's `call` / `call_status`. Queries and mutations share the transport.
#[cfg(feature = "graphql")]
mod graphql;

/// The path algebra and filter boundaries, in their own file: `modules.rs` is a large module
/// already, and the tests are the part that can move without splitting the implementation.
#[cfg(test)]
#[path = "modules/path_tests.rs"]
mod path_tests;

#[cfg(test)]
mod identity_tests {
    use super::*;

    /// A distinct directory per call. The first version keyed the name on file count and name
    /// lengths, which collided for two trees of the same shape — so a test that meant to compare
    /// two trees compared one tree with itself, and "no difference" looked like a product bug.
    fn tree(files: &[(&str, &str)]) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "prova-digest-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, body) in files {
            let p = dir.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        dir
    }

    fn digest(dir: &std::path::Path, patterns: &[&str]) -> String {
        digest_paths(&patterns.iter().map(|s| s.to_string()).collect::<Vec<_>>(), Some(dir))
    }

    /// Conduct identity decides whether two conducts are the SAME QUESTION and may share one
    /// execution. So a digest that answers differently for the same tree makes a cache useless,
    /// and one that answers identically for different trees hands a stale verdict to a caller who
    /// asked something else — a green that was never earned.
    #[test]
    fn the_same_tree_answers_identically_whatever_order_it_was_asked_in() {
        let dir = tree(&[("a.txt", "alpha"), ("b.txt", "beta")]);
        let one = digest(&dir, &["a.txt", "b.txt"]);
        let other = digest(&dir, &["b.txt", "a.txt"]);
        assert_eq!(one, other, "pattern order is not part of the question");
        assert_eq!(one, digest(&dir, &["*.txt"]), "…nor is how the files were named");
    }

    /// The framing guard, and the reason the length prefix exists: without it a hasher fed
    /// `"ab" + ""` and `"a" + "b"` sees one byte stream, so two different trees collide and the
    /// second one silently inherits the first's verdict.
    #[test]
    fn content_that_concatenates_the_same_still_digests_differently() {
        let split = tree(&[("x/1.txt", "a"), ("x/2.txt", "b")]);
        let joined = tree(&[("y/1.txt", "ab"), ("y/2.txt", "")]);
        assert_ne!(
            digest(&split, &["x/*.txt"]),
            digest(&joined, &["y/*.txt"]),
            "the length prefix keeps the boundary between files"
        );
        // Same property one level up, where a conduct's command and its input digest meet.
        assert_ne!(digest_of_parts(&["ab", "c"]), digest_of_parts(&["a", "bc"]), "and again for the outer identity");
    }

    /// A file's PATH is part of the question, not just its bytes — moving content changes what is
    /// being built, so it must change the answer. Asserted WITHIN one tree, because comparing two
    /// trees would also vary their roots and prove nothing about the path.
    #[test]
    fn moving_content_changes_the_digest_even_though_the_bytes_are_the_same() {
        let dir = tree(&[("src/main.rs", "fn main() {}"), ("lib/main.rs", "fn main() {}")]);
        assert_ne!(
            digest(&dir, &["src/*.rs"]),
            digest(&dir, &["lib/*.rs"]),
            "same bytes, different place, different question"
        );
    }

    /// The digest carries each file's ABSOLUTE path, so the same tree at two locations answers
    /// differently. Pinned as the CURRENT contract rather than endorsed: it is right for the use
    /// this exists for — conduct identity within one run, on one machine, where two conducts of
    /// one question must share an execution — and it is a trap for anything that outlives that,
    /// since two checkouts of one commit would never share a cached verdict.
    /// See agent-ergonomics.md#digest-identity-is-location-dependent.
    #[test]
    fn the_same_content_at_two_locations_digests_differently() {
        let here = tree(&[("only.txt", "same bytes")]);
        let there = tree(&[("only.txt", "same bytes")]);
        assert_ne!(
            digest(&here, &["only.txt"]),
            digest(&there, &["only.txt"]),
            "location is part of the identity today"
        );
    }

    /// Absence is a fact about the build, so it is IN the digest. A pattern that matches nothing
    /// today and a file tomorrow must not answer the same, or a generated input appearing would
    /// replay a verdict computed without it.
    #[test]
    fn a_pattern_that_matches_nothing_still_contributes_its_absence() {
        let empty = tree(&[("keep.txt", "x")]);
        let absent = digest(&empty, &["generated.rs"]);

        let filled = tree(&[("keep.txt", "x"), ("generated.rs", "// now it exists")]);
        assert_ne!(absent, digest(&filled, &["generated.rs"]), "appearing changes the answer");
        assert!(!absent.is_empty(), "and absence is not an error");
    }

    /// Editing a byte changes the answer — the property every other one is only useful because of.
    #[test]
    fn changed_content_changes_the_digest() {
        let before = tree(&[("only.txt", "one")]);
        let d1 = digest(&before, &["only.txt"]);
        std::fs::write(before.join("only.txt"), "two").unwrap();
        assert_ne!(d1, digest(&before, &["only.txt"]));
    }

    fn rel_digest(dir: &std::path::Path, patterns: &[&str]) -> String {
        digest_paths_relative(&patterns.iter().map(|s| s.to_string()).collect::<Vec<_>>(), dir)
    }

    /// Input-keyed reuse exists so two checkouts of the same bytes share one verdict — so the
    /// RELATIVE digest must answer identically for the same tree at two locations, the exact
    /// property `digest_paths` deliberately lacks (pinned above).
    #[test]
    fn the_relative_digest_is_the_same_for_the_same_bytes_at_two_locations() {
        let here = tree(&[("src/a.txt", "same bytes"), ("src/b.txt", "more")]);
        let there = tree(&[("src/a.txt", "same bytes"), ("src/b.txt", "more")]);
        assert_eq!(rel_digest(&here, &["src/*.txt"]), rel_digest(&there, &["src/*.txt"]));
        assert_eq!(
            rel_digest(&here, &["src"]),
            rel_digest(&there, &["src/**/*"]),
            "a directory stands for everything under it"
        );
    }

    /// …and every other property a key needs still holds: an edit, a move, an absence, a framing.
    #[test]
    fn the_relative_digest_changes_with_bytes_paths_and_absence() {
        let dir = tree(&[("src/a.txt", "one"), ("lib/a.txt", "one")]);
        let before = rel_digest(&dir, &["src/a.txt"]);
        assert_ne!(before, rel_digest(&dir, &["lib/a.txt"]), "same bytes elsewhere is another question");
        std::fs::write(dir.join("src/a.txt"), "two").unwrap();
        assert_ne!(before, rel_digest(&dir, &["src/a.txt"]), "an edit changes the key");

        let missing = rel_digest(&dir, &["src/a.txt", "src/gen.txt"]);
        assert_ne!(missing, rel_digest(&dir, &["src/a.txt"]), "a missing path is part of the answer");
        std::fs::write(dir.join("src/gen.txt"), "").unwrap();
        assert_ne!(
            missing,
            rel_digest(&dir, &["src/a.txt", "src/gen.txt"]),
            "and its appearing, even empty, changes it again"
        );
        let split = tree(&[("x/1", "a"), ("x/2", "b")]);
        let joined = tree(&[("x/1", "ab"), ("x/2", "")]);
        assert_ne!(rel_digest(&split, &["x/*"]), rel_digest(&joined, &["x/*"]), "framed");
    }

    /// What the tree ignores is build output: a wildcard or a directory never reaches it, so a
    /// build writing under `.build/` (SwiftPM) or `target/` changes neither the key nor its cost.
    #[test]
    fn a_wildcard_never_reaches_what_the_tree_ignores() {
        let clean = tree(&[(".gitignore", ".build/\n*.log\n"), ("pkg/Sources/a.swift", "a")]);
        let built = tree(&[
            (".gitignore", ".build/\n*.log\n"),
            ("pkg/Sources/a.swift", "a"),
            ("pkg/Sources/.build/debug/a.o", "object bytes"),
            ("pkg/Sources/run.log", "noise"),
        ]);
        for pattern in ["pkg/Sources/**", "pkg/Sources", "pkg/**/*", "**/*.swift"] {
            assert_eq!(rel_digest(&clean, &[pattern]), rel_digest(&built, &[pattern]), "{pattern}");
        }
        std::fs::write(built.join("pkg/Sources/a.swift"), "b").unwrap();
        assert_ne!(
            rel_digest(&clean, &["pkg/Sources/**"]),
            rel_digest(&built, &["pkg/Sources/**"]),
            "a source edit still counts"
        );
    }

    /// A nested `.gitignore` rules its own directory; a path NAMED exactly counts even when ignored
    /// (the author asked for that file), and `.git`/`.jj` are never read.
    #[test]
    fn a_named_path_counts_even_when_ignored_and_nested_ignores_apply() {
        let dir = tree(&[
            (".gitignore", "Package.resolved\n"),
            ("Package.resolved", "pins v1"),
            ("state/.gitignore", "*\n"),
            ("state/lock", "x"),
            (".jj/repo/store", "y"),
            ("src/a.rs", "a"),
        ]);
        let named = rel_digest(&dir, &["Package.resolved"]);
        std::fs::write(dir.join("Package.resolved"), "pins v2").unwrap();
        assert_ne!(named, rel_digest(&dir, &["Package.resolved"]), "an ignored file named exactly is hashed");
        let all = rel_digest(&dir, &["**"]);
        std::fs::write(dir.join("state/lock"), "changed").unwrap();
        std::fs::write(dir.join(".jj/repo/store"), "changed").unwrap();
        assert_eq!(all, rel_digest(&dir, &["**"]), "nested-ignored state and .jj are not inputs");
    }

    /// One file matched by two patterns is one contribution: a caller listing `src/*.rs` and
    /// `src/main.rs` asked one question, and the digest must not depend on how they spelled it.
    #[test]
    fn a_file_matched_twice_counts_once() {
        let dir = tree(&[("src/main.rs", "fn main() {}")]);
        assert_eq!(
            digest(&dir, &["src/*.rs"]),
            digest(&dir, &["src/*.rs", "src/main.rs"]),
            "overlapping patterns are the same question"
        );
    }
}

#[cfg(test)]
mod cidr_tests {
    use super::Cidr;

    fn c(s: &str) -> Cidr {
        Cidr::parse(s).unwrap()
    }

    #[test]
    fn parse_masks_host_bits_and_defaults_to_a_host() {
        assert_eq!(c("10.1.2.3/8").to_string(), "10.0.0.0/8");
        assert_eq!(c("100.94.224.191").to_string(), "100.94.224.191/32");
        assert_eq!(c("2001:db8::1/32").to_string(), "2001:db8::/32");
        assert_eq!(c("::1").to_string(), "::1/128");
        assert_eq!(c("0.0.0.0/0").to_string(), "0.0.0.0/0");
        for bad in ["10.0.0.0/33", "::/129", "10.0.0.0/x", "not-an-ip", "10.0.0/8", ""] {
            assert!(Cidr::parse(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn contains_addresses_and_blocks_within_never_across_families() {
        assert!(c("100.94.224.0/19").contains(&c("100.94.224.191")));
        assert!(!c("100.94.224.0/19").contains(&c("100.94.192.1")));
        assert!(c("10.0.0.0/8").contains(&c("10.2.0.0/16")));
        assert!(!c("10.2.0.0/16").contains(&c("10.0.0.0/8")), "a wider block is not within a narrower one");
        assert!(c("0.0.0.0/0").contains(&c("203.0.113.7")));
        assert!(c("fd00::/8").contains(&c("fd12:3456::1")));
        assert!(!c("0.0.0.0/0").contains(&c("::1")), "never across families");
    }

    #[test]
    fn overlaps_is_symmetric_and_family_bound() {
        assert!(c("10.0.0.0/8").overlaps(&c("10.2.0.0/16")));
        assert!(c("10.2.0.0/16").overlaps(&c("10.0.0.0/8")));
        assert!(!c("10.0.0.0/16").overlaps(&c("10.1.0.0/16")));
        assert!(!c("0.0.0.0/0").overlaps(&c("::/0")));
    }
}
