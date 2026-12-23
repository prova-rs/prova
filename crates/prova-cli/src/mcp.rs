//! `prova mcp` — serve Prova as an MCP stdio server (phases 2 + 3 of docs/design/mcp-mode.md).
//!
//! The server resolves the prova home / manifest / plugins ONCE at startup, exactly like the run
//! path, then exposes the CLI-parity tools over newline-delimited JSON-RPC on stdio:
//!
//!   * `run`  ↔ `prova` with the selection flags (`-k` / `--tags` / `--node` / `--last-failed`)
//!   * `list` ↔ `prova --list` (same selection)
//!   * `eval` ↔ `prova eval '<code>'`
//!
//! plus the **warm topology tools** — the MCP-only capability:
//!
//!   * `up { name }`     provision a named topology once, INSIDE the server, and hold it
//!   * `run/eval { topology }`  resolve the held instance (same live Lua values) — warm re-runs
//!   * `status {}` / `down { name }`  list what's held / run the one true teardown
//!
//! Warm threading design: an `mlua::Lua` is `!Send`, so each held topology lives on its own
//! **holder thread** that owns the `HeldTopology` (Lua state + runtime + parked teardowns) for its
//! whole life. Tool handlers talk to it over an mpsc command channel (`WarmCmd`), so provisioning,
//! warm runs, warm evals, and teardown all execute on the thread that owns the Lua. The server
//! keeps only `Send` data per holder (endpoints, the command sender, the join handle). Ownership:
//! warm runs never reap the held instance — only `down` or server shutdown (stdin EOF, which
//! hangs up every command channel and joins the holders, each tearing down on its way out) do.
//!
//! Every tool returns ONE text content item whose text is compact JSON — the stable machine
//! contract. The connection's `instructions` are ONE short paragraph ([`INSTRUCTIONS`]) naming the
//! first move and pointing at `learn`, which serves the embedded agent skill whole
//! (`learn { topic = "skill" }`). The stdio transport owns stdout: every diagnostic goes to
//! stderr, and stdin EOF is a clean shutdown (exit 0).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    AnnotateAble, CallToolResult, Content, Implementation, ListResourcesResult, PaginatedRequestParams, RawResource,
    ReadResourceRequestParams, ReadResourceResult, Resource, ResourceContents, ServerCapabilities, ServerInfo,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::stdio;
use rmcp::{tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler, ServiceExt};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;

use crate::home::Home;
use crate::manifest::{SuiteDecl, TopologyDecl};
use crate::packages;
use prova_core::{
    discover_files, discover_path_with, eval_snippet, hold_topology, run_suites, Endpoint, Event, Outcome, PortMode,
    Reporter, Selection, XdgSystemLayout,
};

/// The `*_blocking` tool bodies, split out to keep this file under the size gate (see the module).
mod blocking;
use blocking::{
    attest_blocking, capabilities_blocking, capture_blocking, down_blocking, eval_blocking, evidence_blocking,
    list_blocking, owed_blocking, packages_blocking, reminders_blocking, run_blocking, specs_blocking, status_blocking,
    switches_blocking, up_blocking, warm_eval_blocking, warm_holds, warm_run_blocking,
};

/// A plant as a named job: `run { falsify, patch }` and `job`.
mod planting;
use planting::{asks_plant, job_blocking, start_plant_blocking};

/// The startup package, resolved once and never from a planted tree.
mod snapshot;
use snapshot::Snapshot;

/// The server's environment: filesystem layout, how it was started, and, resolved once, its startup
/// package ([`Snapshot`]).
fn resolve_mcp_env(
    profile: Option<String>,
    manifest_path: Option<String>,
    cli_packages: Vec<String>,
    clock: &prova_clock::Clock,
) -> Result<Arc<McpEnv>, ExitCode> {
    let layout = match XdgSystemLayout::new() {
        Ok(layout) => layout,
        Err(err) => {
            prova_core::errln!("prova: cannot determine home directories: {err}");
            return Err(crate::exit::host());
        }
    };
    let env = McpEnv {
        layout,
        manifest_path,
        profile,
        cli_packages,
        snapshot: std::sync::OnceLock::new(),
        clock: clock.clone(),
    };
    env.start()?;
    Ok(Arc::new(env))
}

/// `prova mcp [--profile NAME] [--manifest PATH] [-P name=source]` — resolve the environment once
/// (same home/manifest/plugins resolution as the run path), then serve until the client hangs up.
pub fn run(args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    let mut profile: Option<String> = None;
    let mut manifest_path: Option<String> = None;
    let mut cli_packages: Vec<String> = Vec::new();

    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if let Some(v) = crate::value_flag(&arg, &mut it, &["--profile", "-p"]) {
            profile = Some(v);
            continue;
        }
        if let Some(v) = crate::value_flag(&arg, &mut it, &["--manifest"]) {
            manifest_path = Some(v);
            continue;
        }
        if let Some(v) = crate::value_flag(&arg, &mut it, &["--package", "-P", "--plugin"]) {
            if arg.starts_with("--plugin") {
                prova_core::errln!("prova: `--plugin` is deprecated — use `--package` (retires at 1.0)");
            }
            cli_packages.push(v);
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova mcp [--profile NAME] [--manifest PATH] [-P name=source]\n\
                     \n\
                     serve Prova as an MCP stdio server. Tools mirror the CLI one-to-one:\n\
                     \x20 run   {{ keywords?, keyword_excludes?, tags?, tag_excludes?, nodes?,\n\
                     \x20         last_failed?, promises?, due?, profile?, jobs?,\n\
                     \x20         topology?, package?, falsify?, patch?, runs?, cases? }}\n\
                     \x20                                            ↔  prova + selection flags\n\
                     \x20 job   {{ name, wait_s?, package? }}         what became of a plant `run` started\n\
                     \x20 list  {{ same selection fields, package? }}  ↔  prova --list\n\
                     \x20 eval  {{ code, topology?, package? }}       ↔  prova eval '<code>'\n\
                     \x20 up/down/status · evidence/owed {{ package? }} · attest {{ address, package? }}\n\
                     \x20 introspect {{ filter?, package? }} · learn {{ topic?, package? }}\n\
                     \n\
                     the environment (home, manifest, plugins) resolves once at startup from the\n\
                     working directory, exactly like a CLI run; `package` retargets a single call.\n\
                     `topology` runs WARM against an instance held by a prior `up`. The connection's\n\
                     instructions are one paragraph pointing at `learn`; `learn {{ topic = \"skill\" }}`\n\
                     serves the whole embedded agent skill."
                );
                return ExitCode::SUCCESS;
            }
            other => {
                prova_core::errln!("prova mcp: unexpected argument {other:?}");
                return crate::exit::config();
            }
        }
    }

    let env = match resolve_mcp_env(profile, manifest_path, cli_packages, clock) {
        Ok(env) => env,
        Err(code) => return code,
    };

    // A current-thread runtime, deliberately: warm tools are stateful (up → run → down), so tool
    // side-effects must apply in the order requests arrive on stdin. On one scheduler thread each
    // dispatched request reaches the shared `run_lock` (a FIFO mutex) before the reader dispatches
    // the next, which preserves arrival order end to end. Blocking engine work still runs off-
    // thread via `spawn_blocking`.
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => {
            prova_core::errln!("prova mcp: cannot start async runtime: {err}");
            return crate::exit::host();
        }
    };

    // The warm-topology registry outlives the connection: after stdin EOF the server is still the
    // holder of record for anything not yet `down`ed, and must reap it before exiting.
    let warm: WarmRegistry = Arc::new(Mutex::new(HashMap::new()));

    let result = runtime.block_on({
        let warm = warm.clone();
        async move {
            let service = ProvaMcpServer::new(env, warm).serve(stdio()).await?;
            // Hold until the client disconnects; stdin EOF is a clean close, hence a clean exit.
            service.waiting().await?;
            Ok::<(), Box<dyn std::error::Error>>(())
        }
    });

    // Clean shutdown = clean teardown: hang up each remaining holder's command channel (its loop
    // exits and runs the held scope's teardowns on its own thread) and wait for it to finish.
    // Recover a poisoned registry: teardown must still run — a holder that panicked is exactly
    // when its held topology most needs reaping.
    let leftovers: Vec<(String, WarmHandle)> =
        warm.lock().unwrap_or_else(std::sync::PoisonError::into_inner).drain().collect();
    for (name, handle) in leftovers {
        prova_core::errln!("prova mcp: tearing down held topology {name:?} on shutdown");
        drop(handle.tx);
        if handle.join.join().is_err() {
            prova_core::errln!("prova mcp: holder thread for topology {name:?} panicked during teardown");
        }
    }

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            prova_core::errln!("prova mcp: {err}");
            ExitCode::FAILURE
        }
    }
}

/// What every tool call shares (read-only): how the server was started, and its startup package.
struct McpEnv {
    layout: XdgSystemLayout,
    /// `--manifest`, as the server was started.
    manifest_path: Option<String>,
    /// `--profile`, as the server was started: what a plant's child resolves with when its call names none.
    profile: Option<String>,
    /// `-P name=source` server args, re-layered when a call re-resolves with a `profile`.
    cli_packages: Vec<String>,
    /// The startup package, once resolved ([`McpEnv::snapshot`]).
    snapshot: std::sync::OnceLock<Snapshot>,
    /// The one clock main made (docs/design/clock.md#one-clock), for every call this server answers.
    clock: prova_clock::Clock,
}

/// The manifest-resolved inputs one tool call runs with.
struct CallEnv {
    /// The home this call resolved against — the server's, or a `package`'s. Carried so
    /// `engine_config` roots `prova.root`/`prova.home` at the package the call actually targets.
    home: Home,
    base_dir: PathBuf,
    proofs: Vec<String>,
    declared: BTreeMap<String, SuiteDecl>,
    jobs: usize,
    dependencies: packages::ResolvedPackages,
    /// This call's registered capabilities — the startup set, or the package's own on a `package`
    /// re-resolve. Never the process's: capabilities are per-resolve, not global.
    capabilities: prova_core::Capabilities,
    /// The call's `[topologies]` registrations — what `up` may stand up (and nothing else).
    topologies: BTreeMap<String, TopologyDecl>,
    /// The resolution's thrown switches — a `run` call unions its own `switches` argument on top
    /// (docs/design/manifest.md#switches-not-env-capabilities).
    switches: Vec<String>,
}

impl McpEnv {
    /// The startup resolution — or a fresh one when the call names a `profile` (the MCP analogue
    /// of `--profile`, which changes what the manifest resolves to).
    /// Locate the home a call targets: the server's startup home by default — the **affinity**, the
    /// way a shell is "in" a directory — or a caller-supplied `package`, resolved exactly as a CLI
    /// run from there would (walking up, checking each ancestor's `prova/` child).
    ///
    /// The affinity is a default, not a cage: an agent works across repos, and it *creates* packages.
    /// A supplied `package` also always resolves FRESH, which is the escape hatch for the startup
    /// snapshot — scaffold a `prova.toml` and target it in the same session, no restart.
    fn locate(&self, package: Option<&str>) -> Result<Option<Home>, String> {
        let Some(p) = package else {
            return self.startup_home();
        };
        let path = Path::new(p);
        if path.is_file() {
            return Ok(Some(crate::home::from_manifest_path(path)));
        }
        if !path.is_dir() {
            return Err(format!("package {p:?} is not a directory or a manifest file"));
        }
        crate::home::find(path).map_err(|e| e.to_string())
    }

    fn resolve_call(&self, profile: Option<&str>, package: Option<&str>) -> Result<CallEnv, String> {
        let located = self.locate(package)?;
        let home = located.as_ref().ok_or_else(|| match package {
            Some(p) => format!("no prova.toml found in {p:?} or any parent"),
            None => "no prova.toml found in this directory or any parent".to_string(),
        })?;
        // The startup snapshot is only valid for the startup home with no profile override.
        match if package.is_some() { Some(profile.unwrap_or_default()) } else { profile } {
            None => {
                let startup = self.snapshot()?;
                Ok(CallEnv {
                    home: home.clone(),
                    base_dir: home.dir.clone(),
                    proofs: startup.proofs.clone(),
                    declared: startup.declared.clone(),
                    jobs: startup.jobs,
                    dependencies: startup.dependencies.clone(),
                    capabilities: startup.capabilities.clone(),
                    topologies: startup.topologies.clone(),
                    switches: startup.switches.clone(),
                })
            }
            Some(p) => {
                let p = if p.is_empty() { None } else { Some(p.to_string()) };
                // `resolve_from_manifest` reports detail on stderr (the diagnostic channel).
                let mut run = crate::resolve_from_manifest(
                    home,
                    p.clone(),
                    None,
                    None,
                    None,
                    &self.layout,
                    false,
                    false,
                    true,
                    &[],
                    &self.clock,
                )
                .map_err(|_| {
                    format!(
                        "could not resolve manifest at {} (profile {p:?}) — details on the server's stderr",
                        home.manifest.display()
                    )
                })?;
                crate::layer_cli_packages(&self.cli_packages, &self.layout, &run.sources, &mut run.dependencies)
                    .map_err(|_| "could not resolve --plugin entries (details on the server's stderr)".to_string())?;
                Ok(CallEnv {
                    home: home.clone(),
                    base_dir: home.dir.clone(),
                    proofs: run.proofs,
                    declared: run.suites,
                    jobs: run.jobs,
                    dependencies: run.dependencies,
                    capabilities: run.capabilities,
                    topologies: run.topologies,
                    switches: run.switches,
                })
            }
        }
    }
}

/// Selection fields shared by `run` and `list` — the MCP mirror of the CLI's
/// `-k` / `--tags` / `--node` / `--last-failed` / `--profile`.
#[derive(Deserialize, JsonSchema, Default)]
struct SelectionArgs {
    /// Select nodes whose path contains any of these substrings (CLI `-k PATTERN`).
    keywords: Option<Vec<String>>,
    /// Exclude nodes whose path contains any of these substrings (CLI `-k '!PATTERN'`).
    keyword_excludes: Option<Vec<String>>,
    /// Select nodes tagged with any of these tags (CLI `--tags a,b`).
    tags: Option<Vec<String>>,
    /// Exclude nodes tagged with any of these tags (CLI `--tags '!tag'`).
    tag_excludes: Option<Vec<String>>,
    /// Select exact node paths (CLI `--node PATH`) — re-run precisely what a report named.
    nodes: Option<Vec<String>>,
    /// Select the proofs whose `covers` discharge these claims (CLI `--covering`): a full address
    /// (`docs/x.md#id`), a bare id, or a whole doc path — the slice's acceptance gate as a
    /// selector. See learn { topic = "claims" }.
    covering: Option<Vec<String>>,
    /// Also select the nodes that failed in the previous run (CLI `--last-failed`).
    last_failed: Option<bool>,
    /// Throw opt-in switches for this run (CLI `-s a,b`): authorize tests carrying
    /// `switch = "<class>"`, which are otherwise held back — deselected, never skipped
    /// (docs/design/manifest.md#switches-not-env-capabilities). Unions with the manifest's
    /// `[run]`/profile `switches`.
    switches: Option<Vec<String>>,
    /// Select ONLY promised tests — the open promise surface (CLI `--promises`). Composes with
    /// `list` to enumerate the surface without running; an empty selection there means the
    /// burndown is complete. See `learn { topic = "promises" }`.
    promises: Option<bool>,
    /// Run the falsification pass: select only tests declaring `falsified_by`, apply the mutation,
    /// and invert the verdict — a body that survives its own falsifier is vacuous and fails. The
    /// CLI's `prova falsify`.
    falsify: Option<bool>,
    /// Manifest profile to resolve for this call (CLI `--profile NAME`).
    profile: Option<String>,
    /// Target ANOTHER suite: a directory to resolve from (as a CLI run there would — walking up,
    /// checking each ancestor's `prova/` child), or a manifest path. Omit to use the server's
    /// startup package. A `package` always resolves fresh, so a manifest you just created or edited
    /// is picked up without restarting the server.
    package: Option<String>,
}

#[derive(Deserialize, JsonSchema, Default)]
struct RunRequest {
    #[serde(flatten)]
    selection: SelectionArgs,
    /// Promises fall due (CLI `--due`): open promises report as REAL failures with full
    /// detail instead of the CI-green `spec` outcome. The implementing agent's inner loop is
    /// `promises = true, due = true`; `due` alone refuses any open promise in the whole run.
    /// `due` is the deprecated spelling (retires at 1.0).
    #[serde(alias = "due")]
    due: Option<bool>,
    /// What an unmet `requires` makes of a test (CLI `--requires`, env `PROVA_REQUIRES`): `"skip"`
    /// (the default; it skips, naming why) or `"strict"` (a gate's mode: an infra failure of kind
    /// `requires-unmet`, never a skip that reads as a pass).
    requires: Option<String>,
    /// The paths a change touches (CLI `--touched`), package-root-relative unless absolute: run each
    /// test whose declared `inputs` or own proof file meet one, and every test that declares none or
    /// is live. The answer's `touched` says how many met, ran regardless and were left.
    touched: Option<Vec<String>>,
    /// Run up to N suites concurrently (CLI `--jobs N`). Ignored for warm runs (one held state).
    jobs: Option<u32>,
    /// Run WARM against a topology held by a prior `up`: `t:use(<topology>)` resolves the held
    /// live instance instead of provisioning — millisecond re-runs. The topology must already be
    /// held; this never provisions implicitly.
    topology: Option<String>,
    /// With `falsify = true`: plant this unified diff in the CLEAN working tree and judge the selection
    /// under it (CLI `prova tests falsify --patch <diff>`). A path; a relative one is read from `package`
    /// (or the server's directory). The plant runs as a detached job: the call answers at once with its
    /// name, and `job { name }` says what became of it.
    patch: Option<String>,
    /// Judge the plant over N runs, each its own run id (CLI `--runs N`; default 1, at most 32).
    runs: Option<u32>,
    /// A deputed conduct's adopted cases the plant must turn red, judged one by one (CLI `--case`,
    /// repeatable): substrings of `suite#name`.
    cases: Option<Vec<String>>,
    /// A test this call runs that has never failed by its own assertion (CLI `--never-seen-red`): `"fail"` (the
    /// default) marks an otherwise green answer an error, naming each; `"warn"` names them without it.
    never_seen_red: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct JobRequest {
    /// The job's name, as `run { falsify = true, patch }` answered it.
    name: String,
    /// How many seconds to wait, inside this call, for the job to end: 10 by default, 20 at most, 0 to
    /// look once. The answer comes as soon as it ends.
    wait_s: Option<u64>,
    /// The `package` the job was started with. Omit to ask in the server's startup package.
    package: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct EvalRequest {
    /// Lua snippet, evaluated in the full prova environment (built-in modules, declared plugins
    /// via require(), a real transient `ctx`). A bare expression or statements with `return`.
    code: String,
    /// Evaluate WARM inside a topology held by a prior `up`: the held value is available as a
    /// global named after the topology (e.g. `return orders.db.url`), and `ctx:use(<name>)`
    /// resolves the held instance. The topology must already be held.
    topology: Option<String>,
    /// Target ANOTHER suite: a directory to resolve from (as a CLI run there would — walking up,
    /// checking each ancestor's `prova/` child), or a manifest path. Omit to use the server's
    /// startup package. A `package` always resolves fresh, so a manifest you just created or edited
    /// is picked up without restarting the server.
    package: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct UpRequest {
    /// The topology to provision and hold — a `[topologies]` registration in the package's
    /// manifest. Registration is the only door: a topology declared only in a test file is a
    /// fixture, not an addressable environment.
    name: String,
    /// Manifest profile to resolve for this provisioning (CLI `--profile NAME`).
    profile: Option<String>,
    /// Pin each resource to its canonical host port (CLI `prova up --fixed`) instead of a random
    /// one. Only one fixed instance of a port can be up at a time.
    fixed: Option<bool>,
    /// Target ANOTHER suite: a directory to resolve from (as a CLI run there would — walking up,
    /// checking each ancestor's `prova/` child), or a manifest path. Omit to use the server's
    /// startup package. A `package` always resolves fresh, so a manifest you just created or edited
    /// is picked up without restarting the server.
    package: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct DownRequest {
    /// The held topology to tear down.
    name: String,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct StatusRequest {
    /// A directory or manifest path: also read THAT package's DETACHED holds — the
    /// `running/<name>.json` records a terminal `prova up` / `prova start` writes under the
    /// package it belongs to. Omit to use the server's startup package. This server's own warm
    /// holds always list, whatever this says.
    package: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct IntrospectRequest {
    /// Case-insensitive substring, matched across name and summary — `"shell"`, `"retry"`,
    /// `"tempdir"`. Omit for the whole surface.
    filter: Option<String>,
    /// A directory or manifest path: include THAT package's plugin stubs instead of the
    /// server's startup package (which may be no package at all). Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AttestRequest {
    /// The obligation's address: a doc-relative path and claim anchor, `"docs/design.md#lease-ttl"`
    /// — the same string a proof puts in `covers`.
    address: String,
    /// A directory or manifest path: attest against THAT package instead of the server's startup
    /// package. Resolves fresh.
    package: Option<String>,
    /// What a GATED verdict (every missing proof held back by this host: a `requires` it answered
    /// no to, a switch not thrown) does: "fail" (the default, isError) or "warn" (accepted for this
    /// call, still verdict "gated" and attested=false). The CLI's `--gated`.
    gated: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EvidenceRequest {
    /// A directory or manifest path: report THAT package's account instead of the server's
    /// startup package. Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OwedRequest {
    /// A directory or manifest path: report THAT package's debts instead of the server's
    /// startup package. Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct SpecsRequest {
    /// Narrow to one state of the specs lane: `"backlog"` (captured, not yet owed) or `"claim"`
    /// (owed). Omit for both.
    state: Option<String>,
    /// A directory or manifest path: report THAT package's specs. Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaptureRequest {
    /// `"backlog"` (captured in place, deliberately not yet owed) or `"claim"` (owed the moment
    /// it is written — a proof discharges it via `covers`).
    state: String,
    /// The anchor id — one token, no spaces (it becomes the address `<file>#<id>`). Must not
    /// already be anchored anywhere in the spec sources: a duplicate id makes an address ambiguous.
    id: String,
    /// The item's prose — what is owed or shelved, with enough context to act on later. The
    /// capture date is appended automatically unless the text already carries "Recorded".
    prose: String,
    /// Repo-relative path of the spec doc whose SUBJECT the item belongs to. Must sit under a
    /// `[[specs.source]]` directory (anywhere else the ledger never scans — refused, naming the
    /// sources); created with a heading if absent. `learn { topic = "project" }` names this
    /// package's writable sources.
    file: String,
    /// A directory or manifest path: capture into THAT package. Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct RemindersRequest {
    /// Narrow to one lane state: `"due"` or `"watching"` (CLI `--due` / `--watching`). The
    /// narrowed report answers only for what it lists — `isError` only when a DUE row is shown.
    state: Option<String>,
    /// Select reminders whose name or declaring file contains any of these substrings (CLI `-k`).
    keywords: Option<Vec<String>>,
    /// Exclude reminders whose name or declaring file contains any of these substrings
    /// (CLI `-k '!PATTERN'`).
    keyword_excludes: Option<Vec<String>>,
    /// Select reminders carrying any of these tags (CLI `--tags a,b`).
    tags: Option<Vec<String>>,
    /// Exclude reminders carrying any of these tags (CLI `--tags '!tag'`).
    tag_excludes: Option<Vec<String>>,
    /// Select by exact reminder name (CLI `--node NAME`) — a reminder's address is its name.
    nodes: Option<Vec<String>>,
    /// The shared grammar's claim axis (CLI `--covering`). A reminder covers nothing, so a
    /// non-empty value narrows this lane to nothing — spoken for parity, answered honestly.
    covering: Option<Vec<String>>,
    /// A directory or manifest path: report THAT package's reminders. Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct SwitchesRequest {
    /// A directory or manifest path: report THAT package's switches. Resolves fresh.
    package: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct PackagesRequest {
    /// A substring to search over name + description + keywords. Omit to list every entry.
    query: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LearnRequest {
    /// A topic key or alias (`"pdd"`, `"doubles"`, `"mocks"`…), or a project context doc
    /// (`"ctx:<stem>"`). Omit to list the catalog.
    topic: Option<String>,
    /// A directory or manifest path: render that package's facts instead of the server's
    /// startup package.
    package: Option<String>,
}

fn to_selection(args: &SelectionArgs) -> Selection {
    Selection {
        keywords: args.keywords.clone().unwrap_or_default(),
        keyword_excludes: args.keyword_excludes.clone().unwrap_or_default(),
        tags: args.tags.clone().unwrap_or_default(),
        tag_excludes: args.tag_excludes.clone().unwrap_or_default(),
        nodes: args.nodes.clone().unwrap_or_default(),
        covering: args.covering.clone().unwrap_or_default(),
        // Lanes are a manifest/CLI concept; the MCP run tool speaks the raw axes.
        lane_tags: Vec::new(),
        lane_tag_excludes: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------------
// Warm topology holding — one holder thread per held topology (see the module doc)
// ---------------------------------------------------------------------------------------------

/// The server-side registry of held topologies: name → the `Send` half of its holder (endpoints
/// for `up`/`status` results, the command channel, and the join handle for `down`/shutdown).
type WarmRegistry = Arc<Mutex<HashMap<String, WarmHandle>>>;

struct WarmHandle {
    endpoints: Vec<Endpoint>,
    tx: std::sync::mpsc::Sender<WarmCmd>,
    join: std::thread::JoinHandle<()>,
    /// The home the topology's `up` resolved against — where warm runs read/write `last_failed`
    /// state, so warm and cold runs on the same package share one red set.
    home: Home,
}

/// A command executed on the holder thread — the thread that owns the topology's Lua state.
enum WarmCmd {
    Run {
        selection: Selection,
        reply: std::sync::mpsc::Sender<Result<WarmRunOutcome, String>>,
    },
    Eval {
        code: String,
        reply: std::sync::mpsc::Sender<Result<serde_json::Value, String>>,
    },
    /// Tear the held topology down and exit the holder thread. The reply confirms teardown
    /// *completed* before the `down` tool returns.
    Down {
        reply: std::sync::mpsc::Sender<()>,
    },
}

/// A warm run's owned results, shaped to cross the holder→handler channel.
struct WarmRunOutcome {
    passed: usize,
    failed: usize,
    skipped: usize,
    deselected: usize,
    duration_ms: u64,
    failures: Vec<Failure>,
}

/// The holder thread's whole life: provision the topology (reporting readiness or the error over
/// `ready`), then serve warm commands until `Down` arrives or every sender hangs up (server
/// shutdown) — either way the held scope's teardown runs HERE, on the thread that owns the Lua.
///
/// Provisioning loads NO files — the topology comes from the `[topologies]` registrations the
/// config carries (the registration door). `files` are the package's test files, read only by
/// warm runs.
fn warm_holder(
    files: Vec<PathBuf>,
    name: String,
    config: prova_core::RunConfig,
    ready: std::sync::mpsc::Sender<Result<Vec<Endpoint>, String>>,
    cmds: std::sync::mpsc::Receiver<WarmCmd>,
) {
    let held = match hold_topology(&[], &name, &config) {
        Ok(held) => held,
        Err(err) => {
            let _ = ready.send(Err(err.to_string()));
            return; // a failed provisioning already tore its partial resources down
        }
    };
    let _ = ready.send(Ok(held.endpoints().to_vec()));

    let mut down_reply = None;
    while let Ok(cmd) = cmds.recv() {
        match cmd {
            WarmCmd::Run { selection, reply } => {
                let mut collector = FailureCollector::default();
                let outcome = held
                    .run_warm(&files, &selection, &mut collector)
                    .map(|summary| WarmRunOutcome {
                        passed: summary.passed,
                        failed: summary.failed,
                        skipped: summary.skipped,
                        deselected: summary.deselected,
                        duration_ms: summary.duration.as_millis() as u64,
                        failures: collector.failures,
                    })
                    .map_err(|e| e.to_string());
                let _ = reply.send(outcome);
            }
            WarmCmd::Eval { code, reply } => {
                let _ = reply.send(held.eval_warm(&code).map_err(|e| e.to_string()));
            }
            WarmCmd::Down { reply } => {
                down_reply = Some(reply);
                break;
            }
        }
    }
    // The one true teardown — explicit `down`, or every sender gone (server shutdown).
    held.teardown();
    if let Some(reply) = down_reply {
        let _ = reply.send(());
    }
}

/// The package's test files — every test file under the manifest's run paths and any explicit
/// suite paths. Warm runs (`run { topology }`) re-read this set on each call so edits since `up`
/// take effect. Provisioning never loads them: `up` resolves `[topologies]` registrations only.
/// An empty set is fine — a package can hold a topology it has no proofs for yet.
fn package_test_files(call: &CallEnv) -> Result<Vec<PathBuf>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut discover = |rel: &str| -> Result<(), String> {
        let found = discover_files(&call.base_dir.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        files.extend(found);
        Ok(())
    };
    for p in &call.proofs {
        discover(p)?;
    }
    for decl in call.declared.values() {
        for p in &decl.paths {
            discover(p)?;
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

/// The connection's `instructions`: ONE short paragraph — what prova is, the first move, and
/// that `learn` holds the rest (docs/design/mcp-mode.md#instructions-one-paragraph). A client
/// relaying many servers' instructions keeps only a few thousand characters of them all (Claude
/// Code behind Agora: ~4.2k), so the whole skill here crowded out every other product and arrived
/// cut mid-sentence. The skill itself is `learn { topic = "skill" }`, `prova skill`, and the
/// `prova://skill` resource. ASCII on purpose: its byte and char lengths are the same number.
const INSTRUCTIONS: &str = "Prova is a black-box acceptance-test runner: proofs are Lua files (*.prova.lua) \
that boot a real system and probe it with shell, HTTP and filesystem assertions. First move: \
`learn { topic = \"project\" }` names this package's proof directories, profiles and house rules. \
Then write the proof first (red), implement, and re-run with `run { last_failed = true }` until \
green. Everything else is in `learn {}`, the topic catalog; `learn { topic = \"skill\" }` is the \
whole agent skill.";

#[derive(Clone)]
pub struct ProvaMcpServer {
    env: Arc<McpEnv>,
    /// Held topologies (warm mode), keyed by name. Owned outside the server too (see `run`), so
    /// stdin EOF can reap whatever is still held.
    warm: WarmRegistry,
    /// Suite runs mutate shared package state (the `--last-failed` file, snapshots), and the warm
    /// tools are stateful across calls (`up` → `run{topology}` → `down`), so EVERY tool serializes
    /// through this FIFO mutex — on the current-thread runtime that also pins tool side-effects to
    /// stdin arrival order (the CLI serializes by being one process per run).
    run_lock: Arc<tokio::sync::Mutex<()>>,
    // Read through the `#[tool_handler]` macro on the ServerHandler impl — dead-code analysis
    // can't see past the macro expansion.
    #[allow(dead_code)]
    tool_router: ToolRouter<Self>,
}

#[tool_handler]
impl ServerHandler for ProvaMcpServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
            .with_server_info(Implementation::new("prova", prova_core::VERSION))
            // One paragraph pointing at `learn`; the skill itself is a learn topic (see INSTRUCTIONS).
            .with_instructions(INSTRUCTIONS)
    }

    // The topic catalog, additionally exposed as protocol-native resources for clients that
    // surface them (@-mentions, resource pickers). The `learn` TOOL is the primary door — it is
    // model-driven and works in every client; these are the same renderer behind stable URIs.
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let mut resources: Vec<Resource> = crate::learn::Topic::ALL
            .iter()
            .map(|topic| {
                let mut raw =
                    RawResource::new(format!("prova://learn/{}", topic.key()), format!("learn: {}", topic.key()));
                raw.description = Some(topic.hook().to_string());
                raw.mime_type = Some("text/markdown".into());
                raw.no_annotation()
            })
            .collect();
        // The startup package's own context docs ride the same rail (`prova learn ctx:<stem>`).
        for doc in self.learn_env().context_docs() {
            let mut raw = RawResource::new(format!("prova://learn/{}", doc.key), format!("learn: {}", doc.key));
            raw.description = Some(doc.hook());
            raw.mime_type = Some("text/markdown".into());
            resources.push(raw.no_annotation());
        }
        let mut skill = RawResource::new("prova://skill", "the prova agent skill");
        skill.description = Some("How to drive Prova — the entry point; topics go deeper".into());
        skill.mime_type = Some("text/markdown".into());
        resources.push(skill.no_annotation());
        Ok(ListResourcesResult { meta: None, next_cursor: None, resources })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, McpError> {
        let uri = request.uri.as_str();
        let text = if uri == "prova://skill" {
            crate::SKILL.to_string()
        } else if let Some(name) = uri.strip_prefix("prova://learn/") {
            crate::learn::answer(Some(name), &self.learn_env(), crate::learn::Transport::Mcp)
                .map_err(|e| McpError::invalid_params(e, None))?
        } else {
            return Err(McpError::invalid_params(
                format!("unknown resource {uri:?} — list resources for the catalog"),
                None,
            ));
        };
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, uri).with_mime_type("text/markdown")]))
    }
}

#[tool_router(vis = "pub(crate)")]
impl ProvaMcpServer {
    fn new(env: Arc<McpEnv>, warm: WarmRegistry) -> Self {
        Self { env, warm, run_lock: Arc::new(tokio::sync::Mutex::new(())), tool_router: Self::tool_router() }
    }

    /// The learn environment for the server's startup package (the default the other tools share).
    fn learn_env(&self) -> crate::learn::RenderEnv {
        match self.env.startup_home().ok().flatten() {
            Some(home) => crate::learn::RenderEnv::at(&home.dir),
            None => crate::learn::RenderEnv::at(Path::new(".")),
        }
    }

    #[tool(
        name = "run",
        description = "Run the package's test suite with an optional selection (the MCP mirror of the CLI's -k/--tags/--node/--last-failed/--promises/--due/--profile/--jobs flags). Burndown: promises=true selects only promised tests (proofs authored ahead of implementation); with due=true they fall due and fail loud — the implementing agent's inner loop (see learn { topic = \"promises\" }). Vacuity hunt: falsify=true selects only tests declaring `falsified_by`, applies each mutation and INVERTS the verdict — a body that still passes with its falsifier applied is asserting nothing and fails as vacuous (see learn { topic = \"falsify\" }). A defect in the CODE: with falsify=true, `patch` (a unified diff's path) plants it in the CLEAN working tree, judges every selected row under it over `runs` runs (`cases` names deputed cases) and restores the tree; it runs as a detached JOB, so the call returns at once with { job, state: \"running\", log, said } — e.g. run { falsify = true, patch = \"/tmp/no-bounds-check.diff\", nodes = [\"orders › rejects an empty cart\"], runs = 3 } — and you ask what became of it with job { name = \"plant-…\" } (see learn { topic = \"plant\" }). With `topology`, run WARM against a topology held by a prior `up`: t:use resolves the held live instance instead of provisioning (never provisions implicitly — an un-held topology is an error). Returns compact JSON: { passed, failed, skipped, promised, deselected, duration_ms, failures: [{ path, message, file?, line? }], never_seen_red?, seen_adopted? } (never_seen_red = tests this call ran that have never failed by their own assertion: an otherwise green answer is an error for them unless never_seen_red = \"warn\", see learn { topic = \"effect\" }; seen_adopted = how many a fresh ledger adopted; first_green? = tests seen red that passed for the first time since, with first_green_asks: a note asking, once, what broken system would still pass each) (promised = open promises — red-by-definition proofs awaiting implementation) (file/line = the failing test's declaration site, when known). The result is marked isError when any node failed, and a selection that matches NOTHING is an error (usually a typo — mirror of the CLI's default; the CLI's --allow-empty has no MCP counterpart). Also records the failed nodes so a later run with last_failed=true (or CLI --last-failed) re-runs exactly them; last_failed with no recorded state runs everything and says so in a `note` field. Pass `package` (a directory or manifest path) to target ANOTHER package anywhere on disk — the server's startup package is only the default, and a `package` resolves fresh, so a manifest you just scaffolded works without a restart."
    )]
    async fn run(&self, Parameters(req): Parameters<RunRequest>) -> CallToolResult {
        // A plant is another process's work: it waits for no call here, and answers with its job's name.
        match asks_plant(&req) {
            Ok(false) => {}
            Ok(true) => {
                let env = self.env.clone();
                return blocking(move || start_plant_blocking(&env, req)).await;
            }
            Err(why) => return CallToolResult::error(vec![Content::text(why)]),
        }
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        if let Some(topology) = req.topology.clone() {
            let warm = self.warm.clone();
            return blocking(move || warm_run_blocking(&env, &warm, &topology, req)).await;
        }
        judging(env, req.selection.package.clone(), move |env| run_blocking(env, req)).await
    }

    #[tool(
        name = "job",
        description = "What became of a plant that run { falsify = true, patch } started, by its job's name — e.g. job { name = \"plant-1764391234567-4242\" }. Waits inside the call up to `wait_s` seconds (default 10, at most 20) and answers as soon as the job ends: { job, state, log, … } where state is `running` (ask again), `done` with { exit, pass, last_line, runs: [{ run_id, verdict }] } (pass = every run was red for every selected row; verdict is red | vacuous | vacuous-hang | no-build; isError when not a pass), or `died` (its process is gone and left no outcome; isError, read the log). Asking is repeatable, and outlives this server: the record is on disk. An unknown name is refused, listing the jobs there are. Pass the `package` the job was started with. See learn { topic = \"plant\" }."
    )]
    async fn job(&self, Parameters(req): Parameters<JobRequest>) -> CallToolResult {
        let env = self.env.clone();
        blocking(move || job_blocking(&env, req)).await
    }

    #[tool(
        name = "tests",
        description = "The tests lane — discover the package's test nodes without running them (the MCP mirror of `prova tests`), honoring the same selection fields as `run`. Returns compact JSON: { nodes: [{ path }] }. Narrow with `promises` (open promises only) as on `run`. Pass `package` (a directory or manifest path) to target ANOTHER package anywhere on disk — the server's startup package is only the default, and a `package` resolves fresh, so a manifest you just scaffolded works without a restart."
    )]
    async fn tests(&self, Parameters(req): Parameters<SelectionArgs>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| list_blocking(env, req)).await
    }

    #[tool(
        name = "introspect",
        description = "Discover prova's API surface WITHOUT reading its source: every function, method, and value shape as { name, signature, summary } — the core AND every plugin this package declares (a plugin's library/ stub rides the same rail). `filter` narrows by substring across name+summary (e.g. \"shell\", \"tempdir\", \"postgres\"). Start here — it answers what to call, how to call it, and what comes back, so you don't have to probe with eval. Parsed from the same LuaCATS stubs that drive editor completion, so it cannot drift from what an author sees."
    )]
    async fn introspect(&self, Parameters(req): Parameters<IntrospectRequest>) -> CallToolResult {
        // No Lua environment needed — the stubs are files, so introspection never provisions
        // and works before a manifest exists. A `package` resolves that package's plugins fresh
        // (may fetch a git source), so it runs off-thread like the other resolving tools.
        let env = self.env.clone();
        blocking(move || {
            let mut note = None;
            let package_roots: Vec<PathBuf> = match req.package.as_deref() {
                // Resolving reads the package's tree; the stubs alone read none.
                Some(package) => {
                    let _tree = env.hold(Some(package))?;
                    env.resolve_call(None, Some(package))?.dependencies.roots.values().cloned().collect()
                }
                None => env.startup_roots().unwrap_or_else(|why| {
                    note = Some(format!("built-ins only: the startup package's own entries are not resolved ({why})"));
                    Vec::new()
                }),
            };
            let all = prova_core::help::entries_with_packages(package_roots.iter().map(|p| p.as_path()));
            let entries = match req.filter.as_deref().map(str::trim) {
                Some(n) if !n.is_empty() => prova_core::help::filter(&all, n),
                _ => all,
            };
            let rows: Vec<_> = entries
                .iter()
                .map(|e| {
                    let mut row = json!({ "name": e.name, "signature": e.signature, "summary": e.summary });
                    if let Some(since) = prova_core::help::since(&e.name) {
                        row["since"] = json!(since.version);
                        row["since_exact"] = json!(since.exact);
                    }
                    row
                })
                .collect();
            let mut answer = json!({ "entries": rows });
            if let Some(note) = note {
                answer["note"] = json!(note);
            }
            Ok((answer, false))
        })
        .await
    }

    #[tool(
        name = "learn",
        description = "The progressive-disclosure topic catalog: how Prova works, one screen per topic, rendered for THIS package (dynamic facts — proof locations, declared plugins, topologies, the init catalog — are computed at call time, so they are always current). No `topic` lists the catalog; `topic` returns that topic as markdown (aliases resolve: `mocks` → `doubles`). `learn { topic = \"skill\" }` is the whole agent skill (what `prova skill` prints). Start with `learn {}` when you need anything beyond the instructions; `introspect` answers API-shape questions. Pass `package` (a directory or manifest path) to render another package's facts."
    )]
    async fn learn(&self, Parameters(req): Parameters<LearnRequest>) -> CallToolResult {
        let env = match req.package.as_deref() {
            Some(package) => {
                let start = Path::new(package);
                let dir = if start.is_file() { start.parent().unwrap_or(start) } else { start };
                crate::learn::RenderEnv::at(dir)
            }
            None => self.learn_env(),
        };
        match crate::learn::answer(req.topic.as_deref(), &env, crate::learn::Transport::Mcp) {
            Ok(text) => CallToolResult::success(vec![Content::text(text)]),
            Err(message) => CallToolResult::error(vec![Content::text(message)]),
        }
    }

    #[tool(
        name = "eval",
        description = "Evaluate a one-shot Lua snippet in the full prova environment (built-in modules like fs/shell/docker/http, manifest-declared plugins via require(), a real transient ctx torn down afterwards) — the MCP mirror of `prova eval`. With `topology`, evaluate against a held topology: WARM inside one this server holds (`up`), else bound to one `prova start` holds in the package; either way its value is a global named after it (e.g. `return orders.db.url`) and the eval never tears it down. Returns the snippet's returned value as compact JSON. A raising snippet returns an error result carrying the Lua error. Pass `package` (a directory or manifest path) to target ANOTHER package anywhere on disk — the server's startup package is only the default, and a `package` resolves fresh, so a manifest you just scaffolded works without a restart."
    )]
    async fn eval(&self, Parameters(req): Parameters<EvalRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        if let Some(topology) = req.topology.clone() {
            let warm = self.warm.clone();
            if warm_holds(&warm, &topology) {
                return blocking(move || warm_eval_blocking(&warm, &topology, req.code)).await;
            }
        }
        judging(env, req.package.clone(), move |env| eval_blocking(env, req.code, req.package, req.topology)).await
    }

    #[tool(
        name = "attest",
        description = "Did the proof covering an obligation actually RUN? The question `0 failed` cannot answer — a suite in which every proof skipped reports exactly that, honestly, and establishes nothing. Reads the record the last run wrote and reconciles it against the `covers = \"<doc>#<id>\"` bindings for `address`. Returns compact JSON: { address, attested, verdict, proof?, reason? } where verdict is one of attested | red | no_evidence | gated | unbound. gated = the covering proof was held back by this host alone (a `requires` it answered no to, a switch not thrown); it is isError unless `gated = \"warn\"`. ONLY an executed, passing proof attests: skipped, deselected, absent from the run, failed, and still-promised all come back attested=false, and the result is marked isError so it cannot be skimmed past. Call this before reporting a doc-anchored obligation as done. Pass `package` (a directory or manifest path) to target ANOTHER package anywhere on disk. See learn { topic = \"record\" }."
    )]
    async fn attest(&self, Parameters(req): Parameters<AttestRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| attest_blocking(env, req)).await
    }

    #[tool(
        name = "evidence",
        description = "The whole account — where does this project stand? The doc claims it; a proof promises it; the implementation proves it; the run attests it. Returns compact JSON: { claimed, bound, promised, attested, owed: [{ status, subject, detail }] } — claimed = anchored claims in the declared docs, bound = covered by at least one proof, promised = proofs authored ahead of implementation, attested = claims whose covering proof executed and passed in the recorded run (null when no run has been recorded — a stated fact, never a zero). owed statuses: UNPROVEN (claim no proof covers), DANGLING (covers naming prose that is not there), PROMISED (open promise), STALE (pinned claim text changed). A report, never a gate: executes no proof body, never isError. The CI gate is `attest` with no address. Pass `package` to target another package. See learn { topic = \"evidence\" }."
    )]
    async fn evidence(&self, Parameters(req): Parameters<EvidenceRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| evidence_blocking(env, req)).await
    }

    #[tool(
        name = "owed",
        description = "Everything this package still owes, from every origin: open promises, UNPROVEN claims (anchored prose no proof covers), DANGLING covers (proofs naming prose that is not there), and STALE pins (a pinned claim whose text changed). Returns compact JSON: { owed: [{ status, subject, detail }] } ordered worst-first — an empty list means nothing is owed. The actionable narrowing of `evidence`; executes no proof body. Found rows in a repo you are orienting in? That is scoped work someone has not finished — offer to burn it down. Pinning (`prova owed --pin`) stays CLI-only: it rewrites proof sources. Pass `package` to target another package. See learn { topic = \"claims\" }."
    )]
    async fn owed(&self, Parameters(req): Parameters<OwedRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| owed_blocking(env, req)).await
    }

    #[tool(
        name = "capabilities",
        description = "What capabilities are available here? The built-in vocabulary — docker (a daemon that answers AND runs linux containers), github (GITHUB_TOKEN), the OS (unix/windows), network/internet, and the compiled-in native clients (http/sqlite/grpc/graphql/yaml) — PLUS whatever this package declares in [capabilities], each with its status: met, or unmet with the reason. Beyond these, any executable on PATH is a capability. Returns compact JSON: { capabilities: [{ name, met, reason?, declared? }] }, where `declared` says how the package declared it (command probe / package predicate / intrinsic) and flags a name that OVERRIDES a built-in — so never assume a name means what it would elsewhere. A report, never a gate — the gate is a profile's must_run at run time. The CLI twin is `prova capabilities`. See learn { topic = \"capabilities\" }."
    )]
    async fn capabilities(&self) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, None, capabilities_blocking).await
    }

    #[tool(
        name = "specs",
        description = "The specs lane — every claim and backlog item anchored in the [specs] docs, each state-tagged. `state` narrows to one side of the duality: \"claim\" (an owed obligation) or \"backlog\" (captured but not yet owed). Returns compact JSON: { specs: [{ state, address, file, line, date? }] } where address is the `path#id` a proof names in `covers` and date is the optional YYYY-MM-DD draw-down deadline. A report; executes nothing. The agent twin of `prova specs`. Pass `package` to target another package. See learn { topic = \"claims\" }."
    )]
    async fn specs(&self, Parameters(req): Parameters<SpecsRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| specs_blocking(env, req)).await
    }

    #[tool(
        name = "capture",
        description = "Write a backlog or claim anchor into a spec doc — the specs lane's one capture write, verified. Performs the taught procedure (see the skill's capture block): you choose the file whose subject fits (`learn { topic = \"project\" }` names the writable [[specs.source]] roots), this tool refuses any path the ledger would never scan, refuses an id that is already anchored (an address must stay unambiguous), appends `<!-- backlog: id -->` / `<!-- claim: id -->` plus the prose (capture date stamped), and RESCANS to prove the anchor landed before answering. Returns compact JSON: { captured: { state, address, file, line } } — address is what a proof's `covers` names. The CLI spelling of the same verified write is `prova specs capture`; promotion (backlog → claim) stays `prova specs promote <id>`. See learn { topic = \"backlog\" }."
    )]
    async fn capture(&self, Parameters(req): Parameters<CaptureRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| capture_blocking(env, req)).await
    }

    #[tool(
        name = "reminders",
        description = "The attention account — every `prova.remind` declared in the suite, with the state the last run recorded overlaid: due (attention owed — carries the condition's `why` and the instruction `message`), watching (armed, condition holds), unevaluated (could not run), or pending (declared, no run has evaluated it yet). Returns compact JSON: { reminders: [{ name, state, message, why? }] }. `state: \"due\" | \"watching\"` narrows to one lane state; `keywords`/`tags`/`nodes` (+ excludes) narrow by the same selector grammar every lane speaks. The result is marked isError when a due reminder is LISTED — the same signal the CLI's non-zero exit gives, scoped to what was asked. Collects the suite but executes no test. The agent twin of `prova reminders`. Pass `package` to target another package. See learn { topic = \"reminders\" }."
    )]
    async fn reminders(&self, Parameters(req): Parameters<RemindersRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| reminders_blocking(env, req)).await
    }

    #[tool(
        name = "switches",
        description = "The opt-in classes — every declared `switch = \"<class>\"` (a test, group, or suite gated OFF unless thrown), with how many tests it gates and WHO throws it: [run] (every run), the profiles listing it in `switches = [...]`, or nobody (ad-hoc only, thrown per-call via run { switches }). Returns compact JSON: { switches: [{ class, gated, thrown_by }] } — thrown_by is [] for an ad-hoc-only class, a legitimate but stated posture. Collects the suite but executes no test. The agent twin of `prova switches`; the answer to 'why does this test never run?' and 'which profile conducts the heavy classes?'. Pass `package` to target another package. See learn { topic = \"switches\" }."
    )]
    async fn switches(&self, Parameters(req): Parameters<SwitchesRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        judging(env, req.package.clone(), move |env| switches_blocking(env, req)).await
    }

    #[tool(
        name = "packages",
        description = "Search the configured package registries — the discovery surface for plugins the core doesn't ship (postgres, kafka, jwt, …). `query` is a substring over name + description + keywords; omit to list everything. Returns compact JSON: { packages: [{ name, registry, repo, description, keywords, latest, namespaces, topologies, shapes, requires }] }. The agent twin of `prova packages <query>` — BEFORE hand-writing a capability, search here for a package that already provides it. `add`/`info` stay CLI-side (they write the manifest). See learn { topic = \"packages\" }."
    )]
    async fn packages(&self, Parameters(req): Parameters<PackagesRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        blocking(move || packages_blocking(&env, req)).await
    }

    #[tool(
        name = "up",
        description = "Provision a named topology (a [topologies] registration in the manifest — the same door CLI `prova up` uses) INSIDE the server and hold it across tool calls — the warm holder. The factory runs exactly once; subsequent run/eval calls with `topology` resolve the held live instance. Returns compact JSON: { name, resources: [{ name, url }] }. Tear it down with `down` (or server shutdown). A held environment accumulates state — down + up when isolation matters. REFUSES a topology that is already up, whichever holder has it: this server, or a detached `prova up`/`prova start` recorded in the package — that one is not this server's to reap, so the refusal names its pid and the two real exits (`prova down <name>` there, or CLI `prova --topology <name>` to run against the live instance). Check first with `status`. Pass `package` (a directory or manifest path) to target ANOTHER package anywhere on disk — the server's startup package is only the default, and a `package` resolves fresh, so a manifest you just scaffolded works without a restart."
    )]
    async fn up(&self, Parameters(req): Parameters<UpRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        let warm = self.warm.clone();
        judging(env, req.package.clone(), move |env| up_blocking(env, &warm, req)).await
    }

    #[tool(
        name = "down",
        description = "Tear down a topology held by `up`: runs the held scope's teardowns (ctx:defer/ctx:manage, LIFO) and releases it. The holder is the ONLY reaper — warm runs never tear the held instance down. Returns compact JSON: { name, down: true }."
    )]
    async fn down(&self, Parameters(req): Parameters<DownRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let warm = self.warm.clone();
        blocking(move || down_blocking(&warm, &req.name)).await
    }

    #[tool(
        name = "status",
        description = "What topologies are HELD — from both holders, so an empty answer is trustworthy. Two kinds: `holder: \"server\"` is one THIS server's `up` holds warm in memory (tear down with `down { name }`); `holder: \"detached\"` is one a terminal `prova up` / `prova start` holds, recorded on disk under the package it belongs to (attach with CLI `prova --topology <name>`, tear down with `prova down <name>`). Returns compact JSON: { held: [{ name, holder, package, resources: [{ name, url }], pid?, uptime_s? }], packages: [...], note? }. `packages` names every package whose on-disk records were read — the detached half is per-package on disk, so `package` (a directory or manifest path) is how you aim it; warm holds always list because `down` is package-blind. An EMPTY `packages` is the one case where `held: []` does not mean \"nothing is up\": the server started outside a package and none was named, so nothing could be consulted — the `note` says so. The CLI twin of the detached half is `prova ps`."
    )]
    async fn status(&self, Parameters(req): Parameters<StatusRequest>) -> CallToolResult {
        let _serialized = self.run_lock.lock().await;
        let env = self.env.clone();
        let warm = self.warm.clone();
        blocking(move || status_blocking(&env, &warm, req)).await
    }
}

/// Endpoints as the `resources` JSON array every warm result shape shares.
fn endpoints_json(endpoints: &[Endpoint]) -> Vec<serde_json::Value> {
    endpoints.iter().map(|e| json!({ "name": e.name, "url": e.url })).collect()
}

/// [`blocking`] for a tool that reads, lists, evaluates or judges its package's tree: the tree is held
/// from before anything of it is resolved until the answer, so a live plant refuses it by name and none
/// lands under it. Tools that read no tree (`job`, `learn`, `introspect`, `packages`, `status`, `down`)
/// call [`blocking`] and answer beside one.
async fn judging<F>(env: Arc<McpEnv>, package: Option<String>, f: F) -> CallToolResult
where
    F: FnOnce(&McpEnv) -> Result<(serde_json::Value, bool), String> + Send + 'static,
{
    blocking(move || {
        let _tree = env.hold(package.as_deref())?;
        f(&env)
    })
    .await
}

/// Run a blocking engine call off the async executor (the engine builds its own runtimes
/// internally — it must never block rmcp's executor) and shape the outcome as a tool result:
/// `Ok((json, is_error))` becomes one compact-JSON text content item; `Err` an error text result.
async fn blocking<F>(f: F) -> CallToolResult
where
    F: FnOnce() -> Result<(serde_json::Value, bool), String> + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok((value, is_error))) => {
            let content = vec![Content::text(value.to_string())];
            if is_error {
                CallToolResult::error(content)
            } else {
                CallToolResult::success(content)
            }
        }
        Ok(Err(message)) => CallToolResult::error(vec![Content::text(message)]),
        Err(join) => CallToolResult::error(vec![Content::text(format!("prova mcp: tool task failed: {join}"))]),
    }
}

/// One failed node's detail for the `run` result: path + message, plus the source location when
/// the leaf had file backing. Shared by the warm machinery above and the `blocking` submodule.
struct Failure {
    path: String,
    message: String,
    file: Option<String>,
    line: Option<u32>,
}

/// The per-failure JSON in a `run`/warm-run result. `file`/`line` only appear when known, so the
/// compact shape stays additive over `{ path, message }`.
fn failure_json(f: &Failure) -> serde_json::Value {
    let mut v = json!({ "path": f.path, "message": f.message });
    if let Some(file) = &f.file {
        v["file"] = json!(file);
    }
    if let Some(line) = f.line {
        v["line"] = json!(line);
    }
    v
}

/// Collects each failed node — the per-failure detail in the `run` result, and the state the next
/// `last_failed` selection re-runs.
#[derive(Default)]
struct FailureCollector {
    failures: Vec<Failure>,
    /// Every leaf that settled, as the seen account reads it (crate::seen), keyed as the CLI's record keys it.
    seen: Vec<prova_core::seen::Ran>,
}

impl Reporter for FailureCollector {
    fn event(&mut self, event: &Event) {
        if let Event::NodeFinished { path, outcome, file, asserted_red, .. } = event {
            if *path != prova_core::leaves::ROW {
                self.seen.push(prova_core::seen::Ran {
                    test: crate::record::qualified(path, *file),
                    passed: *outcome == Outcome::Passed,
                    asserted_red: *asserted_red,
                    changed: false,
                    file: file.map(str::to_string),
                });
            }
        }
        if let Event::NodeFinished { path, outcome: Outcome::Failed, message, file, line, .. } = event {
            self.failures.push(Failure {
                path: path.to_string(),
                message: message.unwrap_or("").to_string(),
                file: file.map(str::to_string),
                line: *line,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The instructions stay one short ASCII paragraph that names `learn` — the black-box row is
    /// proofs/mcp/surface_test.lua; this one fails at `cargo test` speed.
    #[test]
    fn instructions_are_one_short_paragraph_naming_learn() {
        assert!(INSTRUCTIONS.is_ascii());
        assert!(INSTRUCTIONS.len() <= 500, "instructions are {} chars; the bound is 500", INSTRUCTIONS.len());
        assert!(!INSTRUCTIONS.contains('\n'));
        assert!(INSTRUCTIONS.contains("learn {}"));
        assert!(INSTRUCTIONS.contains("learn { topic = \"skill\" }"));
    }

    /// CLI↔MCP alignment, invariant 2 (docs/design/mcp-mode.md#selection-axes-parity,
    /// docs/plans/query-consolidation.md): every core `Selection` axis reaches the MCP selection
    /// surface under its own name, or sits on the explicit MCP-absent allowlist with the reason.
    ///
    /// Three interlocking checks, so no direction can drift silently:
    ///   1. The core axis list is derived by exhaustively destructuring `Selection` — a new axis
    ///      refuses to compile until named in AXES.
    ///   2. Each spoken axis is probed BEHAVIORALLY: a JSON argument named for the axis must land
    ///      on that axis after `to_selection` — catching a missing field, a renamed field, and a
    ///      field wired to the wrong axis alike. (`SelectionArgs` tolerates unknown fields, so a
    ///      dropped field would swallow the probe and surface here as an empty axis.)
    ///   3. The WIRE field sets (from the JSON schema the server serves) are matched exactly
    ///      against the classified lists, so an MCP field that maps to no core axis — or a new
    ///      one nobody classified — is red.
    #[test]
    fn selection_axes_parity() {
        // Lane axes are a manifest/CLI concept the raw MCP surface deliberately does not speak:
        // a profile resolves CLI-side, and `to_selection` pins these empty.
        const MCP_ABSENT: &[&str] = &["lane_tags", "lane_tag_excludes"];

        let Selection {
            keywords: _,
            keyword_excludes: _,
            tags: _,
            tag_excludes: _,
            nodes: _,
            covering: _,
            lane_tags: _,
            lane_tag_excludes: _,
        } = Selection::default();
        const AXES: &[&str] = &[
            "keywords",
            "keyword_excludes",
            "tags",
            "tag_excludes",
            "nodes",
            "covering",
            "lane_tags",
            "lane_tag_excludes",
        ];
        let axis_of = |sel: &Selection, axis: &str| -> Vec<String> {
            match axis {
                "keywords" => sel.keywords.clone(),
                "keyword_excludes" => sel.keyword_excludes.clone(),
                "tags" => sel.tags.clone(),
                "tag_excludes" => sel.tag_excludes.clone(),
                "nodes" => sel.nodes.clone(),
                "covering" => sel.covering.clone(),
                "lane_tags" => sel.lane_tags.clone(),
                "lane_tag_excludes" => sel.lane_tag_excludes.clone(),
                other => panic!("axis_of misses `{other}` — extend it alongside AXES"),
            }
        };

        for axis in AXES {
            let probe: SelectionArgs = serde_json::from_value(json!({ *axis: ["probe"] }))
                .unwrap_or_else(|e| panic!("SelectionArgs rejects `{axis}`: {e}"));
            let landed = axis_of(&to_selection(&probe), axis);
            if MCP_ABSENT.contains(axis) {
                assert!(
                    landed.is_empty(),
                    "axis `{axis}` is listed MCP-absent but an MCP argument reached it — delete \
                     its MCP_ABSENT row (the axis is spoken now; graduate it)."
                );
            } else {
                assert_eq!(
                    landed,
                    vec!["probe".to_string()],
                    "core Selection axis `{axis}` is not reachable from the MCP surface under its \
                     own name — add the `SelectionArgs` field and wire it in `to_selection`, or \
                     list it in MCP_ABSENT with the reason \
                     (docs/design/mcp-mode.md#selection-axes-parity)."
                );
            }
        }

        // The reverse direction, over WIRE names (the schema the server actually serves): the
        // selection fields are exactly the spoken axes, and everything else is a classified
        // modifier. A new or renamed field lands in neither set and fails the exact match.
        const MCP_SELECTION_FIELDS: &[&str] =
            &["keywords", "keyword_excludes", "tags", "tag_excludes", "nodes", "covering"];
        const MCP_MODIFIERS: &[&str] = &["last_failed", "promises", "falsify", "profile", "package", "switches"];
        for field in MCP_SELECTION_FIELDS {
            assert!(
                AXES.contains(field) && !MCP_ABSENT.contains(field),
                "MCP selection field `{field}` names no MCP-spoken core axis — rename it to match \
                 the axis it feeds, or reclassify it as a modifier."
            );
        }
        let wire_fields = |schema: schemars::Schema| -> std::collections::BTreeSet<String> {
            schema
                .as_value()
                .get("properties")
                .and_then(|p| p.as_object())
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default()
        };
        let classified: std::collections::BTreeSet<String> =
            MCP_SELECTION_FIELDS.iter().chain(MCP_MODIFIERS).map(|s| s.to_string()).collect();
        assert_eq!(
            wire_fields(schemars::schema_for!(SelectionArgs)),
            classified,
            "SelectionArgs' wire fields drifted from the classified sets — a selection field must \
             name a core axis, and anything else is declared in MCP_MODIFIERS."
        );

        // The reminders lane's request speaks the same five axis names — the shared grammar's
        // tool-level mirror (docs/design/reminders.md#reminders-selectors-narrow); `state` and
        // `package` are its lane modifiers.
        let reminders_expected: std::collections::BTreeSet<String> =
            MCP_SELECTION_FIELDS.iter().chain(&["state", "package"]).map(|s| s.to_string()).collect();
        assert_eq!(
            wire_fields(schemars::schema_for!(RemindersRequest)),
            reminders_expected,
            "RemindersRequest's wire fields drifted from the shared selector axes + its lane \
             modifiers (state, package)."
        );
    }
}
