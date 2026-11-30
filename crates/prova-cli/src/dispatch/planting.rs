//! `prova tests falsify --patch`'s half of the dispatcher: the plant's flags, the ask they make, and the
//! hand-off to the plant's driver (crate::plant), which runs the invocation again, planted.

use super::*;

impl Cli {
    /// `prova tests falsify --patch`'s value flags: the diff to plant, how many runs, which cases.
    pub(super) fn plant_flag(&mut self, arg: &str, args: &mut impl Iterator<Item = String>) -> Result<bool, ExitCode> {
        if let Some(v) = value_flag(arg, args, &["--patch"]) {
            self.patch = Some(v);
        } else if let Some(v) = value_flag(arg, args, &["--case"]) {
            self.cases.push(v);
        } else if let Some(v) = value_flag(arg, args, &["--runs"]) {
            match v.parse::<usize>() {
                // Each run is kept by id, and `runs/` keeps only the newest: more would prune the plant's own.
                Ok(n) if n > record::KEPT_RUNS_MAX => {
                    eprintln!(
                        "prova: --runs {n}: at most {} (prova keeps that many runs by id, and every planted run's id \
                         must stay readable)",
                        record::KEPT_RUNS_MAX
                    );
                    return Err(crate::exit::config());
                }
                Ok(n) if n >= 1 => self.runs = Some(n),
                _ => {
                    eprintln!("prova: --runs expects a positive integer, got {v:?}");
                    return Err(crate::exit::config());
                }
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// What `--patch` asks the plant's driver for, or `None` for an ordinary run. `--runs`/`--case`
    /// without `--patch`, and `--patch` outside `prova tests falsify`, are refused by name.
    pub(super) fn plant_ask(&self) -> Result<Option<crate::plant::Ask>, ExitCode> {
        let Some(patch) = &self.patch else {
            if self.plant.is_none() && (self.runs.is_some() || !self.cases.is_empty()) {
                eprintln!(
                    "prova: --runs and --case judge a plant — pass them with `prova tests falsify --patch <diff>`"
                );
                return Err(crate::exit::config());
            }
            return Ok(None);
        };
        if !self.falsify || self.plant.is_some() {
            eprintln!("prova: --patch plants a defect for `prova tests falsify --patch <diff>`; it is not a run flag");
            return Err(crate::exit::config());
        }
        if self.update_snapshots || self.update_baseline.is_some() {
            eprintln!(
                "prova: --patch restores the tree it found, so it takes no --update-snapshots or --update-baseline"
            );
            return Err(crate::exit::config());
        }
        Ok(Some(crate::plant::Ask {
            patch: PathBuf::from(patch),
            runs: self.runs.unwrap_or(1),
            cases: self.cases.clone(),
        }))
    }
}

/// The tree this run holds shared for its life (crate::plant's `owner`), refused by name while a plant
/// owns it. A plant's own runs hold nothing: their driver owns the tree. Nor does a listing, which runs nothing.
fn hold_tree(cli: &Cli, home: Option<&Home>) -> Result<Option<crate::plant::Held>, ExitCode> {
    if cli.plant.is_some() || cli.list || cli.switches_list || cli.reminders_list || cli.backfill {
        return Ok(None);
    }
    let start = home.map_or_else(|| PathBuf::from("."), |h| h.dir.clone());
    crate::plant::hold_for_run(&start).map(Some).map_err(|why| {
        eprintln!("prova: {why}");
        crate::exit::host()
    })
}

/// Hold the tree, then provision the binary under test (which reads it).
pub(super) fn hold_then_provision(cli: &Cli, home: Option<&Home>) -> Result<Option<crate::plant::Held>, ExitCode> {
    let held = hold_tree(cli, home)?;
    provision_if_testing(cli, home).map_or(Ok(held), Err)
}

/// `--patch`: hand the invocation to the plant's driver, which runs it again, planted, `--runs` times.
/// The clean tree is fingerprinted as the lane's run would (its `[resume] roots` included).
pub(super) fn drive_plant(cli_args: Vec<String>, mut cli: Cli, ask: crate::plant::Ask) -> ExitCode {
    let (_, home, env) = match resolve_run(&mut cli) {
        Ok(resolved) => resolved,
        Err(code) => return code,
    };
    let Some(home) = home else {
        eprintln!("prova: --patch needs a package (a prova.toml) to record its runs in");
        return crate::exit::config();
    };
    let roots: Vec<PathBuf> = env.env.resume_roots.iter().map(|r| home.dir.join(r)).collect();
    crate::plant::drive(cli_args, ask, &home, &roots)
}
