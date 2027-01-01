//! `prova` CLI.
//!
//! Usage:
//!   prova <file-or-dir>...           run the given files/dirs (console output)
//!   prova                            run the suite declared in ./prova.toml
//!   prova --profile ci               run the `ci` profile from ./prova.toml
//!   prova --manifest path.toml       use a specific manifest
//!   prova --format json <path>       stream JSONL events (machine/GUI protocol)
//!   prova --format tap <path>        emit TAP (Test Anything Protocol) to stdout
//!   prova --junit results.xml <path> also write a JUnit XML report (for CI dashboards)
//!   prova --color always|never       force/disable ANSI color (default: auto — TTY only)
//!   prova -q <path>                  quiet: failures, the recap, and the tally only
//!   prova --gha on|off <path>        GitHub Actions annotations + step summary (default: auto)
//!   prova --list <path>              discover tests without running them
//!   prova --jobs N <path>            run up to N units concurrently (throughput only)
//!
//! CLI flags override manifest values; explicit path arguments override the manifest's SELECTION
//! (what runs) while the package environment (plugins, capabilities, run defaults) still applies —
//! home discovery anchors at the named paths, so a file runs the same from anywhere.

mod annotations;
mod bounded;
mod broker;
mod gate_tmpdir;
mod git_template;
// `claims` moved to prova-core (`prova_core::ledger::claims`) so an embedding host can
// read what a project owes; the CLI is one renderer over that ledger, not its owner.
use prova_core::ledger::claims;
mod capabilities;
mod catalog;
mod cliffs;
mod dep_override;
mod deprecations;
/// The flake ledger's detection half: a pass after a failure on the same tree is FLAKY.
mod exit;
mod flakes;
mod home;
mod ide;
mod init;
/// The stop-signal flag `prova start` waits on — the one verb whose child cannot hear Ctrl-C.
mod interrupt;
mod journal;
mod learn;
mod llms;
mod manifest;
mod mcp;
mod package_digest;
mod packages;
mod pinned;
mod placement;
/// `prova tests falsify --patch`: plant a defect, run, invert, restore (and restore a dead run's plant).
mod plant;
mod progress;
mod record;
mod registry;
/// The spawnable-mock adapter: `prova relay --to <addr>` (docs/plans/stdio-transport.md §4).
mod relay;
mod report;
mod runstate;
mod seen;
mod slot_jobs;
mod spec_sources;
mod tree;
mod var;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

use home::Home;
use manifest::{Manage, Manifest, SuiteDecl};
use prova_core::{
    discover_files, discover_suite, discover_suites, run_suites, JUnitReporter, JsonReporter, MultiReporter, PortMode,
    Reporter, RunConfig, Suite, SystemLayout, TapReporter, XdgSystemLayout,
};

/// The cwd-test serializer: tests that `set_current_dir` are safe under nextest
/// (process-per-test) but RACE each other under plain `cargo test` (threads, one process, one
/// cwd) — the release gate runs the latter and caught exactly that. Hold this for the whole
/// body and restore on drop; poisoning recovers (a failed cwd test must not cascade).
#[cfg(test)]
pub(crate) struct CwdGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    saved: std::path::PathBuf,
}

#[cfg(test)]
impl CwdGuard {
    pub(crate) fn hold() -> Self {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = CWD_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        CwdGuard { _lock: lock, saved: std::env::current_dir().expect("the test process has a cwd") }
    }
}

#[cfg(test)]
impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.saved);
    }
}

/// One subcommand: its dispatch name, its `--help` lines, and its entry point — ONE row per
/// verb, so a verb cannot exist undocumented (the field is required) and the help text cannot
/// name a verb that doesn't dispatch (the same row does both). See docs/plans/autodidact.md §2.8.
struct Verb {
    name: &'static str,
    /// This verb's lines in `prova --help`, exactly as printed (including indentation).
    help: &'static str,
    run: Run,
}

/// How a verb runs: on its arguments alone, or also on the one clock `main` made (docs/design/clock.md), for a
/// verb that reads time. A verb moves to `Timed` as its reads move onto the handed-in clock.
#[derive(Clone, Copy)]
enum Run {
    Args(fn(Vec<String>) -> ExitCode),
    Timed(fn(Vec<String>, &prova_clock::Clock) -> ExitCode),
}

impl Run {
    fn on(self, args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
        match self {
            Run::Args(run) => run(args),
            Run::Timed(run) => run(args, clock),
        }
    }
}

/// Every subcommand, in `--help` order. The run path (`prova [<file-or-dir>...]`) is the
/// fallback when no verb matches.
const VERBS: &[Verb] = &[
    Verb {
        name: "init",
        help: "  prova init [<key>]        render a catalog archetype into this package (interactive if no key),\n\
               \x20                           then wire LuaLS IDE support\n\
               \x20 prova init --list         list the init catalog: the archetypes prova can scaffold from",
        run: Run::Args(init::run),
    },
    Verb {
        name: "ide",
        help: "  prova ide setup           (re)wire this package's LuaLS support: core stubs + .luarc.json",
        run: Run::Args(ide::run),
    },
    Verb {
        name: "run",
        help: "  prova run [<lane>]        run the suite through a named lane ([profiles.<lane>]) — sugar\n\
               \x20                           for `--profile`; `prova run --list` lists this package's lanes;\n\
               \x20                           `prova run show <run-id> --format json` prints one run's record",
        run: Run::Timed(run_subcommand),
    },
    Verb {
        name: "eval",
        help: "  prova eval '<code>'       run a one-shot Lua snippet in the full prova environment and print\n\
               \x20                           the returned value (`-` reads the snippet from stdin)",
        run: Run::Timed(eval_subcommand),
    },
    Verb {
        name: "skill",
        help: "  prova skill               print the agent skill (how to drive Prova); --install writes it\n\
               \x20                           to .claude/skills/prova/SKILL.md at the package root",
        run: Run::Args(skill_subcommand),
    },
    Verb {
        name: "learn",
        help: "  prova learn [<topic>]     the topic catalog: progressive disclosure of how Prova works\n\
               \x20                           (no topic lists them; slots render THIS package's facts)",
        run: Run::Args(learn::run),
    },
    Verb {
        name: "introspect",
        help: "  prova introspect [<filter>]  the API surface: every function/value as signature +\n\
               \x20                           summary (the CLI twin of `prova.help()`; learn's shapes sibling)",
        run: Run::Args(introspect_subcommand),
    },
    Verb {
        name: "owed",
        help: "  prova owed                what this package still owes: open promises, unproven claims,\n\
               \x20                           covers pointing at prose that is not there, due reminders, and\n\
               \x20                           proofs skipped in every run past [cliffs] skipped_after",
        run: Run::Timed(owed_subcommand),
    },
    Verb {
        name: "specs",
        help: "  prova specs               the specs lane: claims + backlog items, state-tagged;\n\
               \x20                           --claims/--backlog narrow; drivers: `capture`, `promote <id>`, `backfill`",
        run: Run::Timed(specs_subcommand),
    },
    Verb {
        name: "tests",
        help: "  prova tests               the tests lane: every node, state-tagged PROMISE/PROOF;\n\
               \x20                           --promises/--proofs narrow; `burndown`/`falsify` drive",
        run: Run::Timed(tests_subcommand),
    },
    Verb {
        name: "reminders",
        help: "  prova reminders           the attention account: every `prova.remind` with its recorded\n\
               \x20                           state (DUE / WATCHING / UNEVALUATED); exits non-zero when any is due",
        run: Run::Timed(reminders_subcommand),
    },
    Verb {
        name: "flakes",
        help: "  prova flakes              the flake ledger: every test that failed and passed on one tree, with\n\
               \x20                           its class; `class <test> <run> <class> --why` names one, `classes` lists them",
        run: Run::Timed(cmd_flakes::flakes_subcommand),
    },
    Verb {
        name: "switches",
        help: "  prova switches            every declared opt-in class (`switch = ...`): how many tests it\n\
               \x20                           gates, and who throws it — a profile, [run], or ad-hoc only",
        run: Run::Timed(switches_subcommand),
    },
    Verb {
        name: "attest",
        help: "  prova attest [<address>]  did the proof covering this claim actually RUN? Fails when it was\n\
               \x20                           skipped, deselected or absent; no address gates EVERY claim (CI)",
        run: Run::Timed(attest_subcommand),
    },
    Verb {
        name: "evidence",
        help: "  prova evidence            the whole account: CLAIMED / BOUND / PROMISED / ATTESTED with\n\
               \x20                           counts, then what is owed — where does this project stand?",
        run: Run::Timed(evidence_subcommand),
    },
    Verb {
        name: "reports",
        help: "  prova reports [<name>]    the report account: artifacts the last run produced, each with\n\
               \x20                           a one-line summary and its forms; --kind prints one path alone",
        run: Run::Args(cmd_reports::reports_subcommand),
    },
    Verb {
        name: "dirs",
        help: "  prova dirs [--json]       the cargo target and build dirs a run here builds into, settled for\n\
               \x20                           this checkout as a run settles them (a foreign one replaced, said),\n\
               \x20                           and claimed for it, as a run claims them (.prova-checkout)",
        run: Run::Args(cmd_dirs::dirs_subcommand),
    },
    Verb {
        name: "doctor",
        help: "  prova doctor [--json]     what is wrong with this host's setup for prova: each line ok or warn,\n\
               \x20                           a warn with its fix as it would be run and whose it is; changes nothing",
        run: Run::Args(cmd_doctor::doctor_subcommand),
    },
    Verb {
        name: "strays",
        help: "  prova strays [clear]      app bundles gone from a temp root that LaunchServices still holds (what\n\
               \x20                           a run that placed a signed .app left); `clear` unregisters them",
        run: Run::Args(cmd_strays::strays_subcommand),
    },
    Verb {
        name: "capabilities",
        help: "  prova capabilities        what prova can detect on THIS host: the built-in capability\n\
               \x20                           vocabulary (docker, github, native clients…), each met or unmet",
        run: Run::Timed(capabilities_subcommand),
    },
    Verb {
        name: "mcp",
        help: "  prova mcp                 serve an MCP stdio server whose tools mirror the CLI (run, list, eval)",
        run: Run::Timed(mcp::run),
    },
    Verb {
        name: "up",
        help: "  prova up [<topology>] [<url>]  list/stand up a topology — local, or from a git repo that advertises it",
        run: Run::Timed(up_subcommand),
    },
    Verb {
        name: "stress",
        help: "  prova stress [-E F] [-k P] --copies N [--par P] [--burners M]  run each selected nextest case\n\
               \x20                           as N isolated copies beside CPU burners — reproduce a FLAKY test\n\
               \x20                           on purpose (`prova stress --help`)",
        run: Run::Timed(cmd_stress::run),
    },
    Verb {
        name: "lock",
        help: "  prova lock <token> [--reads] [--machine] -- <cmd>  hold a package lock while <cmd> runs — join\n\
               \x20                           the suite's house rules from any tool (`prova learn locks`)",
        run: Run::Args(lock_subcommand),
    },
    Verb {
        name: "locks",
        help: "  prova locks [--machine]   who holds what, right now — every token, held or free, with the\n\
               \x20                           pid and command behind each hold (`prova learn locks`)",
        run: Run::Args(locks_subcommand),
    },
    Verb {
        name: "relay",
        help: "  prova relay --to <addr>   pipe this process's stdio to a socket (tcp:// or unix://) — the adapter that makes a\n\
               \x20                           listening mock/proxy SPAWNABLE (`stdio.mock`, `stdio.proxy`)",
        run: Run::Args(relay::run),
    },
    Verb {
        name: "broker",
        help: "  prova broker              spec scaffolding: the single-machine reference placement broker the\n\
               \x20                           conformance suite spawns — not needed to use prova (see placement.md)",
        run: Run::Args(broker_subcommand),
    },
    Verb {
        name: "start",
        help: "  prova start <topology>    stand up a topology detached (returns; use `down` to stop)",
        run: Run::Args(start_subcommand),
    },
    Verb {
        name: "reap",
        help: "  prova reap                (internal) the conduct janitor a run spawns: sweeps leased process\n\
               \x20                           groups when the spawning prova dies (`prova learn reap`)",
        run: Run::Args(|_args| {
            // Read registrations on stdin until the spawning prova dies (pipe EOF, delivered by
            // the kernel for every death), then sweep. Never invoked by hand; harmless if it is.
            std::process::ExitCode::from(prova_core::lease::reaper_main() as u8)
        }),
    },
    Verb {
        name: "down",
        help: "  prova down <topology>     tear down a detached topology",
        run: Run::Args(down_subcommand),
    },
    Verb {
        name: "ps",
        help: "  prova ps [--json]         list running topologies: endpoints and their values' plain fields",
        run: Run::Args(ps_subcommand),
    },
    Verb {
        name: "var-dir",
        help: "  prova var-dir [--manifest PATH]  this package's state directory, resolved (PROVA_VAR_DIR's\n\
               \x20                           keyed subdir when set), printed alone: what a tool removes by value",
        run: Run::Args(var::var_dir_subcommand),
    },
    Verb {
        name: "tree",
        help: "  prova tree --rev <rev>    the tree fingerprint a run at <rev> records, read from that revision\n\
               \x20                           through git, never the worktree (what `run show` names a run's tree by)",
        run: Run::Args(tree::tree_subcommand),
    },
    Verb {
        name: "package",
        help: "  prova package lint <f>... check package files against the namespacing grammar",
        run: Run::Args(package_subcommand),
    },
    Verb {
        name: "packages",
        help: "  prova packages [<query>]  search the configured package registries (no query lists all;\n\
               \x20                           `info <name>` details; `add <name>[@ref]` pins into [dependencies])",
        run: Run::Args(registry::run),
    },
];

/// Deprecated verb spellings — one release's bridge to the `package` vocabulary, retiring at 1.0
/// with the other pre-1.0 spellings. Dispatch still lands on the canonical verb; the warning is
/// what teaches the rename.
const DEPRECATED_VERBS: &[(&str, &str)] = &[("plugin", "package"), ("plugins", "packages")];

/// Retired verb spellings — the state-verb surface the lane grammar replaced (query consolidation).
/// Unlike a deprecation, these do NOT dispatch: a state is a `--flag` on its lane now, not its own
/// verb. The tombstone refuses and names the new spelling — kinder to muscle memory (agents most of
/// all) than the run path's "no such file", and honest that the old command is gone.
const RETIRED_VERBS: &[(&str, &str)] = &[
    ("promises", "prova tests --promises"),
    ("burndown", "prova tests burndown"),
    ("falsify", "prova tests falsify"),
    // `backlog` was the specs lane's cold-state view; it is now `prova specs --backlog` (and its
    // one write moved to `prova specs promote <id>`).
    ("backlog", "prova specs --backlog"),
    // `list` was the tests-lane node listing; `prova tests` is its lane-named, state-tagged
    // successor (and the MCP `list` tool renamed to `tests` in step).
    ("list", "prova tests"),
];

/// MCP tool names whose CLI spelling differs — the parity contract's teaching half
/// (docs/design/mcp-mode.md#cli-mcp-verb-parity): every tool name typed at the CLI dispatches or
/// teaches, never falls through to the run path's "no such file". Unlike RETIRED_VERBS these were
/// never CLI verbs; the message names the CLI twin. `mcp_tools_are_real_verbs` holds this table
/// and the router's KNOWN_MCP_ONLY set equal, so a new divergence cannot ship untaught.
const MCP_SPELLINGS: &[(&str, &str)] = &[
    // The verified write is lane-scoped at the CLI (drivers are `prova <lane> <driver>`; MCP
    // tools are flat).
    ("capture", "the MCP `capture` tool's CLI spelling is `prova specs capture <id> \"<prose>\" --file <doc>`"),
    // `status` is the MCP server's held-topology view — its own warm holds plus the detached
    // records under the package it is aimed at. At the CLI that second half is `prova ps` (there
    // is no warm half: a CLI process holds nothing across invocations); increment 7
    // (docs/plans/query-consolidation.md) unifies the vocabulary.
    ("status", "the MCP `status` tool lists held topologies — the server's own, plus the package's detached ones; at the CLI that view is `prova ps`"),
    // A job is how MCP starts a plant without holding the call; at the CLI the plant is the command itself.
    ("job", "the MCP `job` tool asks what became of a plant MCP's `run { falsify, patch }` started; at the CLI the plant runs in the foreground: `prova tests falsify --patch <diff>`"),
];

/// `prova --help`, assembled from the verb table so the two cannot disagree.
fn help_text() -> String {
    let verbs: Vec<&str> = VERBS.iter().map(|v| v.help).collect();
    format!(
        "usage:\n\
         \x20 prova <file-or-dir>...    run the given files/dirs\n\
         \x20 prova                     run the suite declared in prova.toml (found by walking up)\n\
         {}\n\n{OPTIONS}",
        verbs.join("\n")
    )
}

const OPTIONS: &str = "\
options:
  -p, --profile NAME        run a profile from the manifest
      --manifest PATH       use a specific manifest (default ./prova.toml)
      --format console|json|tap  output format (--json is shorthand)
      --color auto|always|never  color console output (default auto: TTY only; honors NO_COLOR)
  -q, --quiet               only print failures, the recap, and the summary
      --heed[=SEL,...]      fail the run on DUE reminders — bare heeds all; =SEL heeds only those
                            matching a reminder name/tag. Ad-hoc form of a profile's `heed`
      --archetect-local     archetect: renders use your local checkouts (archetect's -l, from your
                            archetect config's locals.paths); refused under CI. Was --local
      --junit PATH          also write a JUnit XML report to PATH (for CI; composes with --format)
      --gha auto|on|off     GitHub Actions annotations + step summary (default auto: when in GHA)
  -j, --jobs N              run up to N units concurrently — tests contending on one tool
                            (cargo, a port) declare locks instead of dialing this to 1: the
                            scheduler serializes only the holders (`prova learn locks`)
  -P, --package name=source add an ad-hoc package (repeatable; layers over the manifest)
      --dep name=<tag|rev|path>
                            override a declared dependency's pin for THIS run only (repeatable;
                            also PROVA_DEP_<NAME>); no file is touched, the run record names it
  -k PATTERN                select nodes whose path contains PATTERN (repeatable; !PAT excludes)
      --tags a,b            select nodes tagged with any listed tag (repeatable; !tag excludes)
      --node PATH           select an exact node path (repeatable) — re-run what a report named
                            (naming a switched test implies its switch)
      --covering CLAIM      select the proofs whose `covers` discharge CLAIM (repeatable) — a full
                            address (docs/x.md#id), a bare id, or a whole doc path: the slice's
                            acceptance gate as a selector, never prose
  -s, --switch a,b          throw opt-in switches: run tests marked `switch = ...`, which are
                            otherwise held back (repeatable; unions with [run]/profile `switches`)
      --last-failed         select only the nodes that failed in the previous run
      --resume              run only what the previous run of this LANE over the identical tree
                            did not pass; carry its passes forward as `reused` (refuses, naming
                            why, when the tree, prova or the lane changed)
      --reuse               carry forward a prior pass of every test declaring `inputs = {…}`
                            whose inputs, declaring file and prova version are byte-identical,
                            even across trees — recorded as reused (inputs unchanged)
      --touched PATH        run only the tests a change reaches: each test whose declared `inputs`
                            or own proof file meet a touched PATH (repeatable, package-root-
                            relative), plus every test that declares none or is live, which
                            always run; the record names the ones it left among deselected
      --touched-from FILE   the same, one touched path a line
      --uncached            serve no module's account from the conduct cache: every module adapter
                            conducts in full (the audit run); what it conducts green is still filed
      --flakes fail|warn    a test that failed and passed on the same tree is FLAKY (a defect):
                            `fail` (default) exits 1 on it, `warn` reports it without failing;
                            wins over the manifest's `flakes`
      --never-seen-red fail|warn  a test this run ran that has never failed by its own assertion has
                            never shown it can catch a broken system: `fail` (default) exits 1 on
                            a run otherwise green, `warn` names it without failing
      --requires skip|strict  an unmet `requires`: `skip` (default) skips the test with its reason;
                            `strict` (a gate's mode) fails it as infra, kind `requires-unmet` —
                            a gate never reads a missing tool as a pass (env: PROVA_REQUIRES)
      --topology NAME       require attaching to the held topology NAME (error when not running) —
                            judge the LIVE environment, never a silently fresh one
      --fresh               ignore held topologies: always provision fresh (the CI behavior)
      --promises            select only promised tests — the open surface (composes with --list)
      --proofs              select only settled proofs — the mirror of --promises (composes; the
                            two are mutually exclusive)
      --due                 promises fall due: open promises report as real failures (burndown's mode;
                            alone, the whole suite tolerates no open promise)
      --allow-empty         a selection matching no tests is OK (default: that is an error)
  -u, --update-snapshots    (re)write snapshots instead of comparing (matches_snapshot)
      --update-baseline     move ratchet baselines toward this run's measurements (tightens only;
                            refuses to loosen) — .prova/baselines/ (measure.ratchet)
      --unreferenced M      snapshots no test used: ignore (default) | warn | delete (full runs only)
  -U, --update              refresh cached assets this invocation touches: git package sources
                            here (and the registry cache / archetype checkouts on their verbs) —
                            never the [runner] provision, which has its own flag below
      --reprovision         distrust the [runner] provision: rebuild the subject even when fresh
                            (a provision is a build product of the tree, not a cached asset)
      --offline             never fetch git plugin sources; use only what is already cached
      --list                discover tests without running them (respects selection)
      --record PATH         also write the run record here (always written to .prova/var/) — what
                            executed and, named individually, what did NOT: see `prova attest`
  -V, --version             print version
  -h, --help                print this help";

/// The running prova version, checked against each plugin's `requires.prova` compatibility range.
const PROVA_VERSION: &str = prova_core::VERSION;

#[derive(Clone, Copy)]
enum Format {
    Console,
    Json,
    Tap,
}

/// Match `--name value` / `--name=value` (and any aliases); returns the value if `arg` is one.
fn value_flag(arg: &str, args: &mut impl Iterator<Item = String>, names: &[&str]) -> Option<String> {
    for name in names {
        if let Some(v) = arg.strip_prefix(&format!("{name}=")) {
            return Some(v.to_string());
        }
        if arg == *name {
            return Some(args.next().unwrap_or_default());
        }
    }
    None
}

/// `--format json|console` on a report verb: `None` when `arg` is not the flag, else whether JSON
/// was asked for, or the usage exit for any other value (said, naming the verb and both formats).
fn format_flag(arg: &str, args: &mut impl Iterator<Item = String>, verb: &str) -> Option<Result<bool, ExitCode>> {
    let v = value_flag(arg, args, &["--format"])?;
    Some(match v.as_str() {
        "json" => Ok(true),
        "console" => Ok(false),
        other => {
            prova_core::errln!("prova: {verb}: unknown format {other:?} (expected console|json)");
            Err(crate::exit::config())
        }
    })
}

/// Read and parse the package manifest at `home.manifest` — the shared front half of every verb
/// that starts from the manifest. Prints the error and yields exit 2 on failure.
fn read_manifest(home: &home::Home) -> Result<Manifest, ExitCode> {
    std::fs::read_to_string(&home.manifest).map_err(|e| e.to_string()).and_then(|text| Manifest::parse(&text)).map_err(
        |e| {
            prova_core::errln!("prova: {e}");
            crate::exit::config()
        },
    )
}

fn main() -> ExitCode {
    // A plant started as a job keeps its record for its whole life; every other prova is itself.
    plant::job::run(|| crate::exit::panics_in_main_are_internal(main_body))
}

fn main_body() -> ExitCode {
    crate::exit::planted_panic();
    // The state-root escape hatch is validated for EVERY invocation, before any dispatch — a
    // misconfigured `PROVA_VAR_DIR` must fail identically whether or not this particular command
    // would have recorded anything (see `var`). An active override then announces itself on stderr,
    // so relocated state can never be an invisible machine difference.
    if let Err(diagnostic) = var::check_env() {
        prova_core::errln!("prova: {diagnostic}");
        return crate::exit::config();
    }
    var::announce();

    // Every git a run starts copies no sample hooks into a new repository (git_template), before any thread of its own.
    git_template::settle();

    // A gate's scratch where its host says (gate_tmpdir): settled before any thread of the run's own, refused by name.
    let _gate_dir = match gate_tmpdir::settle() {
        Ok(dir) => dir,
        Err(why) => {
            prova_core::errln!("prova: infra: {why}");
            return crate::exit::host();
        }
    };

    // Reap the scratch of runs whose owners are gone, once, before anything else
    // (docs/design/agent-ergonomics.md#scope-tempdirs-outlive-a-run-that-never-tears-down).
    // Unconditional across verbs on purpose: removal used to live only on the teardown path, so
    // every killed or crashed run leaked, and tying the sweep to scratch ALLOCATION would have
    // left `prova eval` — the verb an agent runs most — never cleaning anything.
    prova_core::scratch::boot();

    // A plant (`prova tests falsify --patch`) left by a dead run is restored before anything reads the
    // tree, by name; a live plant's tree is no tree to judge, so nothing runs beside it.
    if let Some(code) = plant::boot() {
        return code;
    }

    // Nothing re-execs (docs/design/manifest.md#runner-is-the-subject-not-the-conductor): the
    // binary you invoke conducts. `[runner]` names the binary UNDER TEST, provisioned just in
    // time by the run path and injected as `prova.bin` — see `cmd_run::provision_subject`.

    // The one clock (docs/design/clock.md): made here, once, and handed to every verb that reads time.
    let clock = prova_clock::Clock::system();

    // Subcommands dispatch through the verb table; everything else is the run path.
    let mut raw = std::env::args().skip(1).peekable();
    if let Some(first) = raw.peek() {
        if let Some(verb) = VERBS.iter().find(|v| v.name == *first) {
            raw.next();
            let args: Vec<String> = raw.collect();
            // A wrapped cargo that builds has its build dir held from the volume's sweep while it runs (build_lease).
            // `prova run` takes its own in dispatch::run, so the run's record names the lease it held.
            let _lease = (verb.name == "lock" && build_lease::wraps_heavy_cargo(&args)).then(build_lease::hold);
            return verb.run.on(args, &clock);
        }
        if let Some((old, new)) = DEPRECATED_VERBS.iter().find(|(old, _)| old == first) {
            prova_core::errln!("prova: `prova {old}` is deprecated — use `prova {new}` (retires at 1.0)");
            let Some(verb) = VERBS.iter().find(|v| v.name == *new) else {
                prova_core::errln!("prova: internal: deprecated verb `{old}` maps to unknown `{new}`");
                return ExitCode::from(crate::exit::EXIT_INTERNAL);
            };
            raw.next();
            return verb.run.on(raw.collect(), &clock);
        }
        if let Some((old, replacement)) = RETIRED_VERBS.iter().find(|(old, _)| old == first) {
            prova_core::errln!(
                "prova: `prova {old}` was retired — use `{replacement}` (a state is a flag on its lane now)"
            );
            return crate::exit::config();
        }
        if let Some((name, teach)) = MCP_SPELLINGS.iter().find(|(name, _)| name == first) {
            prova_core::errln!("prova: `{name}` is not a CLI verb — {teach}");
            return crate::exit::config();
        }
    }
    // The run path builds too (its black-box proofs drive the workspace's artifacts): dispatch::run holds the build
    // dir's lease for the run, and its record names it.
    run(std::env::args().skip(1).collect(), &clock)
}

mod build_lease;
mod checkout_dirs;

mod cmd_meta;
use cmd_meta::*;

mod cmd_specs;
use cmd_specs::*;

mod cmd_run;
use cmd_run::*;

mod cmd_attest;
mod cmd_dirs;
mod cmd_doctor;
mod cmd_flakes;
mod cmd_reports;
mod lint_floor;
use cmd_attest::*;

mod cmd_eval;
use cmd_eval::*;

mod cmd_strays;
/// `prova stress`: N copies of each selected nextest case, beside burners (docs/design/flakes.md).
mod cmd_stress;

mod cmd_topo;
use cmd_topo::*;

mod dispatch;
use dispatch::*;

mod suites;
use suites::*;

#[cfg(test)]
#[allow(clippy::items_after_test_module)] // the helpers below are shared with mcp.rs, not test-only
mod tests {
    use super::*;

    #[test]
    fn missing_stub_warning_fires_only_without_a_stub() {
        let base = std::env::temp_dir().join(format!("prova-lint-stub-{}", std::process::id()));
        let dir = base.join("plugin");
        std::fs::create_dir_all(&dir).unwrap();
        let ns = Some(("postgres".to_string(), dir.clone()));

        // No library/ → warns.
        let w = missing_stub_warning(&ns).expect("should warn without a stub");
        assert!(w.contains("library/postgres.lua"), "{w}");

        // With library/postgres.lua → silent.
        std::fs::create_dir_all(dir.join("library")).unwrap();
        std::fs::write(dir.join("library").join("postgres.lua"), "---@meta postgres\n").unwrap();
        assert!(missing_stub_warning(&ns).is_none());

        // No namespace at all (headless file with no parent info) → nothing to advise.
        assert!(missing_stub_warning(&None).is_none());

        std::fs::remove_dir_all(&base).ok();
    }

    /// Collect every verb a document tells the agent to RUN — the word after "prova " in
    /// backticked/fenced command position — skipping non-verb shapes: flags (`prova --list`),
    /// placeholders (`prova <verb>`), file arguments, and `prova.toml`-style dotted names.
    /// Plain-prose "prova" (the product name) is not a command and is not linted.
    fn verbs_uttered(doc: &str) -> Vec<String> {
        let mut chunks: Vec<&str> = doc.split("`prova ").skip(1).collect();
        // Fenced examples put commands at line start with no inline backticks.
        chunks.extend(doc.lines().map(str::trim_start).filter_map(|l| l.strip_prefix("prova ")));
        let mut out = Vec::new();
        for chunk in chunks {
            let word: String =
                chunk.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
            if !word.is_empty()
                && word.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && !chunk.starts_with(&format!("{word}."))
            {
                out.push(word);
            }
        }
        out
    }

    /// The reference lint (docs/plans/autodidact.md §2.6.7): every verb the skill and the topics
    /// tell an agent to run must exist in the verb table — the docs cannot advertise a command
    /// the binary would reject.
    #[test]
    fn skill_and_topics_only_name_real_verbs() {
        let known: std::collections::BTreeSet<&str> = VERBS.iter().map(|v| v.name).collect();
        // Words that follow `prova ` without being subcommand verbs: run-path/general usage.
        let non_verbs = ["run", "package", "environment", "release"];
        let docs: Vec<(&str, &str)> = std::iter::once(("skill.md", SKILL))
            .chain(learn::Topic::ALL.iter().map(|t| (t.key(), t.rendered_source_for_lint())))
            .collect();
        for (name, doc) in docs {
            for verb in verbs_uttered(doc) {
                assert!(
                    known.contains(verb.as_str()) || non_verbs.contains(&verb.as_str()),
                    "{name} tells the agent to run `prova {verb}`, which is not a verb the \
                     binary dispatches — fix the doc or add the verb to VERBS"
                );
            }
        }
    }

    /// Predictability as a gate: every verb teaches itself — `prova learn <verb>` must resolve and
    /// never dead-end. The mirror of `skill_and_topics_only_name_real_verbs` (that one: every verb a
    /// doc names is real; this one: every verb a user can type is documented).
    ///
    /// A UNIT test on purpose, not a black-box `.prova.lua` proof: the invariant is a correspondence
    /// between two in-process source tables (`VERBS` ↔ `learn::resolves`). Recovering the verb list
    /// black-box would mean parsing `--help` — fragile and indirect for no gain. Adding a verb with
    /// no learn home fails HERE, so the invariant cannot silently rot (docs/plans/terminology.md).
    #[test]
    fn every_verb_resolves_in_learn() {
        for verb in VERBS {
            // `learn` is the catalog verb itself: `prova learn` (no topic) IS its documentation, so
            // it needs no topic of its own.
            if verb.name == "learn" {
                continue;
            }
            assert!(
                learn::resolves(verb.name),
                "`prova {name}` has no learn topic — `prova learn {name}` would dead-end. Give it a \
                 topic key, or a command-keyword alias in learn.rs (docs/plans/terminology.md).",
                name = verb.name,
            );
        }
    }

    /// Every verb's help text names the verb it dispatches — the row documents itself.
    #[test]
    fn every_verb_documents_itself() {
        for verb in VERBS {
            assert!(
                verb.help.contains(&format!("prova {}", verb.name)),
                "verb `{}` has help text that never mentions it",
                verb.name
            );
        }
        // And the assembled help is the verbs, in order.
        let help = help_text();
        for verb in VERBS {
            assert!(help.contains(verb.help), "help_text() dropped `{}`", verb.name);
        }
    }

    /// Lane–surface parity (docs/plans/query-consolidation.md, increment 1). The three lanes
    /// (`prova_core::LANES`) are prova's top-level vocabulary; each must be reachable the same way on
    /// every surface it fronts — a `prova <lane>` verb and a `prova learn <lane>` topic. This is the
    /// sibling of `every_verb_resolves_in_learn`: a correspondence between in-process source tables
    /// (`LANES` ↔ `VERBS` ↔ `Topic::resolve`), so a unit test reads it directly rather than parsing
    /// `--help`.
    ///
    /// Three legs now: a `prova <lane>` verb, a `prova learn <lane>` topic, AND a same-named MCP
    /// tool — the correspondence is `LANES` ↔ `VERBS` ↔ `Topic::resolve` ↔ the MCP router. The MCP
    /// leg landed in increment 8 once tool-per-lane was settled (the alternative, one
    /// lane-parameterized `query` tool, was rejected — matching verb names is what lets an agent and
    /// a user share one lane vocabulary). A lane that loses any leg fails here.
    ///
    /// Legs the plan wires in a later increment live in `KNOWN_GAPS`. A row there is a promise, not a
    /// mute: the minimality check below FAILS once the leg is wired, so closing a gap forces deleting
    /// its row — graduation, exactly as an honored promise fails until its flag is removed.
    #[test]
    fn lane_surface_parity() {
        // All three legs are wired, so KNOWN_GAPS is empty. A row here is a promise, not a mute: the
        // minimality check below FAILS once a listed leg is wired, forcing its deletion (graduation).
        const KNOWN_GAPS: &[(&str, &str)] = &[];
        let has_verb = |lane: &str| VERBS.iter().any(|v| v.name == lane);
        let has_topic = |lane: &str| learn::Topic::resolve(lane).is_some();
        // The live MCP tool surface, read from the router (never a hand-kept list). Every lane must
        // be reachable by a same-named tool, so an agent and a user share one lane vocabulary.
        let tools: std::collections::BTreeSet<String> =
            mcp::ProvaMcpServer::tool_router().list_all().into_iter().map(|t| t.name.into_owned()).collect();
        let has_tool = |lane: &str| tools.contains(lane);

        for lane in prova_core::LANES {
            if !KNOWN_GAPS.contains(&(lane.key, "verb")) {
                assert!(
                    has_verb(lane.key),
                    "lane `{key}` has no `prova {key}` verb — add it to VERBS, or list \
                     (\"{key}\", \"verb\") in KNOWN_GAPS with the increment that will \
                     (docs/plans/query-consolidation.md).",
                    key = lane.key,
                );
            }
            // Topic leg: no known gaps — every lane must teach itself today, like every verb does.
            assert!(
                has_topic(lane.key),
                "lane `{key}` has no `prova learn {key}` topic — `prova learn {key}` would dead-end.",
                key = lane.key,
            );
            if !KNOWN_GAPS.contains(&(lane.key, "mcp")) {
                assert!(
                    has_tool(lane.key),
                    "lane `{key}` has no MCP tool named `{key}` — an agent cannot reach the {key} \
                     lane, breaking CLI↔MCP parity (docs/plans/query-consolidation.md).",
                    key = lane.key,
                );
            }
        }

        // Minimality / graduation: every listed gap must still be an actual gap.
        for (lane, surface) in KNOWN_GAPS {
            let still_gapped = match *surface {
                "verb" => !has_verb(lane),
                "topic" => !has_topic(lane),
                "mcp" => !has_tool(lane),
                other => panic!("KNOWN_GAPS names an unknown surface {other:?}"),
            };
            assert!(
                still_gapped,
                "lane `{lane}` surface `{surface}` is now wired — delete its KNOWN_GAPS row (the gap \
                 is closed; graduate it).",
            );
        }
    }

    /// CLI↔MCP alignment: every tool the MCP server exposes maps to a real CLI verb of the same name
    /// — the two surfaces name the same capabilities identically. The mirror of
    /// `skill_and_topics_only_name_real_verbs` (the docs an agent reads) for the tools an agent
    /// calls. Reads the LIVE router (`mcp::tool_names`), so a tool added or renamed in a `#[tool]`
    /// attribute is caught without touching this test.
    ///
    /// Deliberately MCP-only tools live in `KNOWN_MCP_ONLY` with their reason; the minimality check
    /// fails if the router stops exposing one, so the list cannot rot. (docs/plans/query-consolidation.md)
    #[test]
    fn mcp_tools_are_real_verbs() {
        // MCP tools with no same-named TOP-LEVEL CLI verb, and why — every one of these MUST also
        // sit in MCP_SPELLINGS so the name teaches at the CLI instead of falling through to the
        // run path's "no such file" (docs/design/mcp-mode.md#cli-mcp-verb-parity).
        // `capture`'s CLI spelling is the lane driver `prova specs capture` (one verified write,
        // two spellings; drivers are lane-scoped, tools are flat). `status` is the held-topology
        // view whose CLI twin is `ps`; increment 7 unifies the topology lifecycle vocabulary.
        // `job` asks after a plant MCP started detached; the CLI runs its own in the foreground.
        // (`introspect` graduated: it now has a `prova introspect` CLI verb — increment 8.)
        const KNOWN_MCP_ONLY: &[&str] = &["status", "capture", "job"];
        let known: std::collections::BTreeSet<&str> = VERBS.iter().map(|v| v.name).collect();

        // Read the LIVE router (never a hand-kept list) — a tool added or renamed in a `#[tool]`
        // attribute is caught without touching this test. Building the router is side-effect-free.
        let tools: Vec<String> =
            mcp::ProvaMcpServer::tool_router().list_all().into_iter().map(|t| t.name.into_owned()).collect();
        assert!(!tools.is_empty(), "the MCP router exposes no tools — the wiring is broken");

        for tool in &tools {
            assert!(
                known.contains(tool.as_str()) || KNOWN_MCP_ONLY.contains(&tool.as_str()),
                "MCP exposes a `{tool}` tool with no `prova {tool}` CLI verb — add the verb, rename \
                 the tool to match, or list it in KNOWN_MCP_ONLY with a reason \
                 (docs/plans/query-consolidation.md).",
            );
        }

        // Minimality: don't let KNOWN_MCP_ONLY carry a name the router no longer exposes.
        for name in KNOWN_MCP_ONLY {
            assert!(
                tools.iter().any(|t| t == name),
                "KNOWN_MCP_ONLY lists `{name}`, which the MCP router no longer exposes — delete the \
                 row.",
            );
        }

        // The teaching half of the parity contract: the allowlist and the redirect table are the
        // same set. A divergent tool name that does not teach is exactly the first-try miss the
        // field report described; a teaching row for a name that dispatches (or is gone) is rot.
        let taught: std::collections::BTreeSet<&str> = MCP_SPELLINGS.iter().map(|(name, _)| *name).collect();
        let allowed: std::collections::BTreeSet<&str> = KNOWN_MCP_ONLY.iter().copied().collect();
        assert_eq!(
            taught, allowed,
            "MCP_SPELLINGS (teaches at the CLI) and KNOWN_MCP_ONLY (allowed to diverge) must name \
             the same tools — a divergence must teach, and only divergences may.",
        );
    }

    /// `prova capabilities` enumerates from `builtin_capability_names()`; that list must not drift
    /// from what the engine actually treats as built-in — every name it advertises must satisfy
    /// `is_builtin_capability`, or the report would claim a probe prova cannot perform.
    #[test]
    fn builtin_capability_names_are_all_builtin() {
        for name in prova_core::builtin_capability_names() {
            assert!(
                prova_core::is_builtin_capability(name),
                "`{name}` is in builtin_capability_names() but is_builtin_capability disagrees",
            );
        }
    }
}

/// Forwards every event and records the paths of failed nodes, so `--last-failed` can select
/// exactly them next run.
/// Watches the event stream and remembers what became of every leaf — for `--last-failed` (the
/// failures alone) and for the run record (all of it, including the skips and their reasons).
///
/// A reporter is the right seam: the executor already emits exactly one `NodeFinished` per leaf
/// that ran, so recording is an observation of the ordinary path rather than a second pass over it.
/// What never reaches this stream is precisely what never ran — the deselected — and those come
/// from the summary instead.
struct FailureRecorder {
    inner: Box<dyn Reporter>,
    failed: Vec<String>,
    executed: std::collections::BTreeMap<String, record::Executed>,
    /// Each failed or flaky leaf's own words, keyed as `executed` is (E m/14546).
    failures: std::collections::BTreeMap<String, prova_core::ledger::Failure>,
    /// Each executed leaf's own wall time in milliseconds, keyed as `executed` is, so a reader prices
    /// a leaf from the record and never from the human lines. A skipped leaf did not execute: none.
    executed_ms: std::collections::BTreeMap<String, u64>,
    skipped: Vec<record::Skipped>,
    /// The run journal (docs/plans/resume.md): every settled leaf, on disk the moment it settles.
    /// `None` for a narrowed run, or one with no tree to key it on.
    journal: Option<journal::Writer>,
    /// The flake check (crate::flakes): what earlier runs on this tree failed, and the flakes found.
    flakes: flakes::Watch,
    /// The build dir whose lease this run holds (D m/34505): the run's own, handed to its summary and its record.
    pub(crate) build_dir: Option<String>,
    /// Each claim a leaf spoke for by its `claim:<id>` tag: claim id → the leaves' record keys (R m/83596).
    claims: std::collections::BTreeMap<String, Vec<String>>,
    /// `t:attach` copies by leaf path, held until that leaf's `NodeFinished`; a failure's record names them.
    attached: std::collections::HashMap<String, Vec<prova_core::ledger::Attachment>>,
    /// Every leaf that settled, as the seen account reads it (crate::seen).
    seen: Vec<prova_core::seen::Ran>,
    /// The `requires` a leaf skipped on, held until that leaf's `NodeFinished`: its skip keeps it.
    requires_unmet: std::collections::HashMap<String, String>,
}

impl FailureRecorder {
    /// Note that the leaf at `key` speaks for each claim its `tags` name.
    fn speaks_for(&mut self, key: &str, tags: &[String]) {
        for claim in tags.iter().filter_map(|tag| prova_core::ledger::claim_of(tag)) {
            self.claims.entry(claim.to_string()).or_default().push(key.to_string());
        }
    }
}

impl Reporter for FailureRecorder {
    fn event(&mut self, event: &prova_core::Event) {
        // The run's end: judge the deputed account, and hand the sinks a summary that counts the
        // flakes — the tally is where a flake must be seen, never as a plain pass.
        if let prova_core::Event::RunFinished { summary } = event {
            self.flakes.settle_deputed();
            let mut summary = (*summary).clone();
            self.flakes.apply(&mut summary);
            summary.build_dir.clone_from(&self.build_dir);
            self.inner.event(&prova_core::Event::RunFinished { summary: &summary });
            return;
        }
        // A carried leaf speaks for its claims as it did in the run that executed it: the record's `executed` says it
        // was reused, and a claim none of whose leaves ran here is still proven by them (R m/87036).
        if let prova_core::Event::NodeReused { path, file, tags, .. } = event {
            self.speaks_for(&record::qualified(path, *file), tags);
        }
        if let prova_core::Event::RequiresUnmet { path, requires } = event {
            self.requires_unmet.insert((*path).to_string(), (*requires).to_string());
        }
        if let prova_core::Event::Attached { path, name, file } = event {
            let attachment = prova_core::ledger::Attachment { name: (*name).to_string(), file: (*file).to_string() };
            self.attached.entry((*path).to_string()).or_default().push(attachment);
        }
        if let prova_core::Event::NodeFinished {
            path,
            outcome,
            duration,
            message,
            file,
            line,
            infra,
            tags,
            asserted_red,
            ..
        } = event
        {
            // `--last-failed` re-selects with `--node`, which matches the raw path; the record is
            // keyed on the file-qualified one, so two files' same-named tests stay distinct.
            let key = record::qualified(path, *file);
            if *outcome != prova_core::Outcome::Skipped {
                self.executed_ms.insert(key.clone(), u64::try_from(duration.as_millis()).unwrap_or(u64::MAX));
            }
            // The run's own leaf is no test: it has no assertion to have seen red.
            if *path != prova_core::leaves::ROW {
                self.seen.push(prova_core::seen::Ran {
                    test: key.clone(),
                    passed: *outcome == prova_core::Outcome::Passed,
                    asserted_red: *asserted_red,
                    changed: false,
                    file: file.map(str::to_string),
                });
            }
            self.speaks_for(&key, tags);
            let mut row = journal::Row {
                path: key.clone(),
                outcome: outcome.as_str().to_string(),
                from: None,
                first_failure: None,
                cause: None,
                adopted: self.flakes.adopted_by(&key),
            };
            match outcome {
                prova_core::Outcome::Failed => {
                    row.first_failure = flakes::first_line(*message);
                    let cause = infra.map(|_| prova_core::ledger::CAUSE_INFRA);
                    row.cause = cause.map(str::to_owned);
                    let mut words = prova_core::ledger::Failure::new(message.unwrap_or("failed"), *line, cause);
                    words.infra_kind = infra.and_then(|i| i.kind.clone());
                    words.attachments = self.attached.remove(*path).unwrap_or_default();
                    self.failures.insert(key.clone(), words);
                    self.failed.push(path.to_string());
                    self.executed.insert(key, record::Executed::Failed);
                }
                prova_core::Outcome::Passed => match self.flakes.leaf_passed(&key, path) {
                    Some((failed_run, first)) => {
                        row.outcome = "flaky".into();
                        row.from = Some(failed_run);
                        // The flake history keeps the earlier failure's first line, and no more.
                        let words = first.as_deref().unwrap_or("failed in an earlier run on this tree");
                        self.failures.insert(key.clone(), prova_core::ledger::Failure::new(words, *line, None));
                        row.first_failure = first;
                        self.executed.insert(key, record::Executed::Flaky);
                    }
                    None => {
                        self.executed.insert(key, record::Executed::Passed);
                    }
                },
                prova_core::Outcome::Promised => {
                    self.executed.insert(key, record::Executed::Promised);
                }
                // Verbatim: a reason paraphrased by the recorder is a reason nobody can act on.
                prova_core::Outcome::Skipped => self.skipped.push(record::Skipped {
                    path: key,
                    reason: message.unwrap_or("skipped").to_string(),
                    requires: self.requires_unmet.remove(*path),
                }),
            }
            if let Some(journal) = self.journal.as_mut() {
                journal.row(row);
            }
        }
        self.inner.event(event);
    }
}

/// Where `--last-failed` state lives: a small JSON list of node paths in the package's state
/// directory (`var`). Runs without a manifest home have nowhere durable to record, so the feature
/// quietly no-ops there.
///
/// READ path — resolves without creating anything, so `--last-failed` on a package that has never
/// recorded a failure leaves no directory behind.
fn last_failed_file(home: &Option<home::Home>) -> Option<std::path::PathBuf> {
    home.as_ref().map(|h| var::path(h).join(LAST_FAILED))
}

/// The record's basename. No leading dot: it already sits in a hidden, self-ignoring directory, and
/// a second layer of hiding only makes it harder to inspect while debugging.
const LAST_FAILED: &str = "last-failed.json";

fn load_last_failed(home: &Option<home::Home>) -> Option<Vec<String>> {
    let path = last_failed_file(home)?;
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn store_last_failed(home: &Option<home::Home>, failed: &[String]) {
    let Some(home) = home.as_ref() else {
        return;
    };
    // The run's own leaf is no node to select: alone, the next `--last-failed` runs everything, which is what asks it.
    let failed: Vec<&String> = failed.iter().filter(|path| *path != prova_core::leaves::ROW).collect();
    if failed.is_empty() {
        // Nothing failed: drop the record but leave the directory. Recreating it on every red run
        // would churn the `.gitignore` write for no gain.
        if let Some(path) = last_failed_file(&Some(home.clone())) {
            let _ = std::fs::remove_file(path);
        }
        return;
    }
    // WRITE path — this is the call that materializes `var/` and its self-ignoring `.gitignore`.
    let Ok(dir) = var::dir(home) else {
        return;
    };
    if let Ok(text) = serde_json::to_string_pretty(&failed) {
        let _ = std::fs::write(dir.join(LAST_FAILED), text);
    }
}

/// The embedded agent skill — versioned with the binary so it can never drift from the features.
const SKILL: &str = include_str!("skill.md");

/// `prova skill` prints the skill; `prova skill --install` writes it into the package's
/// `.claude/skills/prova/SKILL.md` (next to the manifest's package root) so the repo carries it.
fn skill_subcommand(args: Vec<String>) -> ExitCode {
    let install = args.iter().any(|a| a == "--install");
    if let Some(bad) = args.iter().find(|a| *a != "--install") {
        prova_core::errln!("prova: skill: unknown argument {bad:?} (expected --install or nothing)");
        return crate::exit::config();
    }
    if !install {
        prova_core::out!("{SKILL}");
        return ExitCode::SUCCESS;
    }
    let root = match home::find(&std::env::current_dir().unwrap_or_default()) {
        Ok(Some(h)) => h.dir,
        _ => std::env::current_dir().unwrap_or_default(),
    };
    let dir = root.join(".claude/skills/prova");
    let path = dir.join("SKILL.md");
    if let Err(err) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, SKILL)) {
        prova_core::errln!("prova: skill: could not write {}: {err}", path.display());
        return crate::exit::host();
    }
    prova_core::outln!("wrote {}", path.display());
    ExitCode::SUCCESS
}
