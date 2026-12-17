//! The dispatcher: `run(cli_args)` — flag parsing and the verb switch, decomposed along the
//! pipeline's own phases: parse flags → resolve home + environment → assemble config → answer
//! query verbs → run and conclude. `Err(ExitCode)` throughout means "exit the process with this
//! code now" — including the successful early exits (`--version`, `--help`, the listings).

use super::*;

mod journaling;
use journaling::{open_journal, plan_journal, JournalPlan};
mod conclude;
use conclude::conclude_run;
mod planting;
use planting::{drive_plant, hold_then_provision};

/// Everything the flag loop can set — one struct instead of thirty locals.
struct Cli {
    /// The one clock `main` made, handed to this run ([`run`]); a default Cli's is a manual clock that never moves.
    clock: prova_clock::Clock,
    format: Option<Format>,
    color: Option<report::ColorMode>,
    progress: Option<progress::Mode>,
    quiet: bool,
    heed: crate::manifest::Heed,
    switches: Vec<String>,
    junit: Option<String>,
    gha: Option<report::GhaMode>,
    jobs: Option<usize>,
    /// `--timeout <dur>`: cap every unit's wall clock for this run, overriding what each declares
    /// (docs/design/lifecycle.md#falsify-bounds-a-hanging-mutant).
    timeout_cap: Option<std::time::Duration>,
    update_snapshots: bool,
    update_baseline: Option<prova_core::baselines::BankSelection>,
    unreferenced: String, // ignore | warn | delete
    config: Option<String>,
    list: bool,
    // Internal: `prova tests` routes here as `--list --list-tagged` so the listing renders each node
    // with its promise⇄proof state (PROMISE / PROOF), while plain `--list` (and the retiring
    // `prova list`) stays bare paths. Not a user-facing flag.
    list_tagged: bool,
    // Internal: `prova specs backfill` routes here to list the proofs no claim backs (empty `covers`)
    // — the reverse of `owed`, a red→green worklist that gates (exit ≠0 while any is unbacked). Not a
    // user-facing flag.
    backfill: bool,
    // Internal: `prova reminders` routes here to COLLECT declared reminders (loading the suite,
    // like `--list`, without executing) and overlay the recorded state — so the verb works before
    // any run and shows live states after one. Not a user-facing flag.
    reminders_list: bool,
    reminders_state: Option<&'static str>,
    switches_list: bool,
    promises_only: bool,
    proofs_only: bool,
    falsify: bool,
    /// `--patch <file>` (`prova tests falsify --patch`): plant this unified diff in the clean working
    /// tree, run the selection under it, invert the verdict and restore the tree (crate::plant).
    patch: Option<String>,
    /// `--runs N` under `--patch`: how many runs the plant judges, each its own run and record.
    runs: Option<usize>,
    /// `--case <pattern>` under `--patch` (repeatable): adopted deputed cases the plant must turn red,
    /// judged one by one (a substring of `suite#name`).
    cases: Vec<String>,
    /// Set by the plant's driver, never by a flag: this run executes under a live plant.
    plant: Option<crate::plant::PlantRun>,
    // Held-topology attach (docs/design/topologies.md#attach-binds-by-name): `--fresh` opts a run
    // out of attaching to held topologies; `--topology NAME` insists on attaching to NAME.
    fresh: bool,
    require_topology: Option<String>,
    due: bool,
    explicit_paths: Vec<String>,
    profile: Option<String>,
    manifest_path: Option<String>,
    packages: Vec<String>,
    /// `--dep name=<tag|rev|path>` (repeatable): run-scoped dependency overrides.
    deps: Vec<String>,
    selection: prova_core::Selection,
    last_failed: bool,
    // `--resume` (docs/plans/resume.md): execute only what the previous run of this lane over the
    // identical tree did not pass, and carry the rest forward as `reused`.
    resume: bool,
    // `--reuse` (docs/plans/resume.md#phase-2): carry a prior pass of a leaf that declares `inputs`.
    reuse: bool,
    // `--uncached` (docs/plans/module-proofs.md): serve no conduct from the conduct cache, so every
    // module adapter conducts in full: the audit run. Its all-green conducts are still filed.
    uncached: bool,
    // `--flakes=fail|warn` (default fail): whether a run whose only blemish is a flake exits
    // non-zero. A flake is a defect (crate::flakes); `warn` reports it without failing the run.
    flakes_warn: Option<bool>,
    // `--never-seen-red=fail|warn` (default fail): whether a green run that ran a test never seen red exits non-zero
    // (crate::seen). Per run, never a package setting: `warn` reports them without failing the run.
    never_seen_red_warn: bool,
    // `--requires=skip|strict` (else `PROVA_REQUIRES`, else skip): what an unmet `requires` makes of
    // a test. `strict` is a gate's mode: an infra failure of kind `requires-unmet`, never a skip.
    requires: Option<prova_core::RequiresMode>,
    record_to: Option<std::path::PathBuf>,
    // `--allow-empty`: opt out of the empty-selection error, for the matrix leg that legitimately
    // selects nothing. Off by default, because a selection matching nothing is nearly always a typo
    // and a typo must not be green.
    allow_empty: bool,
    // Git-source freshness overrides for this run. `-U`/`--update` forces plugin updates (skips the
    // TTL + remote-hash gates); `--offline` forbids any network, using only what's already cached.
    update_force: bool,
    offline: bool,
    // `--reprovision`: distrust the [runner] provision and rebuild the subject even when fresh.
    // Deliberately NOT -U (docs/design/manifest.md#provision-refresh-respelling): a provision is
    // a build product of the working tree, not a cached remote asset, and the flag that means
    // "refresh my caches" must never also mean "rebuild my subject".
    reprovision: bool,
}

impl Default for Cli {
    fn default() -> Self {
        Cli {
            clock: prova_clock::ManualClock::new().clock(),
            format: None,
            color: None,
            progress: None,
            quiet: false,
            heed: crate::manifest::Heed::None,
            switches: Vec::new(),
            junit: None,
            gha: None,
            jobs: None,
            timeout_cap: None,
            update_snapshots: false,
            update_baseline: None,
            unreferenced: String::from("ignore"),
            config: None,
            list: false,
            list_tagged: false,
            backfill: false,
            reminders_list: false,
            reminders_state: None,
            switches_list: false,
            promises_only: false,
            proofs_only: false,
            falsify: false,
            patch: None,
            runs: None,
            cases: Vec::new(),
            plant: None,
            fresh: false,
            require_topology: None,
            due: false,
            explicit_paths: Vec::new(),
            profile: None,
            manifest_path: None,
            packages: Vec::new(),
            deps: Vec::new(),
            selection: prova_core::Selection::default(),
            last_failed: false,
            resume: false,
            reuse: false,
            uncached: false,
            flakes_warn: None,
            never_seen_red_warn: false,
            requires: None,
            record_to: None,
            allow_empty: false,
            update_force: false,
            offline: false,
            reprovision: false,
        }
    }
}

fn parse_cli(cli_args: Vec<String>) -> Result<Cli, ExitCode> {
    let mut cli = Cli::default();
    let mut args = cli_args.into_iter();
    while let Some(arg) = args.next() {
        if cli.run_flag(&arg, &mut args)? || cli.output_flag(&arg, &mut args)? || cli.plant_flag(&arg, &mut args)? {
            continue;
        }
        cli.bare_flag(&arg)?;
    }
    Ok(cli)
}

impl Cli {
    /// The value flags that shape WHAT runs: selection axes, profile/manifest, packages, jobs,
    /// topology attach, the record path, and selective heed. Returns whether `arg` was consumed.
    fn run_flag(&mut self, arg: &str, args: &mut impl Iterator<Item = String>) -> Result<bool, ExitCode> {
        // `--dep name=<tag|rev|path>` (repeatable): override a declared dependency's pin, this run only.
        if let Some(v) = value_flag(arg, args, &["--dep"]) {
            self.deps.push(v);
        // `-P name=source` (repeatable): an ad-hoc package, layered over the manifest (CLI wins).
        } else if let Some(v) = value_flag(arg, args, &["--package", "-P", "--plugin"]) {
            if arg.starts_with("--plugin") {
                prova_core::errln!("prova: `--plugin` is deprecated — use `--package` (retires at 1.0)");
            }
            self.packages.push(v);
        // `-k pattern` (repeatable): case-insensitive substring of the node path; `!pat` excludes.
        } else if let Some(v) = value_flag(arg, args, &["-k"]) {
            match v.strip_prefix('!') {
                Some(rest) => self.selection.keyword_excludes.push(rest.to_string()),
                None => self.selection.keywords.push(v),
            }
        // `--tags a,b` (repeatable): leaf has any listed tag; `!tag` excludes.
        } else if let Some(v) = value_flag(arg, args, &["--tags"]) {
            for t in v.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                match t.strip_prefix('!') {
                    Some(rest) => self.selection.tag_excludes.push(rest.to_string()),
                    None => self.selection.tags.push(t.to_string()),
                }
            }
        // `--node "full › node › path"` (repeatable): exact node selection — re-run precisely the
        // node a report named.
        } else if let Some(v) = value_flag(arg, args, &["--node"]) {
            self.selection.nodes.push(v);
        // `--covering <claim>` (repeatable): select the proofs whose `covers` discharge the named
        // claim — a full address, a bare id, or a whole doc path ("run the acceptance for THIS
        // slice", docs/design/agent-ergonomics.md#claim-scoped-selection).
        } else if let Some(v) = value_flag(arg, args, &["--covering"]) {
            self.selection.covering.push(v);
        // `-s class` / `--switch a,b` (repeatable): throw opt-in switches — authorize the named
        // classes for this run (docs/design/manifest.md#switches-not-env-capabilities). Unions
        // with `[run]`/profile `switches`; a throw authorizes, it never widens a profile's scope.
        } else if let Some(v) = value_flag(arg, args, &["--switch", "-s"]) {
            for s in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                self.switches.push(s.to_string());
            }
        // `--timeout <dur>`: the run-scoped cap. Refused rather than best-effort parsed, exactly
        // as the per-test option is — this is the flag whose entire job is to bound a run, so a
        // quietly-dropped value produces the unbounded run it was typed to prevent.
        } else if let Some(v) = value_flag(arg, args, &["--timeout"]) {
            match prova_core::model::require_duration("prova", "--timeout", &v) {
                Ok(d) => self.timeout_cap = Some(d),
                Err(e) => {
                    prova_core::errln!("prova: {e}");
                    return Err(crate::exit::config());
                }
            }
        } else if let Some(v) = value_flag(arg, args, &["--flakes"]) {
            match v.as_str() {
                "fail" => self.flakes_warn = Some(false),
                "warn" => self.flakes_warn = Some(true),
                other => {
                    prova_core::errln!("prova: unknown --flakes {other:?} (expected fail|warn)");
                    return Err(crate::exit::config());
                }
            }
        } else if let Some(v) = value_flag(arg, args, &["--never-seen-red"]) {
            match v.as_str() {
                "fail" => self.never_seen_red_warn = false,
                "warn" => self.never_seen_red_warn = true,
                other => {
                    prova_core::errln!("prova: unknown --never-seen-red {other:?} (expected fail|warn)");
                    return Err(crate::exit::config());
                }
            }
        } else if let Some(v) = value_flag(arg, args, &["--requires"]) {
            match prova_core::RequiresMode::parse(&v) {
                Ok(mode) => self.requires = Some(mode),
                Err(e) => {
                    prova_core::errln!("prova: --requires: {e}");
                    return Err(crate::exit::config());
                }
            }
        } else if let Some(v) = value_flag(arg, args, &["--jobs", "-j"]) {
            match v.parse::<usize>() {
                Ok(n) if n >= 1 => self.jobs = Some(n),
                _ => {
                    prova_core::errln!("prova: --jobs expects a positive integer, got {v:?}");
                    return Err(crate::exit::config());
                }
            }
        } else if let Some(v) = value_flag(arg, args, &["--profile", "-p"]) {
            self.profile = Some(v);
        } else if let Some(v) = value_flag(arg, args, &["--manifest"]) {
            self.manifest_path = Some(v);
        // `--topology NAME`: REQUIRE attaching to the held topology NAME — error rather than
        // silently provisioning fresh, because a run meant to judge a live environment (e.g. a
        // Tilt-injected work-in-progress build) must never quietly test something else.
        } else if let Some(v) = value_flag(arg, args, &["--topology"]) {
            self.require_topology = Some(v);
        // `--record <path>`: ALSO emit the run record here. The var/ copy is written either way and
        // is for the next command; this one is for CI to keep as an artifact, or a human to read.
        } else if let Some(v) = value_flag(arg, args, &["--record"]) {
            self.record_to = Some(std::path::PathBuf::from(v));
        // `--heed` (bare) heeds all DUE reminders; `--heed=<sel>[,<sel>]` heeds only the matching
        // ones (by reminder name/tag) — the ad-hoc form of a profile's `heed` list. Accumulates.
        } else if let Some(sels) = arg.strip_prefix("--update-baseline=") {
            // Named banking (docs/design/verifiers.md#baseline-bank-policy): move exactly the
            // matching metrics. An empty list is the bare form misspelled — refuse it.
            let names: Vec<String> =
                sels.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
            if names.is_empty() {
                prova_core::errln!(
                    "prova: --update-baseline= expects metric name(s), e.g. --update-baseline=rust.coverage.unit"
                );
                return Err(crate::exit::config());
            }
            self.update_baseline = Some(prova_core::baselines::BankSelection::Named(names));
        } else if let Some(sels) = arg.strip_prefix("--heed=") {
            let list: Vec<String> =
                sels.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
            self.heed = std::mem::take(&mut self.heed).merge(crate::manifest::Heed::Matching(list));
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// The value flags that shape OUTPUT: format, progress, color, report sinks, snapshot
    /// reconciliation, and the companion config override. Returns whether `arg` was consumed.
    fn output_flag(&mut self, arg: &str, args: &mut impl Iterator<Item = String>) -> Result<bool, ExitCode> {
        // `--format json` and `--format=json` both work.
        if let Some(v) = value_flag(arg, args, &["--format"]) {
            match v.as_str() {
                "json" => self.format = Some(Format::Json),
                "console" => self.format = Some(Format::Console),
                "tap" => self.format = Some(Format::Tap),
                other => {
                    prova_core::errln!("prova: unknown format {other:?} (expected console|json|tap)");
                    return Err(crate::exit::config());
                }
            }
        // `--progress auto|always|never`: report what a long pause IS (pulling, waiting) on
        // stderr. Separate from `--color` because it is a different stream and a different concern:
        // color styles stdout, progress narrates stderr, and neither can corrupt a machine format.
        } else if let Some(v) = value_flag(arg, args, &["--progress"]) {
            match progress::Mode::parse(&v) {
                Ok(mode) => self.progress = Some(mode),
                Err(e) => {
                    prova_core::errln!("prova: {e}");
                    return Err(crate::exit::config());
                }
            }
        // `--color auto|always|never`: color the console output (auto = only on a terminal).
        } else if let Some(v) = value_flag(arg, args, &["--color"]) {
            match report::ColorMode::parse(&v) {
                Some(mode) => self.color = Some(mode),
                None => {
                    prova_core::errln!("prova: unknown --color {v:?} (expected auto|always|never)");
                    return Err(crate::exit::config());
                }
            }
        // `--junit PATH`: write a JUnit XML report to a file, alongside whatever --format prints.
        } else if let Some(v) = value_flag(arg, args, &["--junit"]) {
            self.junit = Some(v);
        // `--gha auto|on|off`: the GitHub Actions sink (annotations + step summary).
        } else if let Some(v) = value_flag(arg, args, &["--gha"]) {
            match report::GhaMode::parse(&v) {
                Some(mode) => self.gha = Some(mode),
                None => {
                    prova_core::errln!("prova: unknown --gha {v:?} (expected auto|on|off)");
                    return Err(crate::exit::config());
                }
            }
        // `--unreferenced ignore|warn|delete`: what to do with `.snap` files no test referenced.
        } else if let Some(v) = value_flag(arg, args, &["--unreferenced"]) {
            match v.as_str() {
                "ignore" | "warn" | "delete" => self.unreferenced = v,
                other => {
                    prova_core::errln!("prova: unknown --unreferenced {other:?} (expected ignore|warn|delete)");
                    return Err(crate::exit::config());
                }
            }
        // `--config PATH`: override the companion config file (else `PROVA_CONFIG`, else the manifest
        // `config`, else `prova.lua`). Chiefly a testing affordance — point a run at a specific
        // config without editing a manifest.
        } else if let Some(v) = value_flag(arg, args, &["--config"]) {
            self.config = Some(v);
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// The bare flags and positional paths. `--version`/`--help` print and exit successfully.
    fn bare_flag(&mut self, arg: &str) -> Result<(), ExitCode> {
        match arg {
            "--list" => self.list = true,
            "--list-tagged" => {
                self.list = true;
                self.list_tagged = true;
            }
            "--backfill" => self.backfill = true,
            "--reminders-list" => self.reminders_list = true,
            "--switches-list" => self.switches_list = true,
            // Internal spellings of the reminders lane's state filters (`prova reminders --due`);
            // rewritten by reminders_subcommand because bare `--due` is the promise decree below.
            "--reminders-due" => self.reminders_state = Some("due"),
            "--reminders-watching" => self.reminders_state = Some("watching"),
            "--quiet" | "-q" => self.quiet = true,
            // Promote this one invocation to heed the attention account — the ad-hoc form of the
            // manifest's `heed`; like every guarantee it can only tighten (All absorbs).
            "--heed" => self.heed = crate::manifest::Heed::All,
            // archetect's `-l` for every render in this run: ARCHETECT_LOCAL is what archetect's own
            // flag sets, so one switch means the same in both tools. Set before any render thread
            // starts; archetect.render refuses it under CI.
            // `--local` reads as "run locally" to a cold reader (E m/81625): kept one release as an alias.
            "--archetect-local" | "--local" => std::env::set_var("ARCHETECT_LOCAL", "1"),
            "--last-failed" => self.last_failed = true,
            "--resume" => self.resume = true,
            "--reuse" => self.reuse = true,
            "--uncached" => self.uncached = true,
            "--falsify" => self.falsify = true,
            "--fresh" => self.fresh = true,
            // The tests lane's state flags, derived from the registry (`--promise(s)` /
            // `--proof(s)`): two bools rather than one slot because the run parser owns them
            // beyond the lane report; build_config refuses the contradictory pair.
            arg if prova_core::lanes::TESTS.state_flag(arg) == Some("promise") => self.promises_only = true,
            arg if prova_core::lanes::TESTS.state_flag(arg) == Some("proof") => self.proofs_only = true,
            "--due" => self.due = true,
            "--allow-empty" => self.allow_empty = true,
            "--update-snapshots" | "-u" => self.update_snapshots = true,
            "--update-baseline" => self.update_baseline = Some(prova_core::baselines::BankSelection::GoalCarrying),
            "--update" | "-U" => self.update_force = true,
            "--reprovision" => self.reprovision = true,
            "--offline" => self.offline = true,
            "--json" => self.format = Some(Format::Json),
            "--version" | "-V" => {
                prova_core::outln!("prova {}", prova_core::VERSION);
                return Err(ExitCode::SUCCESS);
            }
            "--help" | "-h" => {
                prova_core::outln!("{}", help_text());
                return Err(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => {
                prova_core::errln!("prova: unknown flag {other}");
                return Err(crate::exit::config());
            }
            other => self.explicit_paths.push(other.to_string()),
        }
        Ok(())
    }
}

/// Determine the prova home (the directory owning `prova.toml`). `--manifest PATH` points
/// directly at a manifest; a manifest-mode run walks up from the current directory; explicit
/// path args anchor discovery at the NAMED paths themselves — a file selects what to run but
/// keeps its package's environment, even when named from outside the package. An ambiguous
/// layout (more than one manifest location) is an error, as is a selection spanning packages.
fn resolve_run_home(cli: &Cli) -> Result<Option<Home>, ExitCode> {
    if let Some(path) = &cli.manifest_path {
        return Ok(Some(home::from_manifest_path(Path::new(path))));
    }
    let found = if !cli.explicit_paths.is_empty() {
        home_for_explicit_paths(&cli.explicit_paths)
    } else {
        home::find(Path::new(".")).map_err(|e| e.to_string())
    };
    found.map_err(|e| {
        prova_core::errln!("prova: {e}");
        crate::exit::config()
    })
}

/// The resolved environment a run executes in: where proofs anchor, what to run, and the
/// manifest's answers (or ad-hoc defaults when no package owns the named paths).
pub(crate) struct RunEnv {
    base_dir: PathBuf,
    paths: Vec<String>,
    /// The manifest's answers for this run — read by the topology helpers, which need the
    /// `[topologies]` registrations and the resolved packages a factory's `require` goes through.
    pub(crate) env: ManifestRun,
}

/// Resolve the run. Explicit path args are the SELECTION (literal paths relative to cwd, no
/// declared-suite fan-out, no IDE management) but never strip the package environment: when the
/// named paths live in a package, its manifest still supplies plugins, capabilities, and run
/// defaults. Otherwise read the home's `prova.toml` (a `proofs` name-pattern rooted at home).
fn resolve_env(cli: &mut Cli, home: &Option<Home>, layout: &XdgSystemLayout) -> Result<RunEnv, ExitCode> {
    let clock = &cli.clock.clone();
    let explicit = !cli.explicit_paths.is_empty();
    if !explicit {
        let Some(home) = &home else {
            prova_core::errln!("usage: prova <file-or-dir>...   or   prova [--profile NAME]  (reads prova.toml)");
            return Err(crate::exit::config());
        };
        let env = resolve_from_manifest(
            home,
            cli.profile.clone(),
            cli.jobs,
            cli.format,
            cli.config.take(),
            layout,
            cli.update_force,
            cli.offline,
            true,
            &cli.deps,
            clock,
        )?;
        return Ok(RunEnv {
            // `home.dir` IS the package root (the parent of a nested `.prova/`/`prova/` nook), so
            // proof patterns, `config`, and `plugin_root` all resolve against it. `proofs/` lives
            // at the root while prova's own files tuck into the nook.
            base_dir: home.dir.clone(),
            // Cloned, not taken: `[modules]` maps each module's proofs directory from these same
            // patterns, whatever paths the run selects.
            paths: env.proofs.clone(),
            env,
        });
    }
    // Cloned, not taken: the journal plan and the record read them later, so a run narrowed by its paths keeps no
    // journal under the lane's key and its record says it was narrowed (taken, they
    // read as the whole lane).
    let paths = cli.explicit_paths.clone();
    match &home {
        // The named paths belong to a package: borrow its environment (plugins, capabilities,
        // jobs/format defaults — CLI flags still win inside resolve_from_manifest), while the
        // selection stays the explicit paths and `[suites.*]` declarations do not fan out.
        Some(home) => {
            let mut env = resolve_from_manifest(
                home,
                cli.profile.clone(),
                cli.jobs,
                cli.format,
                cli.config.take(),
                layout,
                cli.update_force,
                cli.offline,
                false,
                &cli.deps,
                clock,
            )?;
            env.suites = BTreeMap::new();
            env.manage = Manage::Never;
            Ok(RunEnv { base_dir: PathBuf::from("."), paths, env })
        }
        // No package anywhere above the named paths: an ad-hoc run with built-ins only.
        None => Ok(RunEnv {
            base_dir: PathBuf::from("."),
            paths,
            env: ManifestRun {
                dependency_overrides: Vec::new(),
                proofs: Vec::new(),
                jobs: cli.jobs.unwrap_or(1),
                format: cli.format.unwrap_or(Format::Console),
                color: None,
                progress: None,
                quiet: None,
                flakes_warn: None,
                github: None,
                junit: None,
                suites: BTreeMap::new(),
                dependencies: packages::ResolvedPackages::default(),
                sources: BTreeMap::new(),
                manage: Manage::Never,
                topologies: BTreeMap::new(),
                // No manifest, so there is no companion — built-in capabilities still work;
                // registered ones are simply absent.
                capabilities: prova_core::Capabilities::default(),
                // No manifest means no `[globals]`: the default set, as a manifest without the section gets.
                globals_inject: prova_core::default_inject(),
                // No manifest, no [placement]; the env var is still honoured at the handshake.
                placement_broker: None,
                heed: crate::manifest::Heed::None, // no manifest, nothing promised attention
                budget: None,                      // no manifest, no lane to price
                isolation: None,                   // no manifest, the host's own environment
                lane_tags: Vec::new(),             // no manifest, no lanes
                switches: Vec::new(),              // no manifest, nothing thrown
                resume_roots: Vec::new(),          // no manifest, no extra roots
                modules: Default::default(),       // no manifest, no module adapters
                // No manifest, the default window.
                skipped_after: std::time::Duration::from_millis(prova_core::cliffs::DEFAULT_WINDOW_MS),
            },
        }),
    }
}

/// `--requires`, else `PROVA_REQUIRES`, else `skip`. The env var is the gate's second door (Herald
/// may set either): said out loud by the conductor, never inferred from `HERALD_*` or any other
/// ambient context. A bad value is refused, never defaulted: a misspelled `strict` read as `skip`
/// would be exactly the green this mode exists to remove.
fn resolve_requires(cli: &Cli) -> Result<prova_core::RequiresMode, ExitCode> {
    if let Some(mode) = cli.requires {
        return Ok(mode);
    }
    match std::env::var(prova_core::REQUIRES_ENV) {
        Ok(v) if !v.trim().is_empty() => prova_core::RequiresMode::parse(v.trim()).map_err(|e| {
            prova_core::errln!("prova: {e} (from PROVA_REQUIRES)");
            crate::exit::config()
        }),
        _ => Ok(prova_core::RequiresMode::Skip),
    }
}

/// Progress resolution mirrors color's ladder: CLI flag > `PROVA_PROGRESS` > manifest > auto.
/// A bad env value is a hard error rather than a silent fallback — a typo'd `PROVA_PROGRESS=nevr`
/// that quietly leaves activity ON is the sort of thing someone debugs for ten minutes.
fn resolve_progress(cli: &Cli, manifest: &ManifestRun) -> Result<progress::Mode, ExitCode> {
    let mode = match cli.progress {
        Some(m) => m,
        None => match std::env::var("PROVA_PROGRESS") {
            Ok(v) if !v.trim().is_empty() => match progress::Mode::parse(&v) {
                Ok(m) => m,
                Err(e) => {
                    prova_core::errln!("prova: {e} (from PROVA_PROGRESS)");
                    return Err(crate::exit::config());
                }
            },
            _ => manifest.progress.unwrap_or(progress::Mode::Auto),
        },
    };
    // `--quiet` silences the reporter's stdout chatter; it silences activity too, because someone
    // asking for quiet means it. `--progress always` is the way back if you want narration without
    // the tree.
    let quiet = cli.quiet || manifest.quiet.unwrap_or(false);
    Ok(if quiet && cli.progress.is_none() { progress::Mode::Never } else { mode })
}

/// `[isolation] env` resolved for this run: `{run}` is this run's own scratch directory (made here), and
/// nothing at all when the manifest has none or its `unless` switch is thrown.
fn isolation(env: &ManifestRun, cli_switches: &[String]) -> Vec<(String, String)> {
    let Some(iso) = &env.isolation else { return Vec::new() };
    let thrown = |s: &str| env.switches.iter().chain(cli_switches.iter()).any(|t| t == s);
    if iso.unless.as_deref().is_some_and(thrown) {
        return Vec::new();
    }
    let run = prova_core::scratch::owned_root("run").join("isolation");
    drop(std::fs::create_dir_all(&run));
    let run = run.to_string_lossy().into_owned();
    iso.env.iter().map(|(k, v)| (k.clone(), v.replace("{run}", &run))).collect()
}

/// Assemble the engine `RunConfig`: builder flags, thrown switches, the selection (CLI axes,
/// `--last-failed` folds, the lane's baked tags), and the shared tracking registries.
#[allow(clippy::too_many_arguments)]
fn build_config(
    cli: &mut Cli,
    env: &mut RunEnv,
    home: &Option<Home>,
    progress_sink: &std::sync::Arc<dyn prova_core::Progress>,
    deputed: &prova_core::DeputedRegistry,
    measurements: &prova_core::MeasurementRegistry,
    reports: &prova_core::ReportRegistry,
) -> Result<prova_core::RunConfig, ExitCode> {
    if cli.promises_only && cli.proofs_only {
        prova_core::errln!(
            "prova: --promises and --proofs are mutually exclusive — a test is a promise or a proof, \
             not both"
        );
        return Err(crate::exit::config());
    }
    // `--flakes` wins over the manifest's `flakes`.
    cli.flakes_warn = cli.flakes_warn.or(env.env.flakes_warn);
    // `[isolation]`: every process this run's proofs spawn gets the run's own roots.
    prova_core::isolation::set(isolation(&env.env, &cli.switches));
    let leaves =
        env.env.isolation.as_ref().map_or(Ok(None), prova_core::isolation::Isolation::leaves).map_err(|why| {
            prova_core::errln!("prova: {why}");
            crate::exit::config()
        })?;
    let mut config = engine_config(
        env.env.jobs,
        &env.env.dependencies,
        home.as_ref(),
        std::sync::Arc::clone(progress_sink),
        &cli.clock,
    )
    .with_update_snapshots(cli.update_snapshots)
    .with_due(cli.due)
    .with_leaves(leaves)
    .with_requires(resolve_requires(cli)?)
    .with_promises_only(cli.promises_only)
    .with_proofs_only(cli.proofs_only)
    .with_falsify(cli.falsify)
    .with_planted(cli.plant.as_ref().is_some_and(|p| !p.baseline))
    .with_accounts_read(cli.plant.as_ref().map(|p| p.accounts.clone()))
    .with_timeout_cap(cli.timeout_cap)
    // A machine report owns stdout, one record per line: a suite's print goes to stderr (E, 2026-11-19).
    .with_print_to_stderr(!matches!(env.env.format, Format::Console))
    // Thrown switches: the manifest's ([run] ∪ profile) ∪ the CLI's `-s` — all doors union
    // (docs/design/manifest.md#switches-not-env-capabilities).
    .with_switches(env.env.switches.iter().cloned().chain(cli.switches.iter().cloned()))
    .with_capabilities(std::mem::take(&mut env.env.capabilities))
    .with_globals_inject(std::mem::take(&mut env.env.globals_inject))
    .with_deputed_tracking(deputed.clone())
    .with_measurement_tracking(measurements.clone())
    // Custody lives beside the rest of prova's generated state, and only when there IS a package:
    // without one there is nowhere durable to file an artifact, so a report names where it lies.
    .with_report_tracking(reports.clone(), home.as_ref().map(|h| h.dir.join(".prova/var/reports")));
    // `[modules]` and each module's proofs directory (docs/plans/module-proofs.md): what a module
    // adapter reads as `prova.modules`, and what `t.module` answers from.
    if let Some(h) = home.as_ref() {
        let dirs = crate::suites::module_dirs(&h.dir, &env.env.proofs);
        let m = &env.env.modules;
        config = config.with_modules(prova_core::BuildModules { from: m.from.clone(), reads: m.reads.clone() }, dirs);
    }

    // `--last-failed`: fold the previous run's failed node paths into the selection as exact nodes.
    if cli.last_failed {
        match load_last_failed(home) {
            Some(paths) if !paths.is_empty() => cli.selection.nodes.extend(paths),
            _ => prova_core::errln!(
                "prova: --last-failed: no failure state from a previous run here; running everything"
            ),
        }
    }
    // The lane's baked tags join the selection as their own gate (`!` splits into excludes,
    // same grammar as --tags). The CLI's axes then narrow WITHIN the lane.
    for t in &env.env.lane_tags {
        match t.strip_prefix('!') {
            Some(rest) => cli.selection.lane_tag_excludes.push(rest.to_string()),
            None => cli.selection.lane_tags.push(t.clone()),
        }
    }
    config.selection = std::mem::take(&mut cli.selection);
    Ok(config)
}

/// Held-topology attach (docs/design/topologies.md#attach-binds-by-name): unless `--fresh`,
/// every LIVE held record is offered to the run; the engine binds the ones the collection
/// actually declares, by name, instead of provisioning — and reports each into the returned
/// registry so the run record can carry live-state provenance. Announced up front: an attached
/// run is deliberately non-hermetic, and that must never be silent.
fn attach_held(
    cli: &Cli,
    home: &Option<Home>,
    mut config: prova_core::RunConfig,
) -> Result<(prova_core::RunConfig, prova_core::AttachedRegistry), ExitCode> {
    let attached: prova_core::AttachedRegistry = std::sync::Arc::default();
    if cli.fresh {
        if cli.require_topology.is_some() {
            prova_core::errln!("prova: --topology and --fresh contradict each other — pick one");
            return Err(crate::exit::config());
        }
        warn_fresh_over_a_holder(home);
        return Ok((config, attached));
    }
    if let Some(h) = &home {
        for entry in runstate::list(h) {
            let rec = match entry.held {
                runstate::Held::Record(rec) => *rec,
                runstate::Held::Unreadable(why) => {
                    // Not attaching is right; being quiet about it is not. Without this line the
                    // run looks like one that simply had no holder to attach to.
                    prova_core::errln!(
                        "prova: run-state for {:?} cannot be read, so this run will NOT attach to it \
                         — a holder may still be live.\n  {why}",
                        entry.name
                    );
                    continue;
                }
                runstate::Held::Absent => continue,
            };
            if !attachable(&rec) {
                continue;
            }
            if let Some(want) = &cli.require_topology {
                if want != &rec.name {
                    continue;
                }
            }
            prova_core::errln!(
                "prova: held topology {:?} is running (pid {}) — runs that declare it attach to its LIVE state (--fresh to opt out)",
                rec.name, rec.pid
            );
            config = config.with_attached_topology(rec.name.clone(), rec.value.clone());
        }
    }
    if let Some(want) = &cli.require_topology {
        let offered = home
            .as_ref()
            .map(|h| runstate::records(h).iter().any(|r| &r.name == want && attachable(r)))
            .unwrap_or(false);
        if !offered {
            prova_core::errln!(
                "prova: --topology {want:?}: no held topology by that name is running (see `prova ps`; hold one with `prova start {want}`)"
            );
            return Err(crate::exit::host());
        }
    }
    config = config.with_attached_tracking(attached.clone());
    Ok((config, attached))
}

/// Is this record something a run may BIND to?
///
/// Alive is necessary and not sufficient
/// (docs/design/agent-ergonomics.md#attach-must-not-bind-a-starting-topology). A holder that is
/// still provisioning is alive, and its record deliberately carries no endpoints and a null
/// `value` — the payload attach seeds into scope caches. Binding to it would put a `nil` where a
/// proof expects a url, while announcing "attach to its LIVE state", so the failure would read as
/// the topology being broken rather than as not being up yet. Worse, it would fire on the RUN
/// path, for one person alone, where the collision this state exists to prevent at least needed
/// two actors and said kind's own name out loud.
///
/// A starting record is a claim on the NAME, honored by the inhabited verbs' guard. It is not an
/// environment. Whether a run should WAIT for ready instead of provisioning its own is a real
/// question and a separate one; not binding to nothing is the floor.
pub(crate) fn attachable(rec: &runstate::Record) -> bool {
    rec.status == runstate::Status::Ready && runstate::is_alive(rec.pid)
}

/// IDE integration: on a manifest run (not a read-only discovery — `--list`, or the `backfill`
/// gate), refresh the annotation folder (core + plugin `---@meta` stubs) and manage `.luarc.json`
/// per `[luals] manage`, so `require("<plugin>")` completes in the editor with no manual wiring.
/// Never blocks the run — a sync error is a warning, not a failure — and all output goes to stderr
/// so `--format json` stdout stays a clean event stream.
fn sync_ide_annotations(cli: &Cli, home: &Option<Home>, env: &RunEnv, layout: &XdgSystemLayout) {
    if cli.list || cli.backfill {
        return;
    }
    let Some(home) = home else { return };
    match annotations::setup(home, &env.env.dependencies.roots, env.env.manage, layout, PROVA_VERSION) {
        Ok(outcome) => report_annotations(&outcome),
        Err(err) => prova_core::errln!("prova: IDE annotations: {err}"),
    }
}

/// The opt-in classes, listed: the census from collection (bodies never execute), the
/// thrown-by column from the manifest — so an ad-hoc-only class is a stated fact, never a
/// hidden test population (docs/design/manifest.md#switches-are-discoverable).
fn switches_listing(suites: &[prova_core::Suite], config: &prova_core::RunConfig, home: &Option<Home>) -> ExitCode {
    let census = prova_core::collect_switch_census(suites, config);
    if census.is_empty() {
        prova_core::outln!(
            "prova: no switches declared — mark an opt-in class with `switch = \"<class>\"` \
             on a test, group, or suite.config (`prova learn running`)"
        );
        return ExitCode::SUCCESS;
    }
    // Who throws each class, straight from the manifest (config already unioned them for THIS
    // run; the listing answers for every profile, so it re-reads the declarations).
    let mut throwers: std::collections::BTreeMap<&str, Vec<String>> = std::collections::BTreeMap::new();
    let manifest_text = home.as_ref().and_then(|h| std::fs::read_to_string(&h.manifest).ok());
    let parsed = manifest_text.as_deref().and_then(|t| Manifest::parse(t).ok());
    if let Some(m) = &parsed {
        for s in &m.run.switches {
            throwers.entry(s.as_str()).or_default().push("[run] — every run".to_string());
        }
        for (name, profile) in &m.profiles {
            for s in &profile.switches {
                throwers.entry(s.as_str()).or_default().push(format!("profile `{name}`"));
            }
        }
    }
    for (class, gated) in &census {
        let who = match throwers.get(class.as_str()) {
            Some(list) => list.join(", "),
            None => format!("nobody — ad-hoc only (`-s {class}`)"),
        };
        prova_core::outln!("  {class:<12} {gated} gated · thrown by: {who}");
    }
    // The reverse direction: a config throw naming a class nobody declares is a stale row.
    for (class, who) in &throwers {
        if !census.contains_key(*class) {
            prova_core::outln!(
                "  {class:<12} 0 gated · thrown by: {} — no test declares this class (stale?)",
                who.join(", ")
            );
        }
    }
    prova_core::outln!();
    prova_core::outln!(
        "  {} class(es) · throw ad hoc with -s <switch>, or `prova run <profile>` where listed",
        census.len()
    );
    ExitCode::SUCCESS
}

/// `prova specs backfill` — the reverse of `owed`: every proof no claim backs (empty
/// `covers`). A red→green worklist that GATES — exit non-zero while any proof is unbacked —
/// so an agent can drive coverage to complete. It never writes a spec: it names the proof and
/// the agent infers the claim (an auto-stubbed `<!-- claim -->` would be vacuous prose).
///
/// A proof a dependency package declared (a standards package's `check {}`) is not the
/// consumer's to back: the package answers for it against its own spec, in its own repository.
/// Those are counted by package and said, never listed or gated on.
///
/// `--format json` answers `{ unbacked: [path], packages: { name: count } }`, with the same exit.
fn backfill_listing(suites: &[prova_core::Suite], config: &prova_core::RunConfig, json: bool) -> ExitCode {
    let mut unbacked: Vec<String> = Vec::new();
    let mut by_package: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for suite in suites {
        match discover_suite(suite, config) {
            Ok(nodes) => {
                for n in nodes.into_iter().filter(|n| !n.backed) {
                    match n.package {
                        Some(pkg) => *by_package.entry(pkg).or_default() += 1,
                        None => unbacked.push(n.path),
                    }
                }
            }
            Err(err) => {
                prova_core::errln!("prova: {}: {err}", suite.name);
                return crate::exit::red();
            }
        }
    }
    let left_out = |out: &mut dyn FnMut(String)| {
        for (pkg, n) in &by_package {
            out(format!("  {n} declared by dependency package `{pkg}` — backed by its own spec, not listed"));
        }
    };
    if json {
        prova_core::outln!("{}", serde_json::json!({ "unbacked": unbacked, "packages": by_package }));
        return if unbacked.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) };
    }
    if unbacked.is_empty() {
        prova_core::outln!("prova: every proof is backed by a claim — nothing to backfill");
        left_out(&mut |l| prova_core::outln!("{l}"));
        return ExitCode::SUCCESS;
    }
    prova_core::outln!("proofs no claim backs — write a `<!-- claim: id -->` in a [specs] doc, then add");
    prova_core::outln!("`covers = \"doc.md#id\"` to the proof (`prova learn claims`):");
    prova_core::outln!();
    for path in &unbacked {
        prova_core::outln!("  UNBACKED  {path}");
    }
    prova_core::outln!();
    prova_core::outln!("  {} unbacked", unbacked.len());
    left_out(&mut |l| prova_core::outln!("{l}"));
    ExitCode::from(1)
}

/// `--list` / `prova tests`: per-suite, never per-file — the setup (`suite.lua`) must load first
/// so the listed collection is exactly what a run would collect (suite-level `spec`/`requires`/
/// name). `--list-tagged` state-tags each node with its side of the promise⇄proof duality;
/// plain `--list` stays bare paths (stable, machine-friendly).
///
/// `--format json` answers `{ nodes: [{ path, state, covers }] }` — the MCP `tests` tool's rows,
/// with each leaf's state (`proof` or `promise`) and the `covers` addresses it declares.
fn nodes_listing(suites: &[prova_core::Suite], config: &prova_core::RunConfig, tagged: bool, json: bool) -> ExitCode {
    let mut rows: Vec<serde_json::Value> = Vec::new();
    for suite in suites {
        match discover_suite(suite, config) {
            Ok(nodes) if json => rows.extend(nodes.iter().map(|n| {
                let state = if n.promised { "promise" } else { "proof" };
                serde_json::json!({ "path": n.path, "state": state, "covers": n.covers })
            })),
            Ok(nodes) if tagged => nodes.iter().for_each(|n| {
                let tag = if n.promised { "PROMISE" } else { "PROOF" };
                prova_core::outln!("  {tag:<8} {}", n.path);
            }),
            Ok(nodes) => nodes.iter().for_each(|n| prova_core::outln!("{}", n.path)),
            Err(err) => {
                prova_core::errln!("prova: {}: {err}", suite.name);
                return crate::exit::red();
            }
        }
    }
    if json {
        prova_core::outln!("{}", serde_json::json!({ "nodes": rows }));
    }
    ExitCode::SUCCESS
}

/// Placement (docs/design/placement.md §Transport): if a broker is configured — env var over
/// manifest — dial it and say hello BEFORE anything runs. Configured-but-unreachable is a loud
/// error, never a silent fall back to local: falling back would turn a broken pool into a
/// suite that quietly stopped distributing, and the only symptom would be that it got slower.
/// (Answering `requires`/`resources` from the pool waits on the dispatch planes — see
/// docs/plans/placement-client.md — so today the handshake validates the configuration and
/// announces the pool; the run itself proceeds as before.)
fn placement_handshake(manifest_broker: Option<&str>) -> Result<(), ExitCode> {
    #[cfg(unix)]
    if let Some((addr, source)) = placement::configured(manifest_broker) {
        match placement::hello(&addr) {
            Ok(info) => {
                let plural = if info.nodes == 1 { "" } else { "s" };
                prova_core::errln!(
                    "prova: placement broker {} at {addr} ({} node{plural}, protocol {})",
                    info.broker,
                    info.nodes,
                    info.protocol
                );
            }
            Err(e) => {
                prova_core::errln!("prova: {e} (configured via {source}; fix the address or start the broker — prova never silently falls back to local)");
                return Err(crate::exit::host());
            }
        }
    }
    #[cfg(not(unix))]
    if manifest_broker.is_some() || std::env::var("PROVA_PLACEMENT_BROKER").is_ok_and(|v| !v.trim().is_empty()) {
        prova_core::errln!("prova: a placement broker is configured, but the placement transport is a unix socket — unavailable on this platform");
        return Err(crate::exit::host());
    }
    Ok(())
}

/// The stdout sink chosen by --format, plus an optional JUnit XML *file* sink (--junit), plus the
/// GitHub Actions sink — fanned out through a MultiReporter so a CI run can print to the console
/// and drop a results.xml at once, wrapped in the FailureRecorder that feeds `--last-failed` and
/// the run record.
fn build_reporter(cli: &Cli, env: &RunEnv, home: &Option<Home>) -> Result<FailureRecorder, ExitCode> {
    // Color resolution, per key: CLI flag > `PROVA_COLOR` env > manifest > auto. Format never
    // auto-switches (a piped console run stays console, just uncolored); only color detects.
    let color = cli
        .color
        .or_else(|| std::env::var("PROVA_COLOR").ok().and_then(|v| report::ColorMode::parse(&v)))
        .or(env.env.color)
        .unwrap_or(report::ColorMode::Auto);
    // `--quiet` can only *enable* — a flag that silences must not be silently un-silenced.
    let quiet = cli.quiet || env.env.quiet.unwrap_or(false);
    // Displayed source locations relativize against the package root (else the cwd).
    let rel_root = home
        .as_ref()
        .map(|h| h.dir.clone())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));

    let mut sinks: Vec<Box<dyn Reporter>> = vec![match env.env.format {
        Format::Console => Box::new(report::HumanReporter::new(color, quiet, rel_root)),
        Format::Json => Box::new(JsonReporter::new(prova_core::console::stdout())),
        Format::Tap => Box::new(TapReporter::new(prova_core::console::stdout())),
    }];
    // `--junit PATH` wins over the manifest's `junit` key (a home-relative path, so a CI profile
    // needs no extra flag). The suite is named after the package (the home directory's basename),
    // and run metadata rides along as `<properties>`.
    let junit_path: Option<PathBuf> =
        cli.junit.as_ref().map(PathBuf::from).or_else(|| env.env.junit.as_ref().map(|p| env.base_dir.join(p)));
    if let Some(path) = &junit_path {
        let suite_name = home.as_ref().and_then(|h| h.dir.file_name()).and_then(|n| n.to_str()).unwrap_or("prova");
        let mut properties = vec![
            ("prova.version".to_string(), PROVA_VERSION.to_string()),
            ("prova.jobs".to_string(), env.env.jobs.to_string()),
        ];
        if let Some(name) = &cli.profile {
            properties.push(("prova.profile".to_string(), name.clone()));
        }
        match std::fs::File::create(path) {
            Ok(file) => sinks.push(Box::new(JUnitReporter::new(file, suite_name).with_properties(properties))),
            Err(e) => {
                prova_core::errln!("prova: cannot open junit report file {path:?}: {e}");
                return Err(crate::exit::host());
            }
        }
    }
    // The GitHub Actions sink (CLI > PROVA_GHA env > manifest > auto). An *additional* sink:
    // annotations + step summary compose with whatever --format prints.
    let gha = cli
        .gha
        .or_else(|| std::env::var("PROVA_GHA").ok().and_then(|v| report::GhaMode::parse(&v)))
        .or(env.env.github)
        .unwrap_or(report::GhaMode::Auto);
    if gha.enabled() {
        sinks.push(Box::new(report::GitHubReporter::from_env()));
    }
    // Record failed node paths so the next `--last-failed` can re-run exactly them, and every
    // leaf's outcome so the run record can say what did NOT run.
    Ok(FailureRecorder {
        inner: Box::new(MultiReporter::new(sinks)),
        failed: Vec::new(),
        executed: std::collections::BTreeMap::new(),
        failures: std::collections::BTreeMap::new(),
        skipped: Vec::new(),
        // Opened by `run` once the journal is planned (it needs the tree and the resume set).
        journal: None,
        // Replaced by `run` once the journal is planned: the history is that plan's.
        flakes: crate::flakes::Watch::inert(),
        build_dir: None,
        claims: std::collections::BTreeMap::new(),
        attached: std::collections::HashMap::new(),
        seen: Vec::new(),
    })
}

/// The shared tracking registries a run feeds and the conclusion drains.
struct Accounts {
    // The deputed account (docs/design/verifiers.md): every case a verifier facet ingests
    // (`junit.verify`) accumulates here, drained into the run record.
    deputed: prova_core::DeputedRegistry,
    // The measurement account (docs/design/verifiers.md): every scalar a `measure.record`/
    // `measure.ratchet` call takes accumulates here, drained into the record and, under
    // `--update-baseline`, into the guarded baseline writer.
    measurements: prova_core::MeasurementRegistry,
    // The report account (docs/design/verifiers.md#reports-are-custody-not-visualization): every
    // artifact a conduct publishes accumulates here, drained into the run record.
    reports: prova_core::ReportRegistry,
    attached: prova_core::AttachedRegistry,
    local_renders: prova_core::LocalRenderRegistry,
    // The run-scoped dependency overrides this run applied (`--dep`, `PROVA_DEP_<NAME>`), carried
    // into the run record so the evidence names the version judged.
    dependency_overrides: Vec<String>,
    snapshots: Option<prova_core::SnapshotRegistry>,
}

/// Recover a poisoned account lock: every account is a plain collection, valid at every step.
fn drain<T: Default>(m: &std::sync::Mutex<T>) -> T {
    std::mem::take(&mut *m.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// Evaluate the attention account and store the run record (var/ always; `--record` also).
#[allow(clippy::too_many_arguments)]
fn store_run_record(
    cli: &Cli,
    home: &Option<Home>,
    suites: &[prova_core::Suite],
    config: &prova_core::RunConfig,
    summary: &prova_core::Summary,
    reporter: &mut FailureRecorder,
    accounts: &Accounts,
    full_run: bool,
    measurements: &[prova_core::Measurement],
    journal_plan: Option<&JournalPlan>,
) -> (Vec<record::ReminderEntry>, Option<String>, prova_core::seen::Plan) {
    // The attention account (docs/design/reminders.md): conditions evaluate HERE — during
    // the run, in a phase after the proofs — and only against a FULL manifest run, the same
    // soundness rule as --unreferenced (a selection, --promises, or --falsify produces a
    // partial account, and a partial `failed == 0` would fire ledger conditions early).
    // Any other run carries the previous record's rows forward, so a `-k` run can never
    // wipe the account; a full run with no declarations writes it empty (deleted reminders
    // must vanish).
    let reminders: Vec<record::ReminderEntry> = match &home {
        Some(h) if full_run => {
            if summary.reminders_declared > 0 {
                evaluate_run_reminders(h, suites, config, summary, measurements, &cli.packages, &cli.clock)
            } else {
                Vec::new()
            }
        }
        Some(h) => record::load(h).map(|r| r.reminders).unwrap_or_default(),
        None => Vec::new(),
    };

    let settled = journaling::settle(cli, config, journal_plan, home, reporter, summary);
    // The flake ledger: append-only, never truncated — the one account of "red in run A, green in
    // run B on the same tree" that outlives both runs' records.
    // A not-now run has no flakes: what failed was the environment, never the proof.
    let flakes = if prova_core::admission_refused() { Vec::new() } else { reporter.flakes.events.clone() };
    crate::flakes::append_ledger(home.as_ref(), &flakes, &cli.clock);
    // The seen account (crate::seen): which leaves have ever failed by their own assertion. A note, never a verdict.
    let seen = crate::seen::settle(home.as_ref(), &reporter.seen, &settled.run_id, &cli.clock);
    crate::seen::say_adopted(&seen);
    // The record's output is bounded as a whole, not only per case (D m/21985).
    let mut deputed = record::deputed_rows(&drain(&accounts.deputed));
    let mut local_renders = drain(&accounts.local_renders);
    local_renders.sort();
    local_renders.dedup();
    let deputed_output_unkept = prova_core::ledger::bound_deputed_output(&mut deputed);
    // Each claim's verdict, from the leaves that spoke for it by tag and what the record says each came to (R m/83596).
    let claims = prova_core::ledger::claim_verdicts(&reporter.claims, &settled.executed, &reporter.failures);
    let rec = record::Record {
        // 4: `reused_inputs` (input-keyed reuse). 3: `run_id`, `tree`, `reused_from` and the
        // `"reused"` executed value (docs/plans/resume.md). 2: the open-promise value is
        // `"promised"` (was `"spec"` in schema 1; `alias = "spec"` still reads an old record).
        // 5: the `"flaky"` executed value, `summary.flaky`, `verdict` and `flakes`.
        schema: 5,
        version: env!("CARGO_PKG_VERSION").to_string(),
        binary: record::binary_fingerprint(),
        run_id: settled.run_id,
        // A run that rendered a local checkout proved code no one pushed: it names no tree, so no
        // join, resume or reuse keyed on the tree can take its passes for the pushed tree's.
        tree: if local_renders.is_empty() { settled.tree } else { None },
        commit: if local_renders.is_empty() { home.as_ref().and_then(|h| crate::tree::commit(&h.dir)) } else { None },
        reused_from: settled.reused_from,
        reused_inputs: settled.reused_inputs,
        // Explicit paths narrow a run too, so its record says so: an empty
        // selection reads as the whole lane.
        selection: spell_selection(config).into_iter().chain(cli.explicit_paths.iter().cloned()).collect(),
        duration_ms: summary.duration.as_millis() as u64,
        summary: record::Counts {
            passed: summary.passed,
            failed: summary.failed,
            skipped: summary.skipped,
            promised: summary.promised,
            deselected: summary.deselected,
            reused: summary.reused,
            reused_inputs: summary.reused_inputs.len(),
            flaky: summary.flaky,
        },
        verdict: if prova_core::admission_refused() {
            "not-now".to_string()
        } else {
            prova_core::ledger::verdict(summary.failed, summary.flaky).to_string()
        },
        flakes,
        executed: settled.executed,
        failures: std::mem::take(&mut reporter.failures),
        skipped: std::mem::take(&mut reporter.skipped),
        deselected: summary.deselected_paths.clone(),
        reminders: reminders.clone(),
        deputed,
        deputed_narrowed: !config.selection.is_empty(),
        deputed_elsewhere: settled.deputed_elsewhere,
        deputed_output_unkept,
        build_dir: reporter.build_dir.clone(),
        // A plant's runs are stamped together, once it is over (crate::plant::stamp).
        plant: None,
        claims,
        claims_narrowed: !config.selection.is_empty(),
        claims_not_run: Some(summary.claims_held_back.clone()),
        pulled_in: summary.pulled_in_paths.clone(),
        measurements: record::measurement_rows(measurements),
        reports: record::report_rows(&drain(&accounts.reports)),
        attached: accounts.attached.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone(),
        dependency_overrides: accounts.dependency_overrides.clone(),
        local_renders,
        never_seen_red: seen.never_seen_red.clone(),
        seen_adopted: seen.adopted_fresh,
    };
    record::store(home, &rec, cli.record_to.as_deref(), &cli.clock);
    // The skip-cliff fold (crate::cliffs): a plant's or a falsify's rows are not the tree's own, and a
    // not-now run judged nothing.
    // Why this run's cliffs go unsaid, handed to the run's end by value (never a process static, which a
    // second run in one process would read as its own, L m/64037).
    let cliffs_unread = home
        .as_ref()
        .filter(|_| cli.plant.is_none() && !cli.falsify && !prova_core::admission_refused())
        .and_then(|h| crate::cliffs::observe(h, &rec));
    (reminders, cliffs_unread, seen)
}

/// An explicit selection that matched NOTHING is an error, not a green run.
///
/// The selection axis's instance of the contract: `-k` is *intent*, and a run that asked
/// for something and got nothing did not succeed at it — it usually means a typo, and a
/// typo must not be green. (Distinct from `requires`, which is *ability*: that skips, and
/// is a declared hole rather than a mistake.) Exit 2, with the other usage errors: nothing
/// failed a test.
fn report_empty_selection(selection: &prova_core::Selection, deselected: usize) {
    let mut asked: Vec<String> = Vec::new();
    asked.extend(selection.keywords.iter().map(|k| format!("-k {k:?}")));
    asked.extend(selection.tags.iter().map(|t| format!("--tags {t:?}")));
    asked.extend(selection.nodes.iter().map(|n| format!("--node {n:?}")));
    if !selection.lane_tags.is_empty() || !selection.lane_tag_excludes.is_empty() {
        asked.push(format!(
            "lane tags {:?}",
            selection
                .lane_tags
                .iter()
                .cloned()
                .chain(selection.lane_tag_excludes.iter().map(|t| format!("!{t}")))
                .collect::<Vec<_>>()
        ));
    }
    prova_core::errln!("prova: selection matched no tests ({}) — {} deselected", asked.join(", "), deselected);
    prova_core::errln!(
        "prova: a selection that matches nothing is usually a typo; pass --allow-empty if \
         selecting nothing is intended here."
    );
}

/// Build the suites to run (declared `[suites.*]` first, then the plain paths).
fn collect_run_suites(env: &RunEnv, from_manifest: bool) -> Result<Vec<prova_core::Suite>, ExitCode> {
    let suites = match collect_suites(&env.base_dir, &env.env.suites, &env.paths, from_manifest) {
        Ok(suites) => suites,
        Err(msg) => {
            prova_core::errln!("prova: {msg}");
            return Err(crate::exit::config());
        }
    };
    if suites.is_empty() {
        prova_core::errln!(
            "prova: no declaration files found (looked for *.prova.lua, plus the accepted *_test.lua / *.test.lua)"
        );
        if let Some(hint) = stray_proof_hint(&env.base_dir, &env.paths) {
            prova_core::errln!("prova: {hint}");
        }
        return Err(crate::exit::config());
    }
    Ok(suites)
}

/// `--unreferenced warn|delete`: track referenced `.snap` files so we can reconcile orphans after
/// the run. Sound only on a **full** run — a selection (`-k`/`--tags`/`--node`/`--last-failed`)
/// would make unrun tests' snapshots look orphaned — so skip (with a note) when a filter is active.
fn track_snapshots(cli: &Cli, config: &mut prova_core::RunConfig) -> Option<prova_core::SnapshotRegistry> {
    if cli.unreferenced == "ignore" {
        return None;
    }
    // A resumed run executes only part of the suite, so every reused test's snapshot would read
    // as orphaned — and `delete` would act on that.
    if !config.reuse.is_empty() || config.input_reuse.as_ref().is_some_and(|r| r.carry) {
        prova_core::errln!("prova: --unreferenced is skipped on a resumed run (it needs every test to execute)");
        return None;
    }
    if !config.selection.is_empty() {
        prova_core::errln!("prova: --unreferenced is skipped on a filtered run (it needs the full suite to be sound)");
        return None;
    }
    let reg: prova_core::SnapshotRegistry =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    *config = std::mem::take(config).with_snapshot_tracking(reg.clone());
    Some(reg)
}

/// The attention account, listed: every declared reminder, with the state the last run
/// recorded overlaid (or "—" for one no run has evaluated yet). Collection loads the suite
/// but executes nothing — so `prova reminders` works before a run and fills in after.
fn reminders_listing(
    suites: &[prova_core::Suite],
    config: &prova_core::RunConfig,
    home: &Option<Home>,
    state: Option<&str>,
) -> ExitCode {
    let declared = prova_core::collect_reminders(suites, config);
    // A selection that matched nothing gets its own honest line — the courtesy message below
    // ("no reminders declared") would misread a narrow filter as an undeclared lane.
    if declared.is_empty() && !config.selection.is_empty() {
        prova_core::outln!("prova: no reminder matches the selection");
        return ExitCode::SUCCESS;
    }
    let recorded = home.as_ref().and_then(record::load).map(|r| r.reminders).unwrap_or_default();
    list_reminders(&declared, &recorded, state)
}

/// The resolution prologue: filesystem layout, the prova home, the environment (manifest answers
/// or ad-hoc defaults), and the `-P` package layer.
fn resolve_run(cli: &mut Cli) -> Result<(XdgSystemLayout, Option<Home>, RunEnv), ExitCode> {
    // Filesystem layout — where global plugins live (data_dir/plugins) and where git plugins cache.
    let layout = match XdgSystemLayout::new() {
        Ok(layout) => layout,
        Err(err) => {
            prova_core::errln!("prova: cannot determine home directories: {err}");
            return Err(crate::exit::host());
        }
    };
    let home = resolve_run_home(cli)?;
    let mut env = resolve_env(cli, &home, &layout)?;
    // Ad-hoc `-P name=source` entries (e.g. CI-only extras) resolve the same way as manifest
    // plugins and layer on top, overriding a manifest plugin of the same name.
    layer_cli_packages(&cli.packages, &layout, &env.env.sources, &mut env.env.dependencies)?;
    Ok((layout, home, env))
}

/// Provision the binary under test, when this invocation is actually TESTING.
///
/// A run is the only thing that provisions (docs/design/manifest.md#runner-is-the-subject-not-the-conductor):
/// query verbs never reach this path (an MCP `run` provisions too), `-U` forces a fresh rebuild,
/// and pure discoveries (`--list`, the switches census) execute nothing so they skip it.
fn provision_if_testing(cli: &Cli, home: Option<&Home>) -> Option<ExitCode> {
    let home = home?;
    if cli.list || cli.switches_list {
        return None;
    }
    crate::cmd_run::provision_subject(home, cli.reprovision)
}

/// The query verbs answer from the collection (bodies never execute) and exit here; `None` when this
/// invocation is a run.
fn answer_query(
    cli: &Cli,
    suites: &[prova_core::Suite],
    config: &prova_core::RunConfig,
    home: &Option<Home>,
) -> Option<ExitCode> {
    if cli.switches_list {
        return Some(switches_listing(suites, config, home));
    }
    if cli.reminders_list {
        return Some(reminders_listing(suites, config, home, cli.reminders_state));
    }
    if cli.backfill {
        return Some(backfill_listing(suites, config, matches!(cli.format, Some(Format::Json))));
    }
    if cli.list {
        return Some(nodes_listing(suites, config, cli.list_tagged, matches!(cli.format, Some(Format::Json))));
    }
    None
}

pub(crate) fn run(cli_args: Vec<String>, clock: &prova_clock::Clock) -> ExitCode {
    run_with(cli_args, None, clock)
}

/// One run under a live plant (crate::plant's driver): its record carries the planted tree.
pub(crate) fn run_planted(
    cli_args: Vec<String>,
    plant: crate::plant::PlantRun,
    clock: &prova_clock::Clock,
) -> ExitCode {
    run_with(cli_args, Some(plant), clock)
}

/// The invocation parsed, with the live plant this run executes under, if any. `--patch` is handed to the plant's
/// driver here, whose own exit ends the command (`Err`), as does a parse or plant-flag refusal.
fn planted_or_parsed(
    cli_args: Vec<String>,
    plant: Option<crate::plant::PlantRun>,
    clock: &prova_clock::Clock,
) -> Result<Cli, ExitCode> {
    let raw = cli_args.clone();
    let mut cli = parse_cli(cli_args)?;
    cli.plant = plant;
    cli.clock = clock.clone();
    match cli.plant_ask()? {
        Some(ask) => Err(drive_plant(raw, cli, ask)),
        None => Ok(cli),
    }
}

fn run_with(cli_args: Vec<String>, plant: Option<crate::plant::PlantRun>, clock: &prova_clock::Clock) -> ExitCode {
    // The run holds its build dir's lease from the volume's sweep for its whole life, and names it in its record and
    // its run_finished (D m/34505): the lease is this run's, never a process-wide value.
    let lease = crate::build_lease::hold();
    let mut cli = match planted_or_parsed(cli_args, plant, clock) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let from_manifest = cli.explicit_paths.is_empty();
    let (layout, home, mut env) = match resolve_run(&mut cli) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    // A run is TESTING, so the binary under test provisions here — just in time, only when
    // asked (docs/design/manifest.md#runner-is-the-subject-not-the-conductor). Query verbs never
    // reach this path (MCP's `run` provisions on its own); `-U` forces a fresh rebuild; pure
    // discoveries (`--list`, the switches census) execute nothing and skip it. The tree is held
    // first and for the run's life (one tree, one owner: crate::plant), so no plant lands under it.
    let _tree = match hold_then_provision(&cli, home.as_ref()) {
        Ok(held) => held,
        Err(code) => return code,
    };
    let suites = match collect_run_suites(&env, from_manifest) {
        Ok(suites) => suites,
        Err(code) => return code,
    };
    let progress_sink = match resolve_progress(&cli, &env.env) {
        Ok(mode) => progress::sink(mode),
        Err(code) => return code,
    };

    // The standalone `prova` binary ships the archetect plugin, so `archetect.render{...}` works.
    // The plugin searcher consults the global install dir plus any manifest-declared plugins.
    let deputed_registry: prova_core::DeputedRegistry = std::sync::Arc::default();
    let measurement_registry: prova_core::MeasurementRegistry = std::sync::Arc::default();
    let report_registry: prova_core::ReportRegistry = std::sync::Arc::default();
    let mut config = match build_config(
        &mut cli,
        &mut env,
        &home,
        &progress_sink,
        &deputed_registry,
        &measurement_registry,
        &report_registry,
    ) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let attached_registry = match attach_held(&cli, &home, config) {
        Ok((c, registry)) => {
            config = c;
            registry
        }
        Err(code) => return code,
    };

    // The journal and `--resume` (docs/plans/resume.md), planned before snapshot tracking, which
    // has to know whether this run carries anything forward.
    let journal_plan = match plan_journal(&cli, &home, &mut config, &env.env) {
        Ok(plan) => plan,
        Err(code) => return code,
    };

    let snapshot_registry = track_snapshots(&cli, &mut config);

    // Run-wide topologies: the pool is started before the query verbs answer (a bad `scope` value
    // is refused whatever the verb) and provisions nothing until a test asks.
    let run_wide = match cmd_topo::intern_run_wide_topologies(&env, &mut config) {
        Ok(pool) => pool,
        Err(code) => return code,
    };

    sync_ide_annotations(&cli, &home, &env, &layout);

    if let Some(code) = answer_query(&cli, &suites, &config, &home) {
        return code;
    }

    if let Err(code) = placement_handshake(env.env.placement_broker.as_deref()) {
        return code;
    }

    // Remembered before the reporter takes `format`: the attention section prints only on the
    // console — the JSON/TAP streams are the evidence account and never carry reminders.
    let is_console = matches!(env.env.format, Format::Console);
    let mut reporter = match build_reporter(&cli, &env, &home) {
        Ok(r) => r,
        Err(code) => return code,
    };
    let accounts = Accounts {
        deputed: deputed_registry,
        measurements: measurement_registry,
        reports: report_registry,
        attached: attached_registry,
        // The sources this run renders from local checkouts: named on the record, which then
        // carries no tree and attest refuses as evidence.
        local_renders: config.local_render_registry().clone(),
        dependency_overrides: env.env.dependency_overrides.clone(),
        snapshots: snapshot_registry,
    };

    reporter.build_dir = lease.dir();
    reporter.journal = open_journal(journal_plan.as_ref(), &home, config.local_render_registry());
    reporter.flakes = journaling::flake_watch(journal_plan.as_ref(), &cli, &accounts.deputed);
    journaling::name_untreed_run(&mut config, &reporter.flakes);
    let outcome = run_suites(&suites, &mut reporter, &config);
    // The run is over, so the run-wide instances are reaped here — before the summary, because a
    // teardown that takes a minute must not look like a hung reporter, and after every suite,
    // because that is what "run-wide" means.
    cmd_topo::reap_run_wide_topologies(run_wide);
    // What `"*" = "warn"` collected, taught as one block. After the run (the set is only complete
    // once every `requires` has been resolved) and before the summary, so it reads as advice about
    // the run rather than a footnote after the verdict.
    crate::capabilities::teach_undeclared(&config.capabilities().take_fell_through());
    match outcome {
        Ok(summary) => conclude_run(
            &cli,
            &home,
            &suites,
            &config,
            summary,
            reporter,
            accounts,
            &env.env,
            from_manifest,
            is_console,
            journal_plan.as_ref(),
        ),
        Err(err) => {
            prova_core::errln!("prova: {err}");
            crate::exit::host()
        }
    }
}

#[cfg(test)]
mod tests;
