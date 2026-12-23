//! `prova init` — scaffold a prova package by **rendering a catalog archetype** into the current
//! directory, then wiring LuaLS IDE support as a finishing step.
//!
//! ```text
//! prova init                 # interactive select among catalog entries (default pre-highlighted)
//! prova init --list          # the catalog: which archetypes prova can scaffold from
//! prova init <key>           # render the named catalog entry
//! prova init <key> --answer name=value --switch ci   # feed the render (repeatable)
//! prova init <key> --defaults        # take each prompt's default instead of asking
//! prova init <key> --headless        # never prompt; an unanswerable prompt is an error, not a hang
//! prova init <key> --no-ide          # skip the IDE-wiring finishing step (alias: --no-luals)
//! ```
//!
//! The scaffold is selected from a [catalog](crate::catalog) — prova's built-in entries plus any
//! `[init.*]` in `~/.config/prova/config.toml`. The catalog and the target key are resolved *before*
//! anything touches the filesystem, so a typo'd key or a broken config never leaves a half-scaffolded
//! package behind. `init` refuses to run if the package already has a manifest — it never clobbers an
//! existing layout — unless the entry declares `in_package = "allow"` (it augments a package rather
//! than creating one). Every render also receives generic package-state (an in-package switch, the
//! package root, `plugin_root`) so any archetype can adapt to where it is running; see the catalog
//! module docs.
//!
//! Answer precedence (highest first): CLI `--answer` → the entry's baked `answers` → an interactive
//! prompt (unless `--headless`) → the archetype's own default (via `--defaults`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// What a fresh init tells an agent (or its person): prova teaches itself, by the skill and the MCP server, and the
/// command that enables each. An agent told both exist picks prova up in a turn.
const AGENT_HINT: &str = "\
For an agent: `prova skill --install` writes prova's skill to .claude/skills/prova/SKILL.md, and
`prova mcp` serves prova's tools over stdio MCP (register it with your agent; `prova learn mcp`).
Start with `prova learn` for the topics.";

/// The catalog key the interactive picker pre-highlights.
const DEFAULT_KEY: &str = "project";

/// Package state discovered before a render — what `init` knows about WHERE it is running, injected
/// generically into every archetype (see the catalog module docs on state injection).
struct PackageState {
    /// The package root, relative to the cwd (`.` when they coincide).
    package_root: String,
    /// The manifest's `[run] plugin_root`, verbatim (package-root relative), when declared.
    packages_dir: Option<String>,
}

/// Discover the enclosing package, if any, walking up from the cwd exactly like `prova` itself.
/// A manifest that exists but fails to parse still counts as "in a package" (the switch and root are
/// facts); only its `plugin_root` is unknowable — warn and carry on rather than fail the init.
fn package_state() -> Option<PackageState> {
    let cwd = std::env::current_dir().ok()?;
    let home = crate::home::find(&cwd).ok().flatten()?;
    // `home.dir` is canonicalized by discovery (on Windows that's the `\\?\` verbatim form, on macOS
    // symlinked temp dirs resolve) — canonicalize the cwd the same way or strip_prefix can't match.
    let cwd = cwd.canonicalize().unwrap_or(cwd);
    let package_root = match cwd.strip_prefix(&home.dir) {
        Ok(rel) => {
            let depth = rel.components().count();
            if depth == 0 {
                ".".to_string()
            } else {
                vec![".."; depth].join("/")
            }
        }
        Err(_) => home.dir.display().to_string(), // unrelated roots (symlinks) — absolute is still true
    };
    let packages_dir = match std::fs::read_to_string(&home.manifest)
        .map_err(|e| e.to_string())
        .and_then(|text| crate::manifest::Manifest::parse(&text))
        .and_then(|m| m.resolve(None))
    {
        Ok(resolved) => resolved.packages_dir,
        Err(err) => {
            prova_core::errln!(
                "prova init: note — could not read {}: {err} (rendering without `prova_plugin_root`)",
                home.manifest.display()
            );
            None
        }
    };
    Some(PackageState { package_root, packages_dir })
}

/// Everything `prova init`'s flag loop can set.
struct InitCli {
    luals: bool,
    list: bool,
    headless: bool,
    defaults: bool,
    // Freshness knobs, matching `prova` (run) and `archetect`: `--offline` forbids the network,
    // `-U` distrusts the registry index and the archetype cache and re-probes both (one -U meaning everywhere:
    // refresh cached assets — registry.md#update-flag-means-cached-assets).
    offline: bool,
    update: bool,
    key: Option<String>,
    answers: Vec<(String, String)>,
    switches: Vec<String>,
}

/// Parse `prova init`'s arguments; `--help` prints usage and exits successfully.
fn parse_args(args: Vec<String>) -> Result<InitCli, ExitCode> {
    let mut cli = InitCli {
        luals: true,
        list: false,
        headless: false,
        defaults: false,
        offline: false,
        update: false,
        key: None,
        answers: Vec::new(),
        switches: Vec::new(),
    };
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--no-luals" | "--no-ide" => cli.luals = false,
            "--list" => cli.list = true,
            "--headless" => cli.headless = true,
            "--defaults" => cli.defaults = true,
            "--offline" => cli.offline = true,
            "-U" | "--update" => cli.update = true,
            "--answer" | "-a" => {
                let Some(pair) = it.next() else {
                    prova_core::errln!("prova init: --answer expects key=value");
                    return Err(crate::exit::config());
                };
                match pair.split_once('=') {
                    Some((k, v)) => cli.answers.push((k.to_string(), v.to_string())),
                    None => {
                        prova_core::errln!("prova init: --answer expects key=value, got {pair:?}");
                        return Err(crate::exit::config());
                    }
                }
            }
            "--switch" | "-s" => {
                let Some(name) = it.next() else {
                    prova_core::errln!("prova init: --switch expects a name");
                    return Err(crate::exit::config());
                };
                cli.switches.push(name);
            }
            "-h" | "--help" => {
                prova_core::outln!(
                    "usage: prova init [<key>] [--list] [--answer k=v]... [--switch name]... \
                     [--defaults] [--headless] [--no-ide] [--offline] [-U]\n\
                     \n\
                     render a catalog archetype into the current directory, then wire LuaLS IDE\n\
                     support. <key> names a catalog entry (see `prova init --list`); omit it to\n\
                     choose interactively. --headless never prompts (an unanswered, undefaulted\n\
                     prompt is an error); --defaults takes each prompt's default; --no-ide skips\n\
                     IDE wiring.\n\
                     \n\
                     A render asks the registry for its newest entry every time, so a release\n\
                     registered since the last render renders now. --offline uses only what is\n\
                     already cached, the registry index and the archetype, never the network;\n\
                     -U/--update distrusts both caches and re-probes the source — the cure when\n\
                     a moved tag (the floating-major `v1` convention) renders stale."
                );
                return Err(ExitCode::SUCCESS);
            }
            other if other.starts_with('-') => {
                prova_core::errln!("prova init: unknown option {other:?}");
                return Err(crate::exit::config());
            }
            other => {
                if let Some(prior) = &cli.key {
                    prova_core::errln!("prova init: expected one catalog key, got {prior:?} and {other:?}");
                    return Err(crate::exit::config());
                }
                cli.key = Some(other.to_string());
            }
        }
    }
    Ok(cli)
}

/// Answers: baked entry answers over the injected package state, CLI `--answer` over both.
/// Switches: state ∪ entry ∪ CLI.
fn merged_inputs(
    state: &Option<PackageState>,
    entry: &crate::catalog::Resolved,
    cli: &InitCli,
) -> (BTreeMap<String, String>, Vec<String>) {
    // Package-state injection: tell the archetype where it is running. Lowest precedence — the
    // entry's baked answers/switches and the CLI both win, so an entry can override the facts.
    let mut merged: BTreeMap<String, String> = BTreeMap::new();
    if let Some(state) = state {
        merged.insert("prova_package_root".to_string(), state.package_root.clone());
        if let Some(dir) = &state.packages_dir {
            merged.insert("prova_packages_dir".to_string(), dir.clone());
            // The deprecated answer name — archetype pins from before the package vocabulary
            // still read it; both are served until it retires at 1.0.
            merged.insert("prova_plugin_root".to_string(), dir.clone());
        }
    }
    merged.extend(entry.answers.clone());
    for (k, v) in &cli.answers {
        merged.insert(k.clone(), v.clone());
    }
    let mut switches = Vec::new();
    if state.is_some() {
        switches.push("prova:in-package".to_string());
    }
    for s in entry.switches.iter().chain(cli.switches.iter()) {
        if !switches.contains(s) {
            switches.push(s.clone());
        }
    }
    (merged, switches)
}

/// Resolve the render target before any filesystem work — a bad key or a malformed config.toml
/// fails before a half-scaffolded package can exist. No key means "choose interactively": prova
/// always presents the catalog (which always contains at least `default`) rather than silently
/// picking. Registry tolerance messages print rather than sink a render the remaining registries
/// can serve. `Err(ExitCode::SUCCESS)` is the `--list` early exit.
fn resolve_entry(
    cli: &InitCli,
    sys_layout: &prova_core::XdgSystemLayout,
) -> Result<(String, crate::catalog::Resolved), ExitCode> {
    let catalog = match crate::catalog::Catalog::load(sys_layout) {
        Ok(c) => c,
        Err(err) => {
            prova_core::errln!("prova init: {err}");
            return Err(crate::exit::config());
        }
    };
    if cli.list {
        catalog.print_list();
        return Err(ExitCode::SUCCESS);
    }
    let key = match cli.key.clone() {
        Some(k) => k,
        None => select_key(&catalog)?,
    };
    // The registry index is a cached asset this render touches, so -U and --offline reach it as they
    // reach the archetype. A render is rare and by hand, so it checks the remote every time (one
    // ls-remote) instead of trusting a day-old index: a release registered an hour ago renders now.
    let git_opts = crate::packages::GitFetchOptions {
        force: cli.update,
        offline: cli.offline,
        interval: std::time::Duration::ZERO,
        package_fetch: Vec::new(),
    };
    let mut warnings = Vec::new();
    let entry = match crate::catalog::resolve(&catalog, &key, sys_layout, &git_opts, &mut warnings) {
        Ok(e) => e,
        Err(err) => {
            for w in &warnings {
                prova_core::errln!("prova init: {w}");
            }
            prova_core::errln!("prova init: {err}");
            return Err(crate::exit::config());
        }
    };
    for w in &warnings {
        prova_core::errln!("prova init: {w}");
    }
    // Refuse to clobber — unless the entry declares it AUGMENTS an initialized package
    // (`in_package = "allow"`), in which case the archetype decides what to write.
    if entry.in_package == crate::catalog::InPackage::Deny {
        for existing in ["prova.toml", ".prova.toml", "prova/prova.toml", ".prova/prova.toml"] {
            if Path::new(".").join(existing).is_file() {
                prova_core::errln!("prova init: already initialized ({existing} exists)");
                return Err(crate::exit::config());
            }
        }
    }
    Ok((key, entry))
}

pub fn run(args: Vec<String>) -> ExitCode {
    let cli = match parse_args(args) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let InitCli { luals, headless, defaults, offline, update, .. } = &cli;
    let (luals, headless, defaults, offline) = (*luals, *headless, *defaults, *offline);

    let sys_layout = match prova_core::XdgSystemLayout::new() {
        Ok(l) => l,
        Err(err) => {
            prova_core::errln!("prova init: cannot locate config directory: {err}");
            return crate::exit::host();
        }
    };
    let (key, entry) = match resolve_entry(&cli, &sys_layout) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    let root = Path::new(".");

    // Defaults: either the entry opts in or `--defaults` is passed.
    let state = package_state();
    let (merged, switches) = merged_inputs(&state, &entry, &cli);
    let use_defaults = entry.defaults || defaults;

    let destination = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let answers = prova_archetect::string_answers(merged);
    prova_core::outln!("prova: rendering {key:?} from {} ({})", entry.source, entry.origin);
    if !entry.description.is_empty() {
        prova_core::outln!("prova: {}", entry.description);
    }
    if let Err(err) = prova_archetect::render_interactive(
        &entry.source,
        &destination,
        answers,
        switches,
        prova_archetect::RenderMode { defaults: use_defaults, headless, offline, update: *update },
    ) {
        prova_core::errln!("prova init: render failed: {err}");
        return crate::exit::host();
    }

    // IDE wiring, as a finishing step, over whatever manifest the archetype rendered. A render that
    // produced no prova.toml isn't a prova package layout — say so rather than fail.
    if luals {
        match crate::home::find(root) {
            Ok(Some(home)) => {
                if let Err(err) = crate::ide::wire(&home, crate::manifest::Manage::Always, &sys_layout) {
                    prova_core::errln!("prova init: IDE annotations: {err}");
                    return crate::exit::host();
                }
            }
            Ok(None) => {
                prova_core::outln!(
                    "prova: no prova.toml was rendered — skipping IDE wiring (run `prova ide setup` later)"
                );
            }
            Err(err) => {
                prova_core::errln!("prova init: {err}");
                return crate::exit::config();
            }
        }
    }

    if state.is_some() && entry.in_package == crate::catalog::InPackage::Allow {
        prova_core::outln!("\nprova: rendered {key:?} into the existing package. Run `prova` to execute the suite.");
    } else {
        prova_core::outln!("\nprova: initialized. Run `prova` to execute the suite.");
        prova_core::outln!("{AGENT_HINT}");
    }
    ExitCode::SUCCESS
}

/// Present the catalog interactively and return the chosen key. A keyless `prova init` always offers
/// the catalog (which always contains at least `default`) rather than choosing silently — but that
/// needs a terminal to prompt on. In a non-interactive context (CI, a pipe) it's a usage error that
/// names the alternatives, never a prompt that hangs.
fn select_key(catalog: &crate::catalog::Catalog) -> Result<String, ExitCode> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        prova_core::errln!(
            "prova init: no archetype given, and stdin is not a terminal to choose from — pass a \
             key (see `prova init --list`), or run in an interactive terminal"
        );
        return Err(crate::exit::config());
    }

    let choices: Vec<Choice> = catalog
        .entries
        .iter()
        .map(|(key, entry)| Choice { key: key.clone(), description: entry.description.clone() })
        .collect();
    // Start the cursor on `default` when it's present, so Enter takes the common path.
    let start = choices.iter().position(|c| c.key == DEFAULT_KEY).unwrap_or(0);

    match inquire::Select::new("Select a prova init archetype:", choices).with_starting_cursor(start).prompt() {
        Ok(choice) => Ok(choice.key),
        Err(inquire::InquireError::OperationCanceled | inquire::InquireError::OperationInterrupted) => {
            prova_core::errln!("prova init: cancelled");
            Err(ExitCode::from(130))
        }
        Err(err) => {
            prova_core::errln!("prova init: selection failed: {err}");
            Err(crate::exit::host())
        }
    }
}

/// One row in the interactive picker: `key  —  description`.
struct Choice {
    key: String,
    description: String,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}  —  {}", self.key, self.description)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<InitCli, ExitCode> {
        parse_args(args.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn parse_args_reads_the_full_grammar() {
        let cli = parse(&[
            "starter",
            "--no-ide",
            "--headless",
            "--defaults",
            "--offline",
            "-a",
            "org=acme",
            "--answer",
            "team=core",
            "-s",
            "ci",
            "--switch",
            "docker",
        ])
        .ok()
        .unwrap();
        assert_eq!(cli.key.as_deref(), Some("starter"));
        assert!(!cli.luals);
        assert!(cli.headless && cli.defaults && cli.offline && !cli.list);
        assert_eq!(cli.answers, vec![("org".into(), "acme".into()), ("team".into(), "core".into())]);
        assert_eq!(cli.switches, vec!["ci".to_string(), "docker".to_string()]);
    }

    /// Every malformed spelling is refused up front — a bad flag must never reach the render.
    #[test]
    fn parse_args_refuses_malformed_arguments() {
        assert!(parse(&["--answer"]).is_err(), "-a with no pair");
        assert!(parse(&["-a", "no-equals"]).is_err(), "-a without k=v");
        assert!(parse(&["--switch"]).is_err(), "-s with no name");
        assert!(parse(&["--bogus"]).is_err(), "unknown option");
        assert!(parse(&["one", "two"]).is_err(), "two positional keys");
    }

    /// Precedence, exactly as documented: state < entry < CLI for answers; switches are the
    /// deduplicated union with `prova:in-package` marking a package-rooted render.
    #[test]
    fn merged_inputs_layer_state_entry_then_cli() {
        let state = Some(PackageState { package_root: "../..".into(), packages_dir: Some("proofs/packages".into()) });
        let entry = crate::catalog::Resolved {
            source: "unused".into(),
            origin: "test".into(),
            description: String::new(),
            switches: vec!["ci".into()],
            defaults: false,
            answers: BTreeMap::from([("org".to_string(), "entry-org".to_string())]),
            in_package: crate::catalog::InPackage::Allow,
        };
        let cli = InitCli {
            luals: true,
            list: false,
            headless: false,
            defaults: false,
            offline: false,
            update: false,
            key: None,
            answers: vec![("org".into(), "cli-org".into())],
            switches: vec!["ci".into(), "docker".into()],
        };
        let (answers, switches) = merged_inputs(&state, &entry, &cli);
        assert_eq!(answers["org"], "cli-org", "CLI answer beats the entry's");
        assert_eq!(answers["prova_package_root"], "../..");
        assert_eq!(answers["prova_plugin_root"], "proofs/packages", "the deprecated alias is still served");
        assert_eq!(
            switches,
            vec!["prova:in-package".to_string(), "ci".to_string(), "docker".to_string()],
            "union keeps first occurrence only"
        );

        let (answers, switches) = merged_inputs(&None, &entry, &cli);
        assert!(!answers.contains_key("prova_package_root"));
        assert!(!switches.iter().any(|s| s == "prova:in-package"));
    }
}
